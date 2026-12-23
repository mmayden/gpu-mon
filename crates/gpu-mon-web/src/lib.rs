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

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use gpu_mon_core::{Hub, now_unix_ms};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub use render::WINDOWS;

/// Default port. Chosen to avoid common development and exporter ports
/// (3000, 5173, 8080, 9090, 9400, 9835).
pub const DEFAULT_PORT: u16 = 7420;

/// Header sent on every response and required on `POST /api/v1/show`.
pub const MARKER_HEADER: &str = "x-gpu-mon";

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A live page gets a fresh frame at least this often, even when no sample
/// arrives, so it shows "Stale" rather than "Disconnected" when the sampler is
/// stuck. Must stay well under the page's 5 s connection watchdog.
const HEARTBEAT: Duration = Duration::from_secs(2);

/// Called when another launch asks this instance to show its window.
pub type ShowHook = Arc<dyn Fn() + Send + Sync>;

/// Stops the server and ends its live streams. An open event stream never
/// finishes on its own, so without this a graceful shutdown would wait for
/// every dashboard tab to close. Dropping it also stops the server.
#[derive(Debug)]
pub struct Shutdown(watch::Sender<bool>);

/// The receiving side of [`Shutdown`], given to the router and to [`serve`].
#[derive(Debug, Clone)]
pub struct ShutdownSignal(watch::Receiver<bool>);

impl Shutdown {
    pub fn new() -> Self {
        Self(watch::channel(false).0)
    }

    pub fn signal(&self) -> ShutdownSignal {
        ShutdownSignal(self.0.subscribe())
    }

    pub fn trigger(&self) {
        self.0.send_replace(true);
    }
}

impl Default for Shutdown {
    fn default() -> Self {
        Self::new()
    }
}

impl ShutdownSignal {
    /// Completes when shutdown is triggered or its [`Shutdown`] is dropped.
    pub async fn wait(mut self) {
        let _ = self.0.wait_for(|stop| *stop).await;
    }
}

#[derive(Clone)]
struct App {
    hub: Arc<Hub>,
    port: u16,
    on_show: Option<ShowHook>,
    shutdown: ShutdownSignal,
    /// Requests refused by the `Host` or fetch-metadata checks, for `/metrics`.
    refused: Arc<AtomicU64>,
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
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match TcpListener::bind(addr).await {
        Ok(l) => Ok(l),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => match probe(port).await {
            Existing::GpuMon => Err(ClaimError::GpuMon),
            Existing::Other => Err(ClaimError::Other),
            // The holder went away between the bind and the probe: try once more.
            Existing::Free => TcpListener::bind(addr).await.map_err(|e| {
                if e.kind() == std::io::ErrorKind::AddrInUse {
                    ClaimError::Other
                } else {
                    ClaimError::Io(e)
                }
            }),
        },
        Err(e) => Err(ClaimError::Io(e)),
    }
}

/// Builds the router for a server listening on `port`.
pub fn router(
    hub: Arc<Hub>,
    port: u16,
    on_show: Option<ShowHook>,
    shutdown: ShutdownSignal,
) -> Router {
    let app = App {
        hub,
        port,
        on_show,
        shutdown,
        refused: Arc::new(AtomicU64::new(0)),
    };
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

/// Serves until `shutdown` fires. Live streams end at the same moment, so the
/// graceful shutdown does not wait for open dashboard tabs.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: ShutdownSignal,
) -> std::io::Result<()> {
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown.wait())
        .await
}

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; \
     connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; \
     require-trusted-types-for 'script'; trusted-types gpu-mon";

/// Refuses requests that did not come from this machine's own pages, and adds
/// security headers to every response.
async fn guard(State(app): State<App>, req: Request, next: Next) -> Response {
    if let Some(why) = refusal(req.headers(), app.port) {
        // Any web page can cause these, so log the first one and count the rest.
        if app.refused.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::warn!(%why, "refused a request (further refusals are only counted)");
        } else {
            tracing::debug!(%why, "refused a request");
        }
        let mut res = (why.status(), why.message()).into_response();
        res.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        return res;
    }
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(MARKER_HEADER, HeaderValue::from_static(VERSION));
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    res
}

/// Why a request is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The `Host` is not a loopback name on our port: a DNS-rebinding attempt.
    Host,
    /// A browser says another site made this request (not a link click).
    CrossSite,
}

impl Refusal {
    fn status(self) -> StatusCode {
        match self {
            Self::Host => StatusCode::MISDIRECTED_REQUEST,
            Self::CrossSite => StatusCode::FORBIDDEN,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Host => "gpu-mon only answers on 127.0.0.1 and localhost\n",
            Self::CrossSite => "gpu-mon does not answer requests made by other sites\n",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Host => "non-loopback Host header",
            Self::CrossSite => "cross-site request",
        })
    }
}

fn refusal(headers: &HeaderMap, port: u16) -> Option<Refusal> {
    let text = |name| {
        headers
            .get(name)
            .and_then(|h: &HeaderValue| h.to_str().ok())
    };
    if !host_allowed(text(header::HOST.as_str()).unwrap_or(""), port) {
        return Some(Refusal::Host);
    }
    // Fetch metadata: browsers mark requests that another site's page made.
    // Following a link here is fine; a script on another site reading or
    // poking this server is not.
    let cross_site = text("sec-fetch-site") == Some("cross-site");
    let navigation = text("sec-fetch-mode") == Some("navigate");
    (cross_site && !navigation).then_some(Refusal::CrossSite)
}

/// Whether `host` (a `Host` header) names this server on loopback. Host names
/// are case-insensitive; a browser leaves the port out when it is 80.
fn host_allowed(host: &str, port: u16) -> bool {
    let (name, given_port) = match host.rsplit_once(':') {
        // `[::1]` alone has colons inside the brackets, not a port.
        Some((name, p)) if !p.ends_with(']') => (name, p.parse::<u16>().ok()),
        _ => (host, None),
    };
    let port_ok = match given_port {
        Some(p) => p == port,
        None => port == 80 && !host.ends_with(':'),
    };
    port_ok
        && ["127.0.0.1", "localhost", "[::1]"]
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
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

/// The page's query string, read leniently: anything unknown or malformed
/// falls back to the default view instead of an error page.
type ViewQuery = HashMap<String, String>;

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
        let window = q.get("window").and_then(|w| w.parse().ok());
        render::View {
            window_s: window.filter(|w| allowed.contains(w)).unwrap_or(default),
            gpu: q.get("gpu").and_then(|g| g.parse().ok()).unwrap_or(0),
        }
    }

    fn samples(&self, view: render::View) -> Vec<Arc<gpu_mon_core::Sample>> {
        let since = now_unix_ms().saturating_sub(view.window_s * 1000 + 5000);
        self.hub.since(since)
    }
}

async fn index(State(app): State<App>, Query(q): Query<ViewQuery>) -> Html<String> {
    let view = app.view(&q);
    let health = app.hub.health();
    Html(render::page(view, &health, &app.samples(view)).into_string())
}

/// One rendered frame per sample, plus a heartbeat frame when samples stop,
/// until the client leaves or the server shuts down.
async fn stream(
    State(app): State<App>,
    Query(q): Query<ViewQuery>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    struct Feed {
        app: App,
        view: render::View,
        changes: watch::Receiver<u64>,
        first: bool,
    }
    let view = app.view(&q);
    let feed = Feed {
        changes: app.hub.subscribe(),
        app,
        view,
        first: true,
    };
    let frames = futures_util::stream::unfold(feed, |mut f| async move {
        if !f.first {
            let stop = f.app.shutdown.clone().wait();
            tokio::select! {
                changed = f.changes.changed() => changed.ok()?,
                () = tokio::time::sleep(HEARTBEAT) => {}
                () = stop => return None,
            }
        }
        let health = f.app.hub.health();
        let html = render::live(f.view, &health, &f.app.samples(f.view)).into_string();
        let mut event = Event::default().event("frame").data(html);
        if f.first {
            // How long the browser waits before reconnecting; sent once.
            event = event.retry(Duration::from_secs(2));
            f.first = false;
        }
        Some((Ok(event), f))
    });
    Sse::new(frames).keep_alive(KeepAlive::default())
}

async fn snapshot(State(app): State<App>) -> Response {
    let health = app.hub.health();
    Json(serde_json::json!({ "health": health, "sample": app.hub.latest() })).into_response()
}

async fn history(State(app): State<App>, Query(q): Query<ViewQuery>) -> Response {
    let view = app.view(&q);
    let health = app.hub.health();
    Json(serde_json::json!({
        "health": health,
        "window_s": view.window_s,
        "samples": app.samples(view),
    }))
    .into_response()
}

async fn healthz(State(app): State<App>) -> Response {
    let health = app.hub.health();
    let code = if health.state.is_healthy() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (code, Json(health)).into_response()
}

async fn prometheus(State(app): State<App>) -> Response {
    let health = app.hub.health();
    let body = metrics::render(
        &health,
        app.hub.latest().as_deref(),
        app.refused.load(Ordering::Relaxed),
    );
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
/// web pages cannot trigger it; a browser `Origin` is refused as well, since
/// the other launch sends none.
async fn show(State(app): State<App>, headers: HeaderMap) -> StatusCode {
    if !headers.contains_key(MARKER_HEADER) || headers.contains_key(header::ORIGIN) {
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
        Some(resp) if has_marker(&resp) => Existing::GpuMon,
        Some(_) => Existing::Other,
    }
}

/// Whether an HTTP response's headers (not its body) carry the marker.
fn has_marker(response: &str) -> bool {
    let head = response.split("\r\n\r\n").next().unwrap_or("");
    head.lines().skip(1).any(|line| {
        line.split_once(':')
            .is_some_and(|(name, _)| name.trim().eq_ignore_ascii_case(MARKER_HEADER))
    })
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

    fn app_with(shutdown: &Shutdown) -> Router {
        let hub = Hub::new(Duration::from_secs(1), 900);
        router(hub, 7420, None, shutdown.signal())
    }

    async fn send(req: HttpRequest<Body>) -> Response {
        let shutdown = Shutdown::new();
        app_with(&shutdown).oneshot(req).await.unwrap()
    }

    async fn get_with_host(path: &str, host: &str) -> Response {
        send(
            HttpRequest::get(path)
                .header("host", host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
    }

    #[test]
    fn host_allowlist() {
        assert!(host_allowed("127.0.0.1:7420", 7420));
        assert!(host_allowed("localhost:7420", 7420));
        assert!(host_allowed("LocalHost:7420", 7420));
        assert!(host_allowed("[::1]:7420", 7420));
        assert!(!host_allowed("evil.example:7420", 7420));
        assert!(!host_allowed("127.0.0.1:80", 7420));
        assert!(!host_allowed("127.0.0.1", 7420));
        assert!(!host_allowed("[::1]", 7420));
        assert!(!host_allowed("localhost:", 7420));
        assert!(!host_allowed("", 7420));
        // Browsers leave out port 80.
        assert!(host_allowed("localhost", 80));
        assert!(host_allowed("[::1]", 80));
        assert!(!host_allowed("localhost:", 80));
    }

    #[tokio::test]
    async fn rebinding_host_is_refused() {
        let res = get_with_host("/api/v1/snapshot", "attacker.example:7420").await;
        assert_eq!(res.status(), StatusCode::MISDIRECTED_REQUEST);
        assert_eq!(
            res.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
    }

    #[tokio::test]
    async fn cross_site_scripts_are_refused_but_links_work() {
        let req = |mode: &str| {
            HttpRequest::get("/api/v1/snapshot")
                .header("host", "127.0.0.1:7420")
                .header("sec-fetch-site", "cross-site")
                .header("sec-fetch-mode", mode)
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(send(req("no-cors")).await.status(), StatusCode::FORBIDDEN);
        assert_eq!(send(req("navigate")).await.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn page_has_security_headers() {
        let res = get_with_host("/", "127.0.0.1:7420").await;
        assert_eq!(res.status(), StatusCode::OK);
        let h = res.headers();
        let csp = h
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.contains("trusted-types gpu-mon"));
        assert!(!csp.contains("data:"));
        assert_eq!(h.get(MARKER_HEADER).unwrap(), VERSION);
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("Waiting for the first reading"));
    }

    #[tokio::test]
    async fn bad_query_falls_back_to_the_default_view() {
        let res = get_with_host("/?window=abc&gpu=-1", "127.0.0.1:7420").await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_is_503_before_first_sample() {
        let res = get_with_host("/healthz", "localhost:7420").await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn show_requires_marker_header_and_no_origin() {
        let post = |marker: bool, origin: bool| {
            let mut b = HttpRequest::post("/api/v1/show").header("host", "127.0.0.1:7420");
            if marker {
                b = b.header(MARKER_HEADER, "1");
            }
            if origin {
                b = b.header("origin", "http://127.0.0.1:7420");
            }
            b.body(Body::empty()).unwrap()
        };
        assert_eq!(
            send(post(false, false)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(send(post(true, true)).await.status(), StatusCode::FORBIDDEN);
        // No hook in this router: not found rather than shown.
        assert_eq!(
            send(post(true, false)).await.status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn marker_is_read_from_headers_only() {
        assert!(has_marker("HTTP/1.1 200 OK\r\nX-Gpu-Mon: 0.1.0\r\n\r\n{}"));
        assert!(!has_marker(
            "HTTP/1.1 200 OK\r\nServer: x\r\n\r\nx-gpu-mon: 1"
        ));
    }

    #[tokio::test]
    async fn probe_and_show_over_a_real_socket() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&shown);
        let hook: ShowHook = Arc::new(move || flag.store(true, Ordering::SeqCst));
        let shutdown = Shutdown::new();
        let r = router(
            Hub::new(Duration::from_secs(1), 60),
            port,
            Some(hook),
            shutdown.signal(),
        );
        tokio::spawn(serve(listener, r, shutdown.signal()));
        assert_eq!(probe(port).await, Existing::GpuMon);
        assert!(request_show(port).await);
        assert!(shown.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn claim_identifies_who_holds_the_port() {
        let free = claim(0).await.unwrap();
        let port = free.local_addr().unwrap().port();
        let shutdown = Shutdown::new();
        let r = router(
            Hub::new(Duration::from_secs(1), 60),
            port,
            None,
            shutdown.signal(),
        );
        tokio::spawn(serve(free, r, shutdown.signal()));
        let got = claim(port).await;
        assert!(matches!(got, Err(ClaimError::GpuMon)), "{got:?}");

        // A listener that never answers HTTP is "some other program".
        let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = silent.local_addr().unwrap().port();
        let got = claim(port).await;
        assert!(matches!(got, Err(ClaimError::Other)), "{got:?}");
    }

    /// An open dashboard tab must not keep the server from shutting down.
    #[tokio::test]
    async fn shutdown_ends_open_streams() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shutdown = Shutdown::new();
        let r = router(
            Hub::new(Duration::from_secs(1), 60),
            port,
            None,
            shutdown.signal(),
        );
        let server = tokio::spawn(serve(listener, r, shutdown.signal()));
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let req = format!("GET /api/v1/stream HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        client.write_all(req.as_bytes()).await.unwrap();
        // Wait for the first frame, so the stream is really open.
        let mut buf = [0u8; 1024];
        let n = client.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).contains("200 OK"));
        shutdown.trigger();
        let done = tokio::time::timeout(Duration::from_secs(5), server).await;
        assert!(done.is_ok(), "server still running with a stream open");
    }

    /// With no sample arriving, a stream still sends frames, so the page can
    /// say "Stale" instead of "Disconnected".
    #[tokio::test(start_paused = true)]
    async fn stream_sends_heartbeat_frames() {
        let shutdown = Shutdown::new();
        let res = app_with(&shutdown)
            .oneshot(
                HttpRequest::get("/api/v1/stream")
                    .header("host", "127.0.0.1:7420")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body = res.into_body();
        let mut frames = 0;
        while frames < 3 {
            let chunk = body.frame().await.unwrap().unwrap();
            if let Some(data) = chunk.data_ref() {
                frames += String::from_utf8_lossy(data)
                    .matches("event: frame")
                    .count();
            }
        }
        assert_eq!(frames, 3);
    }
}
