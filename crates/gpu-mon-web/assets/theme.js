// Applies the saved colour theme before first paint. Loaded without defer on purpose.
(function () {
  try {
    var t = localStorage.getItem("gpu-mon-theme");
    if (t === "light" || t === "dark") document.documentElement.dataset.theme = t;
  } catch (e) { /* storage blocked: follow the OS */ }
})();
