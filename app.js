/* DestTraky website — interactions.
   All DOM is built with createElement/textContent (no innerHTML), so nothing typed into the
   sandbox can ever be interpreted as markup. */
(function () {
  "use strict";

  var root = document.documentElement;
  var reduceMotion = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function $(id) {
    return document.getElementById(id);
  }

  function el(tag, cls, text) {
    var node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text != null) node.textContent = text;
    return node;
  }

  /* ---------- Theme ---------- */

  var themeBtn = $("theme-toggle");
  var metaTheme = $("meta-theme-color");

  function syncThemeUi() {
    var dark = root.getAttribute("data-theme") === "dark";
    if (themeBtn) themeBtn.setAttribute("aria-label", dark ? "Switch to light theme" : "Switch to dark theme");
    if (metaTheme) metaTheme.setAttribute("content", dark ? "#141311" : "#eeedea");
    syncGalleryImage();
  }

  if (themeBtn) {
    themeBtn.addEventListener("click", function () {
      var next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try {
        localStorage.setItem("desttraky-site-theme", next);
      } catch (e) {}
      syncThemeUi();
    });
  }

  /* ---------- Day strip ---------- */

  function m(hhmm) {
    var p = hhmm.split(":");
    return Number(p[0]) * 60 + Number(p[1]);
  }

  var CAT_LABEL = {
    deep: "Deep work",
    productive: "Productive",
    neutral: "Neutral",
    distracting: "Distracting",
    idle: "Idle, not counted",
    offline: "Not at the computer",
  };

  // One plausible Tuesday. [start, end, app, window title, category]
  var DAY = [
    ["08:58", "09:12", "Outlook", "Inbox — 14 unread", "neutral"],
    ["09:12", "10:25", "VS Code", "tracker.rs — DestTraky", "deep"],
    ["10:25", "10:41", "Google Chrome", "PR #128 · DestTraky · GitHub", "productive"],
    ["10:41", "11:47", "VS Code", "rules.rs — DestTraky", "deep"],
    ["11:47", "12:06", "Google Chrome", "Lofi beats to code to - YouTube", "distracting"],
    ["12:06", "12:31", "Slack", "#releases", "neutral"],
    ["12:31", "13:22", null, "Lunch", "idle"],
    ["13:22", "14:00", "Figma", "Settings screen v3 · Figma", "productive"],
    ["14:00", "14:50", "VS Code", "focus.rs — DestTraky", "deep"],
    ["14:50", "15:01", "Discord", "#general — Rust Community", "distracting"],
    ["15:01", "16:08", "Windows Terminal", "cargo test -p pulsetrack-core", "deep"],
    ["16:08", "16:24", "Google Chrome", "r/rust - Reddit", "distracting"],
    ["16:24", "16:31", null, "Away from keyboard", "idle"],
    ["16:31", "17:40", "VS Code", "TimelineStrip.tsx — DestTraky", "deep"],
    ["17:40", "18:05", "Notion", "Weekly notes", "neutral"],
    ["18:05", "18:16", "DestTraky", "Overview · Today", "productive"],
  ].map(function (r) {
    return { start: m(r[0]), end: m(r[1]), app: r[2], title: r[3], cat: r[4] };
  });

  var strip = $("strip");
  var laneState = $("lane-state");
  var laneApps = $("lane-apps");
  var cursor = $("strip-cursor");
  var minute = m("10:45");

  function pct(min) {
    return (min / 1440) * 100 + "%";
  }

  function fmt(min) {
    var h = Math.floor(min / 60);
    var mm = min % 60;
    return (h < 10 ? "0" : "") + h + ":" + (mm < 10 ? "0" : "") + mm;
  }

  function fmtDur(mins) {
    var h = Math.floor(mins / 60);
    var mm = mins % 60;
    return h ? h + "h " + mm + "m" : mm + "m";
  }

  function segAt(min) {
    for (var i = 0; i < DAY.length; i++) {
      if (min >= DAY[i].start && min < DAY[i].end) return DAY[i];
    }
    return null;
  }

  function buildStrip() {
    if (!strip || !laneState || !laneApps) return;
    var active = 0;
    DAY.forEach(function (s, i) {
      var delay = reduceMotion ? 0 : (s.start - DAY[0].start) / (DAY[DAY.length - 1].end - DAY[0].start);

      var st = el("div", "seg");
      st.setAttribute("data-cat", s.cat === "idle" ? "idle" : "online");
      st.style.left = pct(s.start);
      st.style.width = pct(s.end - s.start);
      st.style.setProperty("--d", (delay * 1.4).toFixed(3) + "s");
      laneState.appendChild(st);

      if (s.cat !== "idle") {
        active += s.end - s.start;
        var ap = el("div", "seg");
        ap.setAttribute("data-cat", s.cat);
        ap.setAttribute("data-i", String(i));
        ap.style.left = pct(s.start);
        ap.style.width = pct(s.end - s.start);
        ap.style.setProperty("--d", (delay * 1.4).toFixed(3) + "s");
        laneApps.appendChild(ap);
      }
    });
    var totals = $("strip-totals");
    if (totals) totals.textContent = fmtDur(active) + " active";

    if (!reduceMotion) {
      strip.classList.add("is-recording");
      window.setTimeout(function () {
        strip.classList.remove("is-recording");
      }, 2200);
    }
  }

  function render() {
    if (!strip) return;
    var s = segAt(minute);
    var cat = s ? s.cat : "offline";
    cursor.style.left = pct(minute);

    $("ro-time").textContent = fmt(minute);
    $("ro-swatch").setAttribute("data-cat", cat);
    $("ro-app").textContent = s ? s.app || "Idle" : "Offline";
    $("ro-title").textContent = s ? s.title : "Not at the computer";
    $("ro-cat").textContent = CAT_LABEL[cat];

    laneApps.querySelectorAll(".seg").forEach(function (node) {
      node.classList.toggle("is-active", s != null && node.getAttribute("data-i") === String(DAY.indexOf(s)));
    });

    strip.setAttribute("aria-valuenow", String(minute));
    strip.setAttribute(
      "aria-valuetext",
      fmt(minute) + ", " + (s ? (s.app ? s.app + ", " + CAT_LABEL[cat] : CAT_LABEL[cat]) : CAT_LABEL.offline)
    );
  }

  function minuteFromEvent(e) {
    var rect = strip.getBoundingClientRect();
    var x = Math.min(Math.max(e.clientX - rect.left, 0), rect.width - 1);
    return Math.round((x / rect.width) * 1439);
  }

  if (strip) {
    buildStrip();
    render();

    var dragging = false;
    strip.addEventListener("pointerdown", function (e) {
      dragging = true;
      strip.setPointerCapture(e.pointerId);
      minute = minuteFromEvent(e);
      render();
    });
    strip.addEventListener("pointermove", function (e) {
      // Mouse: follow hover. Touch/pen: only while pressed, so vertical scrolling still works.
      if (e.pointerType === "mouse" || dragging) {
        minute = minuteFromEvent(e);
        render();
      }
    });
    strip.addEventListener("pointerup", function () {
      dragging = false;
    });
    strip.addEventListener("pointercancel", function () {
      dragging = false;
    });

    strip.addEventListener("keydown", function (e) {
      var step = e.shiftKey ? 60 : 15;
      var next = minute;
      if (e.key === "ArrowRight" || e.key === "ArrowUp") next = minute + step;
      else if (e.key === "ArrowLeft" || e.key === "ArrowDown") next = minute - step;
      else if (e.key === "PageUp") next = minute + 60;
      else if (e.key === "PageDown") next = minute - 60;
      else if (e.key === "Home") next = 0;
      else if (e.key === "End") next = 1439;
      else return;
      e.preventDefault();
      minute = Math.min(1439, Math.max(0, next));
      render();
    });
  }

  /* ---------- Rule sandbox ---------- */

  // Same evaluation order as the app: window-title rules first (by priority), then app rules.
  var RULES = [
    { on: "title", regex: true, pattern: "PR #\\d+|pull/\\d+", cat: "productive", priority: 40, tag: "code-review" },
    { on: "title", regex: false, pattern: "tutorial", cat: "productive", priority: 35, tag: "learning" },
    { on: "title", regex: false, pattern: "github", cat: "productive", priority: 30, tag: "git" },
    { on: "title", regex: false, pattern: "youtube", cat: "distracting", priority: 20, tag: "video" },
    { on: "title", regex: false, pattern: "reddit", cat: "distracting", priority: 20, tag: "social" },
    { on: "app", regex: false, pattern: "Code.exe", cat: "deep", priority: 10, tag: "editor" },
    { on: "app", regex: false, pattern: "WindowsTerminal.exe", cat: "deep", priority: 10, tag: "cli" },
    { on: "app", regex: false, pattern: "Figma.exe", cat: "productive", priority: 10, tag: "design" },
    { on: "app", regex: false, pattern: "Discord.exe", cat: "distracting", priority: 10, tag: "chat" },
  ];

  function matches(rule, text) {
    if (!text) return false;
    var t = text.toLowerCase();
    if (rule.regex) {
      try {
        return new RegExp(rule.pattern, "i").test(text);
      } catch (e) {
        return false;
      }
    }
    if (rule.on === "app") {
      var p = rule.pattern.toLowerCase();
      var stem = p.replace(/\.exe$/, "");
      return t === p || t.replace(/\.exe$/, "") === stem || t.indexOf(stem) !== -1;
    }
    return t.indexOf(rule.pattern.toLowerCase()) !== -1;
  }

  function scheduleTag(d) {
    var day = d.getDay();
    var h = d.getHours();
    if (day === 0 || day === 6) return "Weekend";
    if (h >= 9 && h < 18) return "Work Hours";
    if (h >= 22 || h < 6) return "Late Night";
    return "After Hours";
  }

  var sbApp = $("sb-app");
  var sbTitle = $("sb-title");
  var sbRules = $("sb-rules");

  if (sbRules) {
    RULES.forEach(function (r, i) {
      var tr = el("tr");
      tr.setAttribute("data-i", String(i));
      tr.appendChild(el("td", null, r.on === "title" ? "Window title" : "App"));
      var td = el("td");
      td.appendChild(el("code", null, r.pattern));
      if (r.regex) td.appendChild(document.createTextNode(" (regex)"));
      tr.appendChild(td);
      tr.appendChild(el("td", null, CAT_LABEL[r.cat]));
      tr.appendChild(el("td", null, String(r.priority)));
      sbRules.appendChild(tr);
    });
  }

  function evaluate() {
    if (!sbApp || !sbTitle) return;
    var app = sbApp.value.trim();
    var title = sbTitle.value.trim();
    var byPrio = function (a, b) {
      return b.priority - a.priority || b.pattern.length - a.pattern.length;
    };
    var titleHits = RULES.filter(function (r) {
      return r.on === "title" && matches(r, title);
    }).sort(byPrio);
    var appHits = RULES.filter(function (r) {
      return r.on === "app" && matches(r, app);
    }).sort(byPrio);
    var winner = titleHits[0] || appHits[0] || null;

    var verdict = $("sb-verdict");
    var why = $("sb-why");
    var cat = winner ? winner.cat : "neutral";
    verdict.setAttribute("data-cat", cat);
    verdict.textContent = CAT_LABEL[cat];

    why.textContent = "";
    if (winner) {
      why.appendChild(document.createTextNode("Matched the " + (winner.on === "title" ? "title" : "app") + " rule "));
      why.appendChild(el("code", null, winner.pattern));
      if (winner.on === "app" && titleHits.length === 0) why.appendChild(document.createTextNode(" (no title rule applied)"));
    } else {
      why.textContent = "No rule matched, so it counts as Neutral";
    }

    var tags = $("sb-tags");
    tags.textContent = "";
    var seen = {};
    titleHits.concat(appHits).forEach(function (r) {
      if (!seen[r.tag]) {
        seen[r.tag] = true;
        tags.appendChild(el("span", "tag", "#" + r.tag));
      }
    });
    tags.appendChild(el("span", "tag", "#" + scheduleTag(new Date())));

    if (sbRules) {
      sbRules.querySelectorAll("tr").forEach(function (tr) {
        tr.classList.toggle("is-hit", winner != null && tr.getAttribute("data-i") === String(RULES.indexOf(winner)));
      });
    }
  }

  if (sbApp && sbTitle) {
    sbApp.addEventListener("input", evaluate);
    sbTitle.addEventListener("input", evaluate);
    document.querySelectorAll(".chip").forEach(function (chip) {
      chip.setAttribute("aria-pressed", "false");
      chip.addEventListener("click", function () {
        sbApp.value = chip.getAttribute("data-app") || "";
        sbTitle.value = chip.getAttribute("data-title") || "";
        document.querySelectorAll(".chip").forEach(function (c) {
          c.setAttribute("aria-pressed", c === chip ? "true" : "false");
        });
        evaluate();
      });
    });
    evaluate();
  }

  /* ---------- Screen gallery (ARIA tabs) ---------- */

  var VIEWS = {
    overview: {
      light: "assets/screenshots/overview-light.png",
      dark: "assets/screenshots/overview-dark.png",
      alt: "The Overview dashboard: active time, focus score, hourly focus columns, activity mix and top applications",
      note: "Active time, focus score and context switches, each compared with the previous period of the same length.",
    },
    timeline: {
      light: "assets/screenshots/timeline-light.png",
      dark: "assets/screenshots/timeline-dark.png",
      alt: "The Timeline view with online and idle state above colour-coded app sessions",
      note: "Zoom to 24, 12 or 6 hours, filter by app, tag or title, and log offline work by hand.",
    },
    waves: {
      light: "assets/screenshots/overview-waves-dark.png",
      dark: "assets/screenshots/overview-waves-dark.png",
      alt: "The Overview dashboard in dark theme showing the weekly waves chart",
      note: "Switch the focus chart from columns to waves to see the shape of your week.",
    },
    rules: {
      light: "assets/screenshots/rules-light.png",
      dark: "assets/screenshots/rules-light.png",
      alt: "The Rules screen with the rule tester, prioritised rules and the ignore list",
      note: "Rules, categories and the ignore list, with the same tester you tried above.",
    },
  };
  var currentView = "overview";
  var galleryImg = $("gallery-img");
  var galleryShot = $("gallery-shot");
  var galleryNote = $("gallery-note");
  var panel = $("gallery-panel");
  var tabs = Array.prototype.slice.call(document.querySelectorAll('.gallery-tabs [role="tab"]'));

  function syncGalleryImage() {
    if (!galleryImg) return;
    var v = VIEWS[currentView];
    var src = root.getAttribute("data-theme") === "dark" ? v.dark : v.light;
    if (galleryImg.getAttribute("src") !== src) galleryImg.setAttribute("src", src);
    galleryImg.alt = v.alt;
    galleryShot.setAttribute("data-src", src);
    galleryShot.setAttribute("data-caption", tabs.filter(function (t) { return t.getAttribute("data-view") === currentView; })[0].textContent);
    galleryNote.textContent = v.note;
  }

  function selectTab(tab, focus) {
    currentView = tab.getAttribute("data-view");
    tabs.forEach(function (t) {
      var on = t === tab;
      t.setAttribute("aria-selected", on ? "true" : "false");
      t.tabIndex = on ? 0 : -1;
    });
    panel.setAttribute("aria-labelledby", tab.id);
    if (focus) tab.focus();
    syncGalleryImage();
  }

  tabs.forEach(function (tab, i) {
    tab.addEventListener("click", function () {
      selectTab(tab, false);
    });
    tab.addEventListener("keydown", function (e) {
      var next = null;
      if (e.key === "ArrowRight") next = tabs[(i + 1) % tabs.length];
      else if (e.key === "ArrowLeft") next = tabs[(i - 1 + tabs.length) % tabs.length];
      else if (e.key === "Home") next = tabs[0];
      else if (e.key === "End") next = tabs[tabs.length - 1];
      if (next) {
        e.preventDefault();
        selectTab(next, true);
      }
    });
  });

  /* ---------- Lightbox (native <dialog>: focus trapping and Esc for free) ---------- */

  var lightbox = $("lightbox");
  var lbImg = $("lightbox-img");
  var lbCaption = $("lightbox-caption");
  var supportsDialog = lightbox && typeof lightbox.showModal === "function";

  document.addEventListener("click", function (e) {
    var shot = e.target.closest && e.target.closest(".shot");
    if (!shot) return;
    var src = shot.getAttribute("data-src");
    // Only ever open our own screenshots.
    if (!src || !/^assets\/screenshots\/[a-z0-9-]+\.png$/.test(src)) return;
    if (!supportsDialog) {
      window.open(src, "_blank", "noopener");
      return;
    }
    lbImg.src = src;
    var img = shot.querySelector("img");
    lbImg.alt = img ? img.alt : "";
    lbCaption.textContent = shot.getAttribute("data-caption") || "";
    lightbox.showModal();
  });

  if (supportsDialog) {
    $("lightbox-close").addEventListener("click", function () {
      lightbox.close();
    });
    lightbox.addEventListener("click", function (e) {
      if (e.target === lightbox) lightbox.close();
    });
  }

  /* ---------- Copy build command ---------- */

  var copyBtn = $("copy-build");
  var buildCmd = $("build-cmd");
  if (copyBtn && buildCmd) {
    copyBtn.addEventListener("click", function () {
      var text = buildCmd.textContent || "";
      var done = function (ok) {
        copyBtn.textContent = ok ? "Copied" : "Select and copy";
        window.setTimeout(function () {
          copyBtn.textContent = "Copy";
        }, 1800);
      };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(
          function () {
            done(true);
          },
          function () {
            done(false);
          }
        );
      } else {
        done(false);
      }
    });
  }

  syncThemeUi();
})();
