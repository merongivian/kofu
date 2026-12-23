// Kofu's helper inside a TyranoScript game (the app adds it to the game's
// index.html: see vn_tyrano.rs). It talks with the player page around the
// game (its parent) by messages:
//   to the player: {kofu:"screen", glyphs, speaker}: the text on screen, each
//                  character's box (as the other engines report it);
//                  {kofu:"tap", x, y}: the game's text was tapped there;
//                  {kofu:"size", width, height}: the game's own size;
//                  {kofu:"picture", id, data}: the game's picture (JPEG);
//                  {kofu:"ended"}: the game closed itself.
//   from it: {kofu:"lookup", on}: taps on the text look words up (not passed
//            to the game); {kofu:"back"}; {kofu:"picture", id}.
(function () {
  "use strict";
  if (window.__kofuTyrano || window.parent === window) return;
  window.__kofuTyrano = true;

  var post = function (message) {
    window.parent.postMessage(message, "*");
  };
  // For the games' log: the page started, and what went wrong in it.
  var report = function (text) {
    post({ kofu: "log", text: String(text).slice(0, 500) });
  };
  report("started " + location.href + " " + navigator.userAgent);
  window.addEventListener("error", function (event) {
    var where = event.filename ? " (" + event.filename.split("/").slice(-2).join("/") + ":" + event.lineno + ")" : "";
    var target = event.target && event.target !== window && (event.target.src || event.target.href);
    report(target ? "failed to load " + target : "error: " + event.message + where);
  }, true);
  window.addEventListener("unhandledrejection", function (event) {
    report("unhandled: " + (event.reason && (event.reason.stack || event.reason.message) || event.reason));
  });
  var consoleError = console.error;
  console.error = function () {
    try {
      report("console: " + Array.prototype.map.call(arguments, String).join(" "));
    } catch (err) {}
    return consoleError.apply(console, arguments);
  };
  var nativeAlert = window.alert;
  window.alert = function (text) {
    report("alert: " + text);
    return nativeAlert && nativeAlert.call(window, text);
  };
  document.addEventListener("DOMContentLoaded", function () {
    report("page loaded; engine " + (window.TYRANO ? "present" : "missing"));
    keepGoingWithoutSound();
  });

  // Tyrano moves the story on only once a sound starts playing (and, for
  // some, ends): a sound the web view can't load or play would stop the
  // game for good (black from the first logo voice). Such a sound is
  // skipped instead, as if it had played.
  function keepGoingWithoutSound() {
    var Original = window.Howl;
    if (typeof Original !== "function" || Original.__kofu) return;
    var reported = 0;
    var skip = function (sound, what, src) {
      if (reported++ < 5) {
        var probe = document.createElement("audio");
        report("sound " + what + ": " + src + " (ogg " + (probe.canPlayType('audio/ogg; codecs="vorbis"') || "no") +
          ", m4a " + (probe.canPlayType("audio/mp4") || "no") + ")");
      }
      setTimeout(function () {
        try {
          sound._emit("play");
          sound._emit("end");
        } catch (err) {}
      }, 0);
    };
    var Howl = function (options) {
      var sound = new Original(options);
      var src = options && options.src;
      sound.once("loaderror", function () {
        skip(sound, "didn't load", src);
      });
      sound.once("playerror", function () {
        skip(sound, "didn't play", src);
      });
      return sound;
    };
    Howl.prototype = Original.prototype;
    Howl.__kofu = true;
    window.Howl = Howl;
  }
  var lookupOn = true;
  var glyphs = [];
  var last = "";

  // ------------------------------------------------- the text on screen --
  function readScreen() {
    var shownCache = new Map();
    var shown = function (el) {
      if (!el || el === document.documentElement || el === document.body) return true;
      if (shownCache.has(el)) return shownCache.get(el);
      var style = getComputedStyle(el);
      var ok =
        style.display !== "none" &&
        style.visibility !== "hidden" &&
        parseFloat(style.opacity) > 0.05 &&
        shown(el.parentElement);
      shownCache.set(el, ok);
      return ok;
    };
    var out = [];
    var range = document.createRange();
    var inners = document.querySelectorAll(".message_inner");
    for (var layer = 0; layer < inners.length; layer++) {
      var inner = inners[layer];
      if (!shown(inner)) continue;
      var vertical = !!inner.querySelector(".vertical_text");
      var walker = document.createTreeWalker(inner, NodeFilter.SHOW_TEXT);
      for (var node = walker.nextNode(); node; node = walker.nextNode()) {
        var parent = node.parentElement;
        // Furigana isn't the line's text.
        if (!parent || parent.closest("rt, rp") || !shown(parent)) continue;
        var text = node.data;
        for (var i = 0; i < text.length; i++) {
          var code = text.charCodeAt(i);
          var length = code >= 0xd800 && code <= 0xdbff ? 2 : 1;
          var char = text.substr(i, length);
          range.setStart(node, i);
          range.setEnd(node, i + length);
          i += length - 1;
          if (/\s/.test(char)) continue;
          var box = range.getBoundingClientRect();
          if (!box.width || !box.height) continue;
          out.push({
            t: char,
            x: Math.round(box.left * 10) / 10,
            y: Math.round(box.top * 10) / 10,
            w: Math.round(box.width * 10) / 10,
            h: Math.round(box.height * 10) / 10,
            v: vertical,
            l: layer,
          });
        }
      }
    }
    return { glyphs: out, speaker: speakerOf(shown) };
  }

  // The name shown with the text (the game's name box).
  function speakerOf(shown) {
    var stat = window.TYRANO && TYRANO.kag && TYRANO.kag.stat;
    var name = stat && stat.chara_ptext ? document.querySelector("." + stat.chara_ptext) : null;
    if (!name) name = document.querySelector(".chara_name_area");
    if (!name || !shown(name)) return null;
    var text = (name.textContent || "").trim();
    return text && text.length <= 20 ? text : null;
  }

  var sentSize = "";
  setInterval(function () {
    if (document.hidden) return;
    var now;
    try {
      now = readScreen();
    } catch (err) {
      return;
    }
    glyphs = now.glyphs;
    var key = JSON.stringify(now);
    if (key !== last) {
      last = key;
      post({ kofu: "screen", glyphs: now.glyphs, speaker: now.speaker });
    }
    var config = window.TYRANO && TYRANO.kag && TYRANO.kag.config;
    if (config && config.scWidth && config.scHeight) {
      var size = config.scWidth + "x" + config.scHeight;
      if (size !== sentSize) {
        sentSize = size;
        post({ kofu: "size", width: parseInt(config.scWidth, 10), height: parseInt(config.scHeight, 10) });
      }
    }
  }, 150);

  // ------------------------------------------- taps on the text: lookups --
  // A touch that starts on the game's text looks the word up when it lifts
  // (never passed to the game: the text doesn't move the story on); one
  // that slides away does nothing.
  var SLOP = 28;
  var held = null;
  var swallowUntil = 0;

  function onText(x, y) {
    if (!lookupOn || !glyphs.length) return false;
    var el = document.elementFromPoint(x, y);
    if (!el) return false;
    // Buttons and menus over the text stay the game's.
    if (el.closest("button, a, input, textarea, select, .glink_button, .button_menu, .layer_menu, .remodal, .remodal-wrapper, [class*='button']"))
      return false;
    for (var i = 0; i < glyphs.length; i++) {
      var g = glyphs[i];
      var pad = g.h / 2;
      if (x >= g.x - pad && x <= g.x + g.w + pad && y >= g.y - pad / 2 && y <= g.y + g.h + pad / 2) return true;
    }
    return false;
  }

  var stop = function (event) {
    event.stopImmediatePropagation();
    if (event.cancelable) event.preventDefault();
  };

  window.addEventListener(
    "pointerdown",
    function (event) {
      if (!event.isPrimary) {
        if (held) held.cancelled = true;
        return;
      }
      held = onText(event.clientX, event.clientY) ? { x: event.clientX, y: event.clientY, cancelled: false } : null;
      if (held) event.stopImmediatePropagation();
    },
    true,
  );
  window.addEventListener(
    "pointermove",
    function (event) {
      if (!held) return;
      if (Math.hypot(event.clientX - held.x, event.clientY - held.y) > SLOP) held.cancelled = true;
      event.stopImmediatePropagation();
    },
    true,
  );
  window.addEventListener(
    "pointerup",
    function (event) {
      if (!held) return;
      event.stopImmediatePropagation();
      if (!held.cancelled) post({ kofu: "tap", x: held.x, y: held.y });
      held = null;
      swallowUntil = Date.now() + 700;
    },
    true,
  );
  window.addEventListener(
    "pointercancel",
    function () {
      if (held) swallowUntil = Date.now() + 700;
      held = null;
    },
    true,
  );
  // What the touch would also send the game (touches, then the mouse
  // events and click a touch turns into).
  ["touchstart", "touchmove", "touchend", "mousedown", "mouseup", "click", "dblclick", "contextmenu"].forEach(function (type) {
    window.addEventListener(
      type,
      function (event) {
        if (held || Date.now() < swallowUntil) stop(event);
      },
      { capture: true, passive: false },
    );
  });

  // ------------------------------------------------- from the player --
  function back() {
    var $ = window.jQuery;
    if (!$) return;
    // An open menu or screen (save, load, settings, history): close it.
    var close = $(".menu_close:visible, .remodal-is-opened .remodal-close:visible, .layer_menu:visible .button_close:visible").first();
    if (close.length) {
      close.trigger("click");
      return;
    }
    // Else the game's right click (it hides the text box, or opens its menu).
    $(document).trigger($.Event("mousedown", { which: 3, button: 2 }));
  }

  function loadScript(src) {
    return new Promise(function (resolve, reject) {
      var script = document.createElement("script");
      script.src = src;
      script.onload = resolve;
      script.onerror = reject;
      document.head.appendChild(script);
    });
  }

  function picture(id) {
    var base = document.getElementById("tyrano_base") || document.body;
    var ready = window.html2canvas ? Promise.resolve() : loadScript("./tyrano/libs/html2canvas.js");
    ready
      .then(function () {
        return window.html2canvas(base, { logging: false, backgroundColor: "#000", scale: 1 });
      })
      .then(function (canvas) {
        post({ kofu: "picture", id: id, data: canvas.toDataURL("image/jpeg", 0.85) });
      })
      .catch(function () {
        post({ kofu: "picture", id: id, data: null });
      });
  }

  var firstTouch = true;
  window.addEventListener("pointerdown", function () {
    if (!firstTouch) return;
    firstTouch = false;
    setTimeout(function () {
      var kag = window.TYRANO && TYRANO.kag;
      report("first tap; engine " + (kag ? "running, audio " + (kag.tmp && kag.tmp.ready_audio) : "missing") +
        ", layers " + document.querySelectorAll(".layer").length);
    }, 1500);
  }, true);

  window.addEventListener("message", function (event) {
    if (event.source !== window.parent) return;
    var message = event.data || {};
    if (message.kofu === "lookup") lookupOn = !!message.on;
    else if (message.kofu === "back") back();
    else if (message.kofu === "picture") picture(message.id);
  });

  // The game's own "quit" (made for its Windows release).
  window.close = function () {
    post({ kofu: "ended" });
  };
})();
