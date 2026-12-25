/* CQ — cqradio.app progressive enhancement.
 * Zero cookies, zero tracking, zero external requests.
 */
(function () {
  "use strict";

  // Copy button for CLI snippets.
  document.querySelectorAll("[data-copy]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var text = btn.getAttribute("data-copy");
      if (!text || !navigator.clipboard) return;
      navigator.clipboard.writeText(text).then(function () {
        var orig = btn.textContent;
        btn.textContent = "Copied";
        setTimeout(function () { btn.textContent = orig; }, 1400);
      }).catch(function () {});
    });
  });

  // Optional hydration from /api/stats (Cloudflare Pages Function).
  // Stays on the honest "Private Alpha" text if static or unavailable.
  var out = document.getElementById("dl-stats-value");
  if (!out || typeof fetch !== "function") return;

  fetch("/api/stats", { headers: { Accept: "application/json" } })
    .then(function (r) { return r.ok ? r.json() : null; })
    .then(function (data) {
      if (!data) return;
      var ghTotal = data.github && typeof data.github.total_downloads === "number"
        ? data.github.total_downloads
        : null;
      var kvTotal = data.redirects && typeof data.redirects.total === "number"
        ? data.redirects.total
        : null;

      if (ghTotal !== null && ghTotal > 0) {
        out.textContent = ghTotal.toLocaleString("en-US") + " GitHub release downloads"
          + (data.github.tag ? " (" + data.github.tag + ")" : "");
      } else if (kvTotal !== null && kvTotal > 0) {
        out.textContent = kvTotal.toLocaleString("en-US") + " release redirects recorded";
      }
    })
    .catch(function () {
      // Static preview or Private Alpha gate: keep honest default.
    });
})();
