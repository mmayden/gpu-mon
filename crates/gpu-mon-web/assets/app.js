// gpu-mon page behaviour. Everything shown is rendered by the Rust server; this
// script only (1) swaps in each live frame from the event stream, (2) notices a
// lost connection, (3) draws the hover crosshair and tooltip, and (4) switches
// the colour theme. Untrusted text (process and GPU names) is only ever placed
// with textContent here; the server escapes it in the frames.
"use strict";

(function () {
  const live = document.getElementById("live");
  const banner = document.getElementById("conn");
  const announce = document.getElementById("announce");
  const pulse = document.querySelector(".pulse");
  const themeBtn = document.getElementById("theme");
  if (!live) return;

  // The only HTML this page ever parses is a frame from its own server. The
  // Content-Security-Policy enforces that through this one Trusted Types policy.
  const policy = window.trustedTypes && window.trustedTypes.createPolicy
    ? window.trustedTypes.createPolicy("gpu-mon", { createHTML: function (s) { return s; } })
    : null;

  // Screen readers hear this region; it is only changed on purpose.
  function say(text) {
    if (announce && announce.textContent !== text) announce.textContent = text;
  }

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
  // The tooltip is visual only; keyboard readings are announced through `say`.
  const tip = document.createElement("div");
  tip.className = "tip";
  tip.hidden = true;
  tip.setAttribute("aria-hidden", "true");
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

  // Same style as the server: "." for decimals, "," between thousands.
  function fmt(v, d) {
    if (v === null || v === undefined || !isFinite(v)) return "n/a";
    return v.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d });
  }

  function withUnit(text, unit) {
    if (text === "n/a") return text;
    return unit === "%" ? text + "%" : text + " " + unit;
  }

  function ago(ms) {
    const s = Math.round(ms / 1000);
    if (s <= 0) return "now";
    if (s < 60) return s + " s ago";
    const m = Math.floor(s / 60), r = s % 60;
    return r ? m + " min " + r + " s ago" : m + " min ago";
  }

  function hide(chart) {
    tip.hidden = true;
    const c = chart || (inspect && document.getElementById(inspect.id));
    if (!c) return;
    c.querySelectorAll(".xhair, .hoverdots .dot").forEach(function (el) {
      el.setAttribute("visibility", "hidden");
    });
  }

  // Draws the crosshair and tooltip at sample `idx`; returns the reading as text.
  function show(chart, idx, clientX, clientY) {
    const d = chartData(chart);
    if (!d || !d.t.length) { hide(chart); return ""; }
    idx = Math.max(0, Math.min(d.t.length - 1, idx));
    const t = d.t[idx];
    const span = Math.max(1, d.tmax - d.tmin);
    const x = d.x0 + ((t - d.tmin) / span) * (d.x1 - d.x0);
    const xhair = chart.querySelector(".xhair");
    xhair.setAttribute("x1", x);
    xhair.setAttribute("x2", x);
    xhair.setAttribute("visibility", "visible");
    const dots = chart.querySelectorAll(".hoverdots .dot");

    const spoken = [ago(d.t1 - t)];
    tip.textContent = "";
    const when = document.createElement("div");
    when.className = "when";
    when.textContent = spoken[0];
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
      const text = withUnit(fmt(v, d.d), d.unit);
      spoken.push(s.n + " " + text);
      const row = document.createElement("div");
      row.className = "row";
      const key = document.createElement("span");
      key.className = "key s" + s.k;
      const val = document.createElement("span");
      val.className = "v";
      val.textContent = text;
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
    return spoken.join(", ");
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

  // Redraws the inspection after a frame swap or a move. Returns the reading.
  function reapply() {
    if (!inspect) return "";
    const chart = document.getElementById(inspect.id);
    if (!chart) { inspect = null; tip.hidden = true; return ""; }
    const d = chartData(chart);
    if (!d || !d.t.length) { hide(chart); return ""; }
    if (inspect.mode === "pointer") {
      return show(chart, indexAtPointer(chart, inspect.x), inspect.x, inspect.y);
    }
    const svg = chart.querySelector(".plot");
    const ctm = svg.getScreenCTM();
    if (!ctm) return "";
    const idx = Math.max(0, d.t.length - 1 - inspect.back);
    const xv = d.x0 + ((d.t[idx] - d.tmin) / Math.max(1, d.tmax - d.tmin)) * (d.x1 - d.x0);
    const p = new DOMPoint(xv, d.y0).matrixTransform(ctm);
    return show(chart, idx, p.x, p.y);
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

  // Keyboard: focus a chart, then Left/Right step through samples, Home/End
  // jump to the ends, Escape closes.
  let swapping = false;
  live.addEventListener("focusin", function (e) {
    const chart = e.target.classList && e.target.classList.contains("plot") && e.target.closest(".chart");
    if (!chart) return;
    // A frame swap refocuses the same chart: keep the reader's place.
    if (swapping && inspect && inspect.mode === "key" && inspect.id === chart.id) return;
    if (inspect) hide();
    inspect = { id: chart.id, mode: "key", back: 0 };
    say(reapply());
  });
  live.addEventListener("focusout", function (e) {
    if (swapping) return;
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
    say(reapply());
  });

  // ---- Live stream -----------------------------------------------------------
  let lastFrame = Date.now();
  let source = null;
  let pending = null;
  let lastState = null;

  // True while the reader has text selected in the live region: swapping now
  // would throw the selection away, so frames wait until it is cleared.
  function selecting() {
    const sel = window.getSelection && window.getSelection();
    return !!(sel && !sel.isCollapsed && sel.rangeCount &&
      live.contains(sel.getRangeAt(0).commonAncestorContainer));
  }
  document.addEventListener("selectionchange", function () {
    if (pending !== null && !selecting()) { const html = pending; pending = null; swap(html); }
  });

  function swap(html) {
    // Keep open table views, sideways scroll and keyboard focus across the swap.
    const open = new Set(Array.from(live.querySelectorAll("details[open]"), function (d) { return d.dataset.key; }));
    const procs = live.querySelector(".procs");
    const scrollX = procs ? procs.scrollLeft : 0;
    const active = document.activeElement;
    let refocus = null;
    if (active && live.contains(active)) {
      if (active.classList.contains("plot")) {
        refocus = "#" + CSS.escape(active.closest(".chart").id) + " .plot";
      } else if (active.tagName === "SUMMARY" && active.parentElement.dataset.key) {
        refocus = 'details[data-key="' + CSS.escape(active.parentElement.dataset.key) + '"] > summary';
      }
    }
    swapping = true;
    try {
      live.innerHTML = policy ? policy.createHTML(html) : html;
      live.querySelectorAll("details[data-key]").forEach(function (d) {
        if (open.has(d.dataset.key)) d.open = true;
      });
      const newProcs = live.querySelector(".procs");
      if (newProcs) newProcs.scrollLeft = scrollX;
      if (refocus) {
        const el = live.querySelector(refocus);
        if (el) el.focus({ preventScroll: true });
      }
    } finally {
      swapping = false;
    }
    reapply();
    const pill = live.querySelector(".pill");
    const state = pill ? pill.dataset.state : null;
    if (lastState !== null && state !== lastState && pill) say("Status: " + pill.textContent.trim());
    lastState = state;
    if (state === "live") beat();
    if (pulse) pulse.classList.toggle("down", state !== "live");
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
        lastState = "disconnected";
        say("Lost connection to the gpu-mon service. Retrying.");
      }
    }
    if (banner) banner.hidden = ok;
    live.classList.toggle("frozen", !ok);
    if (pulse && !ok) pulse.classList.add("down");
  }

  function beat() {
    if (!pulse) return;
    pulse.classList.remove("beat");
    void pulse.offsetWidth; // restart the animation
    pulse.classList.add("beat");
  }

  function connect() {
    if (source) source.close();
    lastFrame = Date.now();
    const es = new EventSource(live.dataset.stream);
    source = es;
    es.addEventListener("frame", function (e) {
      lastFrame = Date.now();
      setConnected(true);
      if (selecting()) { pending = e.data; return; }
      pending = null;
      swap(e.data);
    });
    es.addEventListener("error", function () {
      // The browser retries on its own unless the stream was closed for good.
      if (es === source && es.readyState === EventSource.CLOSED) {
        setTimeout(function () { if (es === source) connect(); }, 3000);
      }
    });
  }

  // A hidden tab or window needs no frames: stop the stream, resume on return.
  document.addEventListener("visibilitychange", function () {
    if (!window.EventSource) return;
    if (document.hidden) {
      if (source) { source.close(); source = null; }
    } else if (!source) {
      connect();
    }
  });

  // The server sends a frame at least every 2 s; silence means it is gone.
  setInterval(function () {
    if (source && !document.hidden && Date.now() - lastFrame > 5000) setConnected(false);
  }, 1000);

  if (window.EventSource && !document.hidden) connect();
})();
