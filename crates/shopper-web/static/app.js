// The shop works without this file: every filter, order and page is a link.
// With it, the results change in place, the page keeps where it was, stores
// that answer late come in by themselves, and a favorite or a theme does not
// reload.
// Nothing is drawn here: the server sends the part that changes.
(function () {
  "use strict";
  var POLL_MS = 1000;
  var part = { headers: { "X-Part": "results" }, credentials: "same-origin" };
  var latest = 0;
  var timer = 0;
  // A filter was changed inside the sheet of a phone: on closing it, the
  // person is shown the new list from its start, not from where the old one was.
  var sheetChanged = false;

  function shop() { return document.getElementById("results"); }
  function openSheets() {
    return Array.prototype.map.call(document.querySelectorAll(".sheet.open"), function (s) { return s.id; });
  }

  // What the person had open, scrolled or focused inside the part.
  function keep(root) {
    var focused = root.contains(document.activeElement) ? document.activeElement : null;
    var scroll = root.querySelector(".filters .sheet-scroll");
    return {
      sheets: openSheets(),
      open: Array.prototype.map.call(root.querySelectorAll("details[open][id]"), function (d) { return d.id; }),
      scroll: scroll ? scroll.scrollTop : 0,
      key: focused && focused.dataset ? focused.dataset.key : null
    };
  }
  function restore(root, was) {
    root.classList.add("still");
    was.sheets.concat(was.open).forEach(function (id) {
      var el = document.getElementById(id);
      if (!el) { return; }
      if (el.tagName === "DETAILS") { el.open = true; } else { el.classList.add("open"); }
    });
    var scroll = root.querySelector(".filters .sheet-scroll");
    if (scroll) { scroll.scrollTop = was.scroll; }
    if (was.key) {
      Array.prototype.some.call(root.querySelectorAll("[data-key]"), function (el) {
        if (el.dataset.key !== was.key) { return false; }
        el.focus({ preventScroll: true });
        return true;
      });
    }
    window.requestAnimationFrame(function () {
      window.requestAnimationFrame(function () { root.classList.remove("still"); });
    });
  }

  // `seen` is what the page shows, told only when it refreshes itself. The
  // server starts no search for that: only a person does.
  function load(url, then, seen) {
    var turn = ++latest;
    window.clearTimeout(timer);
    var ask = typeof seen === "string" ? { headers: { "X-Part": "results", "X-Seen": seen }, credentials: "same-origin" } : part;
    return fetch(url, ask).then(function (response) {
      // No other store has answered since: the page stays as it is.
      if (response.status === 204) { if (turn === latest) { watch(); } return null; }
      if (response.status === 401) { window.location.assign(url); return null; }
      if (!response.ok) { throw new Error("status " + response.status); }
      return response.text();
    }).then(function (html) {
      if (html === null || turn !== latest) { return; }
      var old = shop();
      if (!old) { return; }
      var was = keep(old);
      var holder = document.createElement("template");
      holder.innerHTML = html;
      var fresh = holder.content.getElementById("results");
      if (!fresh) { throw new Error("no results part"); }
      old.replaceWith(fresh);
      restore(fresh, was);
      photos(fresh);
      times(fresh);
      if (then) { then(fresh); }
      watch();
    });
  }

  function go(url, top) {
    load(url, function (fresh) {
      window.history.pushState({ shop: true }, "", fresh.dataset.url);
      if (top) { window.scrollTo({ top: 0 }); }
    }).catch(function () { window.location.assign(url); });
  }

  // Asks again while stores are answering, but not under someone's typing.
  function watch() {
    var root = shop();
    window.clearTimeout(timer);
    if (!root || root.dataset.running !== "true") { return; }
    timer = window.setTimeout(function () {
      var active = document.activeElement;
      if (document.hidden || (active && active.tagName === "INPUT" && root.contains(active))) { watch(); return; }
      load(window.location.href, null, root.dataset.seen || "").catch(watch);
    }, POLL_MS);
  }

  function closeSheets() {
    document.querySelectorAll(".sheet.open").forEach(function (s) { s.classList.remove("open"); });
    if (sheetChanged) {
      sheetChanged = false;
      window.scrollTo({ top: 0 });
    }
    if (window.location.hash) {
      window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search);
    }
  }

  function wear(theme) {
    document.documentElement.dataset.theme = theme;
    var scheme = document.querySelector("meta[name=color-scheme]");
    var chosen = document.querySelector('.swatch[value="' + theme + '"]');
    if (scheme && chosen) { scheme.content = chosen.dataset.scheme; }
    document.querySelectorAll(".swatch").forEach(function (swatch) {
      swatch.setAttribute("aria-pressed", swatch === chosen ? "true" : "false");
    });
  }

  // Says "Copiado" only when it was; otherwise the text stays selected.
  function copy(button) {
    var field = document.getElementById(button.dataset.copy);
    function done() {
      button.textContent = "Copiado";
      window.setTimeout(function () { button.textContent = "Copiar"; }, 2000);
    }
    function byHand() {
      field.focus();
      field.select();
      if (document.execCommand("copy")) { done(); }
    }
    if (!navigator.clipboard) { byHand(); return; }
    navigator.clipboard.writeText(field.value).then(done, byHand);
  }

  function photos(root) {
    root.querySelectorAll(".plate img").forEach(function (img) {
      function broken() { img.closest(".plate").classList.add("broken"); }
      if (img.complete && img.naturalWidth === 0 && img.loading !== "lazy") { broken(); }
      img.addEventListener("error", broken, { once: true });
    });
  }

  // The server sends UTC; the person reads the date and hour of their device.
  function times(root) {
    if (!window.Intl || !root.querySelectorAll) { return; }
    root.querySelectorAll("time[datetime]").forEach(function (node) {
      var at = new Date(node.getAttribute("datetime"));
      if (isNaN(at.getTime())) { return; }
      node.textContent = at.toLocaleString("pt-BR", {
        day: "2-digit", month: "2-digit", year: "numeric",
        hour: "2-digit", minute: "2-digit", hour12: false
      });
    });
  }

  document.addEventListener("click", function (event) {
    if (event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey) { return; }
    document.querySelectorAll("details.menu[open]").forEach(function (menu) {
      if (!menu.contains(event.target)) { menu.open = false; }
    });
    var copier = event.target.closest("[data-copy]");
    if (copier) { copy(copier); return; }
    var link = event.target.closest("a");
    if (!link) { return; }
    if (link.dataset.open) {
      event.preventDefault();
      document.getElementById(link.dataset.open).classList.add("open");
    } else if ("close" in link.dataset) {
      event.preventDefault();
      closeSheets();
    } else if ("photo" in link.dataset) {
      event.preventDefault();
      var track = document.getElementById("photos");
      track.scrollTo({ left: track.clientWidth * Number(link.dataset.photo), behavior: "smooth" });
    } else if ("swap" in link.dataset && shop()) {
      event.preventDefault();
      if (link.closest(".sheet.open")) { sheetChanged = true; }
      if (link.closest(".sort-sheet")) { closeSheets(); }
      go(link.href, link.dataset.swap === "top");
    }
  });

  document.addEventListener("submit", function (event) {
    var form = event.target;
    if ("swapForm" in form.dataset && shop()) {
      event.preventDefault();
      if (form.closest(".sheet.open")) { sheetChanged = true; }
      go(form.getAttribute("action") + "?" + new URLSearchParams(new FormData(form)).toString());
    } else if (form.classList.contains("themes") && event.submitter && event.submitter.value) {
      // The page wears the theme at once; the server keeps it for the next one.
      event.preventDefault();
      var chosen = event.submitter;
      var before = document.documentElement.dataset.theme;
      var body = new URLSearchParams(new FormData(form));
      body.set("theme", chosen.value);
      wear(chosen.value);
      fetch(form.getAttribute("action"), { method: "POST", body: body, headers: { "X-Part": "theme" }, credentials: "same-origin" })
        .then(function (response) { if (!response.ok) { throw new Error("status " + response.status); } })
        .catch(function () { wear(before); });
    } else if (form.classList.contains("heart")) {
      event.preventDefault();
      var button = form.querySelector("button");
      var action = form.querySelector("[name=action]");
      var body = new URLSearchParams(new FormData(form));
      button.disabled = true;
      fetch(form.getAttribute("action"), { method: "POST", body: body, headers: { "X-Part": "heart" }, credentials: "same-origin" })
        .then(function (response) {
          if (!response.ok) { throw new Error("status " + response.status); }
          var on = action.value === "add";
          action.value = on ? "remove" : "add";
          button.setAttribute("aria-pressed", on ? "true" : "false");
        })
        .catch(function () { form.submit(); })
        .finally(function () { button.disabled = false; });
    }
  });

  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape") {
      closeSheets();
      document.querySelectorAll("details.menu[open]").forEach(function (menu) {
        menu.open = false;
        menu.querySelector("summary").focus();
      });
      if (document.activeElement && document.activeElement.closest(".search")) { document.activeElement.blur(); }
      return;
    }
    var search = event.target.closest && event.target.closest(".search");
    if (!search || (event.key !== "ArrowDown" && event.key !== "ArrowUp")) { return; }
    var stops = [search.querySelector("input[type=search]")].concat(
      Array.prototype.slice.call(search.querySelectorAll(".suggest a:not([hidden])"))
    );
    var next = stops.indexOf(document.activeElement) + (event.key === "ArrowDown" ? 1 : -1);
    if (next >= 0 && next < stops.length) { event.preventDefault(); stops[next].focus(); }
  });

  // Suggestions narrow as one types; with nothing to offer they go away.
  function plain(text) { return text.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase(); }
  document.addEventListener("input", function (event) {
    var search = event.target.closest(".search");
    var list = search && search.querySelector(".suggest");
    if (!list) { return; }
    var typed = plain(event.target.value.trim());
    var any = false;
    list.querySelectorAll("a").forEach(function (link) {
      link.hidden = typed !== "" && plain(link.dataset.text).indexOf(typed) < 0;
      any = any || !link.hidden;
    });
    list.querySelectorAll(".pop-title").forEach(function (title) { title.hidden = typed !== ""; });
    list.hidden = !any;
  });

  window.addEventListener("popstate", function () {
    if (shop()) { load(window.location.href).catch(function () { window.location.reload(); }); }
  });

  function gallery() {
    var track = document.getElementById("photos");
    var thumbs = document.querySelectorAll(".thumbs a");
    if (!track || !thumbs.length) { return; }
    function mark() {
      var at = Math.round(track.scrollLeft / Math.max(track.clientWidth, 1));
      thumbs.forEach(function (thumb, index) {
        if (index === at) { thumb.setAttribute("aria-current", "true"); } else { thumb.removeAttribute("aria-current"); }
      });
    }
    track.addEventListener("scroll", mark, { passive: true });
    mark();
  }

  // The state of the devices changes by itself; a person using the part is
  // not interrupted.
  function live() {
    window.setTimeout(function () {
      var root = document.querySelector("[data-live]");
      if (!root) { return; }
      if (document.hidden || root.contains(document.activeElement)) { live(); return; }
      fetch("/sources", { headers: { "X-Part": root.id }, credentials: "same-origin" })
        .then(function (response) { return response.ok ? response.text() : null; })
        .then(function (html) {
          var holder = document.createElement("template");
          holder.innerHTML = html || "";
          var fresh = holder.content.getElementById(root.id);
          if (!fresh) { return; }
          var was = root.querySelector("details");
          var now = fresh.querySelector("details");
          if (was && now) { now.open = was.open; }
          root.replaceWith(fresh);
          times(fresh);
        })
        .catch(function () {})
        .finally(live);
    }, 5000);
  }

  document.addEventListener("DOMContentLoaded", function () {
    live();
    photos(document);
    times(document);
    gallery();
    if (window.location.hash === "#filters" || window.location.hash === "#sort") {
      document.getElementById(window.location.hash.slice(1)).classList.add("open");
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    }
    watch();
  });
})();
