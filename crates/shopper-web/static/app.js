// Progressive results for /search/{id}: polls the server-rendered fragment
// until the search reaches a terminal state. No data is rendered client-side.
(function () {
  "use strict";
  function currentResults() {
    return document.getElementById("results");
  }
  function start() {
    var live = document.getElementById("results-live");
    var results = currentResults();
    if (!live || !results) {
      return;
    }
    if (results.dataset.terminal === "true") {
      return;
    }
    var url = results.dataset.fragmentUrl;
    if (!url) {
      return;
    }
    var inFlight = false;
    var timer = window.setInterval(function () {
      if (inFlight) {
        return;
      }
      inFlight = true;
      fetch(url, { credentials: "same-origin", headers: { "Accept": "text/html" } })
        .then(function (response) {
          if (!response.ok) {
            throw new Error("status " + response.status);
          }
          return response.text();
        })
        .then(function (html) {
          live.innerHTML = html;
          var updated = currentResults();
          if (!updated || updated.dataset.terminal === "true") {
            window.clearInterval(timer);
          }
        })
        .catch(function () {
          // Keeps polling; a transient failure does not erase shown results.
        })
        .finally(function () {
          inFlight = false;
        });
    }, 500);
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start);
  } else {
    start();
  }
})();
