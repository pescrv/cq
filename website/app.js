/* cqradio.dev: progressive enhancement only. The page reads cleanly without JS.
 * Zero cookies, zero tracking, zero third-party requests. */
(function () {
  "use strict";

  var root = document.documentElement;
  var explode = document.querySelector(".explode");
  var stage = document.querySelector(".stage");
  var win = document.querySelector(".win");
  var steps = Array.prototype.slice.call(document.querySelectorAll(".steps li"));
  var layers = Array.prototype.slice.call(document.querySelectorAll("[data-layer]"));
  var heroStage = document.querySelector(".hero-stage");
  var heroFrame = document.querySelector(".shot-frame-hero");

  // Reduced motion, short screen, or mobile width: keep exploded stage clean & static.
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  var staticExplode = window.matchMedia("(prefers-reduced-motion: reduce), (max-height: 520px), (max-width: 900px)");
  var finePointer = window.matchMedia("(hover: hover) and (pointer: fine)");

  var OPEN_END = 0.2; // share of scroll inside .explode spent pulling the window apart
  var target = 0, current = 0, active = null, ticking = false, last = 0;

  // Hero subtle 3D tilt state
  var heroTargetRx = 2.6, heroTargetRy = 0, heroRx = 2.6, heroRy = 0, heroHover = false;

  function clamp(v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
  function ease(t) { return t * t * (3 - 2 * t); }

  function setMode() {
    var useScrollScene = !staticExplode.matches;
    root.classList.toggle("js", useScrollScene);
    if (!useScrollScene && stage && win) {
      stage.style.removeProperty("--e");
      setActive(-1);
    }
    if (reduceMotion.matches && heroFrame) {
      heroFrame.style.removeProperty("--rx");
      heroFrame.style.removeProperty("--ry");
    }
    request();
  }

  function setActive(i) {
    if (i === active) return;
    active = i;
    var name = i >= 0 ? steps[i].getAttribute("data-step") : null;
    steps.forEach(function (li, n) { li.classList.toggle("on", n === i); });
    layers.forEach(function (el) { el.classList.toggle("on", el.getAttribute("data-layer") === name); });
    if (win) win.classList.toggle("focus", i >= 0);
  }

  function measure() {
    var max = root.scrollHeight - window.innerHeight;
    root.style.setProperty("--read", max > 0 ? clamp(window.scrollY / max).toFixed(4) : "0");

    if (explode && !staticExplode.matches) {
      var box = explode.getBoundingClientRect();
      target = clamp(-box.top / Math.max(1, box.height - window.innerHeight));
    }

    if (heroFrame && !reduceMotion.matches && !heroHover) {
      // Gently flatten the hero instrument frame as the user scrolls past the fold.
      var progress = clamp(window.scrollY / Math.max(260, window.innerHeight * 0.65));
      heroTargetRx = 2.6 * (1 - progress);
      heroTargetRy = 0;
    }
  }

  function frame(now) {
    // Frame-rate independent damping across 30, 60, and 120 Hz displays.
    var dt = last ? Math.min(100, now - last) : 16.7;
    var k = 1 - Math.pow(0.84, dt / 16.7);
    last = now;
    measure();

    var needMore = false;

    if (explode && stage && win && !staticExplode.matches) {
      current += (target - current) * k;
      if (Math.abs(target - current) < 0.0004) current = target;
      else needMore = true;

      stage.style.setProperty("--e", ease(clamp((current - 0.03) / OPEN_END)).toFixed(4));
      var at = (current - OPEN_END) / (1 - OPEN_END);
      setActive(at < 0 ? -1 : Math.min(steps.length - 1, Math.floor(at * steps.length)));
    }

    if (heroFrame && !reduceMotion.matches) {
      heroRx += (heroTargetRx - heroRx) * k;
      heroRy += (heroTargetRy - heroRy) * k;
      if (Math.abs(heroTargetRx - heroRx) < 0.01) heroRx = heroTargetRx;
      else needMore = true;
      if (Math.abs(heroTargetRy - heroRy) < 0.01) heroRy = heroTargetRy;
      else needMore = true;
      heroFrame.style.setProperty("--rx", heroRx.toFixed(3) + "deg");
      heroFrame.style.setProperty("--ry", heroRy.toFixed(3) + "deg");
    }

    if (needMore) requestAnimationFrame(frame);
    else ticking = false;
  }

  function request() {
    if (ticking) return;
    ticking = true;
    last = 0;
    requestAnimationFrame(frame);
  }

  // Click or keyboard-activate any step to jump smoothly to that layer inside the scene.
  function scrollToStep(index) {
    if (!explode || staticExplode.matches) return;
    var scrollable = Math.max(1, explode.offsetHeight - window.innerHeight);
    var share = OPEN_END + ((index + 0.45) / steps.length) * (1 - OPEN_END);
    var top = explode.getBoundingClientRect().top + window.scrollY + scrollable * share;
    window.scrollTo({ top: top, behavior: "smooth" });
  }

  steps.forEach(function (li, idx) {
    li.addEventListener("click", function () { scrollToStep(idx); });
    li.addEventListener("keydown", function (e) {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        scrollToStep(idx);
      }
    });
  });

  if (heroStage && heroFrame && finePointer.matches) {
    heroStage.addEventListener("pointermove", function (e) {
      if (reduceMotion.matches) return;
      var rect = heroStage.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      var nx = (e.clientX - rect.left) / rect.width - 0.5;
      var ny = (e.clientY - rect.top) / rect.height - 0.5;
      heroHover = true;
      heroTargetRx = (-ny * 4.5);
      heroTargetRy = (nx * 4.5);
      request();
    });
    heroStage.addEventListener("pointerleave", function () {
      heroHover = false;
      request();
    });
  }

  window.addEventListener("scroll", request, { passive: true });
  window.addEventListener("resize", request);
  if (staticExplode.addEventListener) {
    staticExplode.addEventListener("change", setMode);
    reduceMotion.addEventListener("change", setMode);
  }

  // Progressive copy-to-clipboard for Quick Start terminal cards.
  var copyButtons = Array.prototype.slice.call(document.querySelectorAll(".qs-copy"));
  copyButtons.forEach(function (btn) {
    btn.addEventListener("click", function () {
      var text = btn.getAttribute("data-copy") || "";
      if (!text) return;
      var finish = function () {
        btn.textContent = "Copied";
        btn.classList.add("is-copied");
        window.setTimeout(function () {
          btn.textContent = "Copy";
          btn.classList.remove("is-copied");
        }, 1600);
      };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(finish, function () {});
      } else {
        try {
          var ta = document.createElement("textarea");
          ta.value = text;
          ta.setAttribute("readonly", "");
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.appendChild(ta);
          ta.select();
          document.execCommand("copy");
          document.body.removeChild(ta);
          finish();
        } catch (err) {
          // Ignore clipboard failure in restricted contexts.
        }
      }
    });
  });

  setMode();
})();
