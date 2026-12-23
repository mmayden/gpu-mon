// gpu-mon page behaviour. Everything shown is rendered by the Rust server; this
// script only (1) swaps in each live frame from the event stream, (2) notices a
// lost connection, (3) draws the hover crosshair and tooltip, and (4) switches
// the colour theme. Untrusted text (process and GPU names) is only ever placed
// with textContent here; the server escapes it in the frames.
"use strict";

(function () {
  const live = document.getElementById("live");
  const banner = document.getElementById("conn");
  const pulse = document.querySelector(".pulse");
  const themeBtn = document.getElementById("theme");
  if (!live) return;

  // ---- Theme: auto -> light -> dark -> auto --------------------------------
  const THEMES = ["auto", "light", "dark"];
  function currentTheme() {
    return document.documentElement.dataset.theme || "auto";
  }
  function applyTheme(t) {
    if (t === "auto") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = t;
    try {
      if (t === "auto") localStorage.removeItem("gpu-mon-theme");
      else localStorage.setItem("gpu-mon-theme", t);
    } catch (e) { /* storage blocked: theme lasts for this page only */ }
    if (themeBtn) themeBtn.textContent = "Theme: " + t;
  }
  if (themeBtn) {
    themeBtn.textContent = "Theme: " + currentTheme();
    themeBtn.addEventListener("click", function () {
      applyTheme(THEMES[(THEMES.indexOf(currentTheme()) + 1) % THEMES.length]);
    });
  }

  // ---- Tooltip and crosshair ------------------------------------------------
  const tip = document.createElement("div");
  tip.className = "tip";
  tip.hidden = true;
  tip.setAttribute("role", "status");
  document.body.appendChild(tip);

  const dataCache = new WeakMap();
  function chartData(chart) {
    let d = dataCache.get(chart);
    if (!d) {
      const el = chart.querySelector(".chart-data");
      try { d = JSON.parse(el ? el.textContent : "null"); } catch (e) { d = null; }
      dataCache.set(chart, d);
    }
    return d;
  }

  // What the reader is inspecting, kept across frames:
  // {id, mode: "pointer", x, y} or {id, mode: "key", back} (samples from newest).
  let inspect = null;

  function nearestIndex(times, t) {
    let lo = 0, hi = times.length - 1;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (times[mid] < t) lo = mid + 1; else hi = mid;
    }
    if (lo > 0 && Math.abs(times[lo - 1] - t) <= Math.abs(times[lo] - t)) lo -= 1;
    return lo;
  }

  function fmt(v, d) {
    if (v === null || v === undefined || !isFinite(v)) return "n/a";
    return v.toLocaleString(undefined, { minimumFractionDigits: d, maximumFractionDigits: d });
  }

  function ago(ms) {
    const s = Math.round(ms / 1000);
    if (s <= 0) return "now";
    if (s < 60) return s + " s ago";
    return Math.floor(s / 60) + " min " + (s % 60) + " s ago";
  }

  function hide(chart) {
    tip.hidden = true;
    const c = chart || (inspect && document.getElementById(inspect.id));
    if (!c) return;
    c.querySelectorAll(".xhair, .hoverdots .dot").forEach(function (el) {
      el.setAttribute("visibility", "hidden");
    });
  }

  function show(chart, idx, clientX, clientY) {
    const d = chartData(chart);
    if (!d || !d.t.length) return hide(chart);
    idx = Math.max(0, Math.min(d.t.length - 1, idx));
    const t = d.t[idx];
    const span = Math.max(1, d.tmax - d.tmin);
    const x = d.x0 + ((t - d.tmin) / span) * (d.x1 - d.x0);
    const xhair = chart.querySelector(".xhair");
    xhair.setAttribute("x1", x);
    xhair.setAttribute("x2", x);
    xhair.setAttribute("visibility", "visible");
    const dots = chart.querySelectorAll(".hoverdots .dot");

    tip.textContent = "";
    const when = document.createElement("div");
    when.className = "when";
    when.textContent = ago(d.t1 - t);
    tip.appendChild(when);
    d.s.forEach(function (s, i) {
      const v = s.v[idx];
      const dot = dots[i];
      if (dot) {
        if (v === null || v === undefined) {
          dot.setAttribute("visibility", "hidden");
        } else {
          const y = d.y1 - Math.min(1, Math.max(0, v / d.top)) * (d.y1 - d.y0);
          dot.setAttribute("cx", x);
          dot.setAttribute("cy", y);
          dot.setAttribute("visibility", "visible");
        }
      }
      const row = document.createElement("div");
      row.className = "row";
      const key = document.createElement("span");
      key.className = "key s" + s.k;
      const val = document.createElement("span");
      val.className = "v";
      val.textContent = fmt(v, d.d) + " " + d.unit;
      const name = document.createElement("span");
      name.className = "n";
      name.textContent = s.n;
      row.append(key, val, name);
      tip.appendChild(row);
    });
    tip.hidden = false;
    const pad = 14;
    const w = tip.offsetWidth, h = tip.offsetHeight;
    let left = clientX + pad, top = clientY + pad;
    if (left + w > window.innerWidth - 4) left = clientX - w - pad;
    if (top + h > window.innerHeight - 4) top = clientY - h - pad;
    tip.style.left = Math.max(4, left) + "px";
    tip.style.top = Math.max(4, top) + "px";
  }

  function indexAtPointer(chart, clientX) {
    const d = chartData(chart);
    const svg = chart.querySelector(".plot");
    if (!d || !svg || !d.t.length) return -1;
    const ctm = svg.getScreenCTM();
    if (!ctm) return -1;
    const p = new DOMPoint(clientX, 0).matrixTransform(ctm.inverse());
    const t = d.tmin + ((p.x - d.x0) / (d.x1 - d.x0)) * (d.tmax - d.tmin);
    return nearestIndex(d.t, t);
  }

  function reapply() {
    if (!inspect) return;
    const chart = document.getElementById(inspect.id);
    if (!chart) { inspect = null; tip.hidden = true; return; }
    const d = chartData(chart);
    if (!d || !d.t.length) return hide(chart);
    if (inspect.mode === "pointer") {
      show(chart, indexAtPointer(chart, inspect.x), inspect.x, inspect.y);
    } else {
      const svg = chart.querySelector(".plot");
      const ctm = svg.getScreenCTM();
      if (!ctm) return;
      const idx = Math.max(0, d.t.length - 1 - inspect.back);
      const xv = d.x0 + ((d.t[idx] - d.tmin) / Math.max(1, d.tmax - d.tmin)) * (d.x1 - d.x0);
      const p = new DOMPoint(xv, d.y0).matrixTransform(ctm);
      show(chart, idx, p.x, p.y);
    }
  }

  live.addEventListener("pointermove", function (e) {
    const plot = e.target.closest && e.target.closest(".plot");
    const chart = plot && plot.closest(".chart");
    if (!chart) {
      if (inspect && inspect.mode === "pointer") { hide(); inspect = null; }
      return;
    }
    if (inspect && inspect.id !== chart.id) hide();
    inspect = { id: chart.id, mode: "pointer", x: e.clientX, y: e.clientY };
    reapply();
  });
  live.addEventListener("pointerleave", function () {
    if (inspect && inspect.mode === "pointer") { hide(); inspect = null; }
  });

  // Keyboard: focus a chart, then Left/Right step through samples, End = newest.
  live.addEventListener("focusin", function (e) {
    const chart = e.target.classList && e.target.classList.contains("plot") && e.target.closest(".chart");
    if (!chart) return;
    if (inspect) hide();
    inspect = { id: chart.id, mode: "key", back: 0 };
    reapply();
  });
  live.addEventListener("focusout", function (e) {
    if (inspect && inspect.mode === "key" && e.target.classList && e.target.classList.contains("plot")) {
      hide(); inspect = null;
    }
  });
  live.addEventListener("keydown", function (e) {
    if (!inspect || inspect.mode !== "key") return;
    const chart = document.getElementById(inspect.id);
    const d = chart && chartData(chart);
    if (!d) return;
    const max = d.t.length - 1;
    if (e.key === "ArrowLeft") inspect.back = Math.min(max, inspect.back + 1);
    else if (e.key === "ArrowRight") inspect.back = Math.max(0, inspect.back - 1);
    else if (e.key === "End") inspect.back = 0;
    else if (e.key === "Home") inspect.back = max;
    else if (e.key === "Escape") { hide(); inspect = null; return; }
    else return;
    e.preventDefault();
    reapply();
  });

  // ---- Live stream -----------------------------------------------------------
  let lastFrame = Date.now();
  let source = null;

  function swap(html) {
    // Keep open table views and keyboard focus across the swap.
    const open = new Set(Array.from(live.querySelectorAll("details[open]"), function (d) { return d.dataset.key; }));
    // Remember what had keyboard focus: a chart plot, or a table toggle.
    const active = document.activeElement;
    let refocus = null;
    if (active && live.contains(active)) {
      if (active.classList.contains("plot")) {
        refocus = "#" + CSS.escape(active.closest(".chart").id) + " .plot";
      } else if (active.tagName === "SUMMARY" && active.parentElement.dataset.key) {
        refocus = 'details[data-key="' + CSS.escape(active.parentElement.dataset.key) + '"] > summary';
      }
    }
    live.innerHTML = html;
    live.querySelectorAll("details[data-key]").forEach(function (d) {
      if (open.has(d.dataset.key)) d.open = true;
    });
    if (refocus) {
      const el = live.querySelector(refocus);
      if (el) el.focus({ preventScroll: true });
    }
    reapply();
  }

  function setConnected(ok) {
    if (!ok) {
      // The frozen frame must not keep claiming "Live".
      const pill = live.querySelector(".pill");
      if (pill && pill.dataset.state !== "disconnected") {
        pill.dataset.state = "disconnected";
        pill.className = "pill critical";
        pill.textContent = "";
        const icon = document.createElement("span");
        icon.className = "icon";
        icon.setAttribute("aria-hidden", "true");
        icon.textContent = "\u2715";
        pill.append(icon, "Disconnected");
      }
    }
    if (banner) banner.hidden = ok;
    live.classList.toggle("frozen", !ok);
    if (pulse) pulse.classList.toggle("down", !ok);
  }

  function beat() {
    if (!pulse) return;
    pulse.classList.remove("beat");
    void pulse.offsetWidth; // restart the animation
    pulse.classList.add("beat");
  }

  function connect() {
    if (source) source.close();
    source = new EventSource(live.dataset.stream);
    source.addEventListener("frame", function (e) {
      lastFrame = Date.now();
      setConnected(true);
      swap(e.data);
      const pill = live.querySelector(".pill");
      if (pill && pill.dataset.state === "live") beat();
      if (pulse) pulse.classList.toggle("down", !pill || pill.dataset.state !== "live");
    });
    source.addEventListener("error", function () {
      // The browser retries on its own unless the stream was closed for good.
      if (source.readyState === EventSource.CLOSED) setTimeout(connect, 3000);
    });
  }

  // A frame arrives every sampling interval; silence means the service is gone.
  setInterval(function () {
    if (Date.now() - lastFrame > 5000) setConnected(false);
  }, 1000);

  if (window.EventSource) connect();
})();
