// Run before the first paint, without requiring inline scripts in the desktop CSP.
{
  let preference;
  try { preference = localStorage.getItem("pi_n_theme_v1"); } catch { /* Follow the system. */ }
  if (preference === "dark" || (preference !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)) {
    document.documentElement.classList.add("dark");
  }
}
