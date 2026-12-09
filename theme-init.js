/* Applies the saved (or system) theme before first paint to avoid a flash.
   Kept as an external file so the Content-Security-Policy can forbid inline scripts. */
(function () {
  try {
    var saved = localStorage.getItem("desttraky-site-theme");
    var dark = window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
    var theme = saved === "dark" || saved === "light" ? saved : dark ? "dark" : "light";
    document.documentElement.setAttribute("data-theme", theme);
  } catch (e) {}
})();
