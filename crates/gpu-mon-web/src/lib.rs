//! Local HTTP server for gpu-mon: the dashboard page, a live Server-Sent Events
//! stream of rendered frames, JSON snapshots, Prometheus metrics and a health
//! check.
//!
//! Only loopback is served, and requests whose `Host` is not a loopback name
//! are refused, so a web page on the internet cannot read the data through a
//! DNS-rebinding trick.

mod chart;
mod format;
mod metrics;
mod render;

use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{Stream, StreamExt};
use gpu_mon_core::{Hub, now_unix_ms};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_stream::wrappers::WatchStream;

pub use render::WINDOWS;

/// Default port. Chosen to avoid common development and exporter ports
/// (3000, 5173, 8080, 9090, 9400, 9835).
pub const DEFAULT_PORT: u16 = 7420;

/// Header sent on every response and required on `POST /api/v1/show`.
pub const MARKER_HEADER: &str = "x-gpu-mon";

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Called when another launch asks this instance to show its window.
pub type ShowHook = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct App {
    hub: Arc<Hub>,
    port: u16,
    on_show: Option<ShowHook>,
}

/// Why the port could not be claimed.
#[derive(Debug)]
pub enum ClaimError {
    /// Another gpu-mon is serving on the port.
    GpuMon,
    /// Some other program holds the port.
    Other,
    /// Binding failed for another reason (permissions, bad address).
    Io(std::io::Error),
}

/// Binds the loopback listener on `port`. Binding first and probing only on
/// failure avoids a slow connect: on Windows, connecting to a closed local
/// port takes about two seconds of retries before it is refused.
pub async fn claim(port: u16) -> Result<TcpListener, ClaimError> {
    match TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port))).await {
        Ok(l) => Ok(l),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => match probe(port).await {
            Existing::GpuMon => Err(ClaimError::GpuMon),
            Existing::Other | Existing::Free => Err(ClaimError::Other),
        },
        Err(e) => Err(ClaimError::Io(e)),
    }
}

/// Builds the router for a server listening on `port`.
pub fn router(hub: Arc<Hub>, port: u16, on_show: Option<ShowHook>) -> Router {
    let app = App { hub, port, on_show };
    Router::new()
        .route("/", get(index))
        .route("/api/v1/stream", get(stream))
        .route("/api/v1/snapshot", get(snapshot))
        .route("/api/v1/history", get(history))
        .route("/api/v1/show", post(show))
        .route("/metrics", get(prometheus))
        .route("/healthz", get(healthz))
        .route(
            "/assets/app.css",
            get(|| async { asset("text/css; charset=utf-8", include_str!("../assets/app.css")) }),
        )
        .route(
            "/assets/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../assets/app.js"),
                )
            }),
        )
        .route(
            "/assets/theme.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../assets/theme.js"),
                )
            }),
        )
        .route(
            "/assets/icon.svg",
            get(|| async { asset("image/svg+xml", include_str!("../assets/icon.svg")) }),
        )
        .layer(middleware::from_fn_with_state(app.clone(), guard))
        .with_state(app)
}

/// Serves until `shutdown` completes.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}

/// Refuses non-loopback `Host` headers and adds security headers to every response.
async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if !host_allowed(host, app.port) {
        tracing::warn!(host, "refused request with non-loopback Host");
        return (
            StatusCode::MISDIRECTED_REQUEST,
            "gpu-mon only answers on 127.0.0.1 and localhost\n",
        )
            .into_response();
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(MARKER_HEADER, HeaderValue::from_static(VERSION));
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    res
}

fn host_allowed(host: &str, port: u16) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, p)) if p.parse() == Ok(port) => name,
        _ => return false,
    };
    matches!(name, "127.0.0.1" | "localhost" | "[::1]")
}

fn asset(content_type: &'static str, body: &'static str) -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, content_type),
            // Assets are compiled in; revalidate so an upgrade is picked up.
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
}

#[derive(Debug, Deserialize, Default)]
struct ViewQuery {
    window: Option<u64>,
    gpu: Option<usize>,
}

impl App {
    /// Accepts only the offered windows that the history can fill.
    fn view(&self, q: &ViewQuery) -> render::View {
        let span = self.hub.history_span().as_secs();
        let allowed: Vec<u64> = WINDOWS.into_iter().filter(|w| *w <= span.max(60)).collect();
        let default = if allowed.contains(&300) {
            300
        } else {
            allowed[0]
        };
        render::View {
            window_s: q.window.filter(|w| allowed.contains(w)).unwrap_or(default),
            gpu: q.gpu.unwrap_or(0).min(16),
        }
    }

    fn samples(&self, view: render::View) -> Vec<Arc<gpu_mon_core::Sample>> {
        let since = now_unix_ms().saturating_sub(view.window_s * 1000 + 5000);
        self.hub.since(since)
    }
}

async fn index(State(app): State<App>, Query(q): Query<ViewQuery>) -> Html<String> {
    let view = app.view(&q);
    let health = app.hub.health(now_unix_ms());
    Html(render::page(view, &health, &app.samples(view)).into_string())
}

async fn stream(
    State(app): State<App>,
    Query(q): Query<ViewQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let view = app.view(&q);
    let frames = WatchStream::new(app.hub.subscribe()).map(move |_| {
        let health = app.hub.health(now_unix_ms());
        let html = render::live(view, &health, &app.samples(view)).into_string();
        Ok(Event::default()
            .event("frame")
            .retry(Duration::from_secs(2))
            .data(html))
    });
    Sse::new(frames).keep_alive(KeepAlive::default())
}

async fn snapshot(State(app): State<App>) -> Response {
    let health = app.hub.health(now_unix_ms());
    Json(serde_json::json!({ "health": health, "sample": app.hub.latest() })).into_response()
}

async fn history(State(app): State<App>, Query(q): Query<ViewQuery>) -> Response {
    let view = app.view(&q);
    let health = app.hub.health(now_unix_ms());
    Json(serde_json::json!({
        "health": health,
        "window_s": view.window_s,
        "samples": app.samples(view),
    }))
    .into_response()
}

async fn healthz(State(app): State<App>) -> Response {
    let health = app.hub.health(now_unix_ms());
    let code = if health.state.is_healthy() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(health)).into_response()
}

async fn prometheus(State(app): State<App>) -> Response {
    let health = app.hub.health(now_unix_ms());
    let body = metrics::render(&health, app.hub.latest().as_deref());
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
        .into_response()
}

/// Lets a second launch bring this instance's window forward. The custom
/// header forces a CORS preflight, which this server never approves, so other
/// web pages cannot trigger it.
async fn show(State(app): State<App>, headers: HeaderMap) -> StatusCode {
    if !headers.contains_key(MARKER_HEADER) {
        return StatusCode::FORBIDDEN;
    }
    match &app.on_show {
        Some(hook) => {
            hook();
            StatusCode::NO_CONTENT
        }
        None => StatusCode::NOT_FOUND,
    }
}

/// What answers on a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    /// Nothing is listening.
    Free,
    /// Another gpu-mon is serving there.
    GpuMon,
    /// Something else holds the port.
    Other,
}

/// Checks what is listening on `port` on loopback.
pub async fn probe(port: u16) -> Existing {
    match raw_request(port, "GET", "/healthz", "").await {
        None => Existing::Free,
        Some(resp) if resp.to_ascii_lowercase().contains(MARKER_HEADER) => Existing::GpuMon,
        Some(_) => Existing::Other,
    }
}

/// Asks the gpu-mon on `port` to show its window. True if it did.
pub async fn request_show(port: u16) -> bool {
    let extra = format!("{MARKER_HEADER}: 1\r\nContent-Length: 0\r\n");
    raw_request(port, "POST", "/api/v1/show", &extra)
        .await
        .is_some_and(|r| r.starts_with("HTTP/1.1 204"))
}

/// A minimal HTTP/1.1 request over loopback, with a short timeout. Enough for
/// talking to another copy of this program without an HTTP client dependency.
async fn raw_request(port: u16, method: &str, path: &str, extra_headers: &str) -> Option<String> {
    let work = async {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await.ok()?;
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{extra_headers}\r\n"
        );
        s.write_all(req.as_bytes()).await.ok()?;
        let mut buf = Vec::with_capacity(4096);
        let _ = (&mut s).take(16 * 1024).read_to_end(&mut buf).await;
        Some(String::from_utf8_lossy(&buf).into_owned())
    };
    tokio::time::timeout(Duration::from_secs(2), work)
        .await
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    fn app() -> Router {
        let hub = Hub::new(Duration::from_secs(1), 900);
        router(hub, 7420, None)
    }

    async fn get_with_host(path: &str, host: &str) -> Response {
        app()
            .oneshot(
                HttpRequest::get(path)
                    .header("host", host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    #[test]
    fn host_allowlist() {
        assert!(host_allowed("127.0.0.1:7420", 7420));
        assert!(host_allowed("localhost:7420", 7420));
        assert!(host_allowed("[::1]:7420", 7420));
        assert!(!host_allowed("evil.example:7420", 7420));
        assert!(!host_allowed("127.0.0.1:80", 7420));
        assert!(!host_allowed("127.0.0.1", 7420));
        assert!(!host_allowed("", 7420));
    }

    #[tokio::test]
    async fn rebinding_host_is_refused() {
        let res = get_with_host("/api/v1/snapshot", "attacker.example:7420").await;
        assert_eq!(res.status(), StatusCode::MISDIRECTED_REQUEST);
    }

    #[tokio::test]
    async fn page_has_security_headers() {
        let res = get_with_host("/", "127.0.0.1:7420").await;
        assert_eq!(res.status(), StatusCode::OK);
        let h = res.headers();
        assert!(h.get(header::CONTENT_SECURITY_POLICY).is_some());
        assert_eq!(h.get(MARKER_HEADER).unwrap(), VERSION);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("Waiting for the first reading"));
    }

    #[tokio::test]
    async fn health_is_503_before_first_sample() {
        let res = get_with_host("/healthz", "localhost:7420").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn show_requires_marker_header() {
        let res = app()
            .oneshot(
                HttpRequest::post("/api/v1/show")
                    .header("host", "127.0.0.1:7420")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn probe_and_show_over_a_real_socket() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&shown);
        let hook: ShowHook =
            Arc::new(move || flag.store(true, std::sync::atomic::Ordering::SeqCst));
        let r = router(Hub::new(Duration::from_secs(1), 60), port, Some(hook));
        tokio::spawn(serve(listener, r, std::future::pending()));
        assert_eq!(probe(port).await, Existing::GpuMon);
        assert!(request_show(port).await);
        assert!(shown.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn claim_identifies_who_holds_the_port() {
        let free = claim(0).await.unwrap();
        let port = free.local_addr().unwrap().port();
        let r = router(Hub::new(Duration::from_secs(1), 60), port, None);
        tokio::spawn(serve(free, r, std::future::pending()));
        let got = claim(port).await;
        assert!(matches!(got, Err(ClaimError::GpuMon)), "{got:?}");

        // A listener that never answers HTTP is "some other program".
        let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = silent.local_addr().unwrap().port();
        let got = claim(port).await;
        assert!(matches!(got, Err(ClaimError::Other)), "{got:?}");
    }
}
