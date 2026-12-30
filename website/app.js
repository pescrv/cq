/* cqradio.app: progressive enhancement only. The page reads cleanly without JS.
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
  var storyVisual = document.querySelector(".story-visual");
  var storyArt = document.querySelector(".story-art");

  // Reduced motion or ultra-short viewport: keep exploded stage clean & static.
  // Desktop and mobile both get the interactive scroll-driven 3D exploded scene.
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  var staticExplode = window.matchMedia("(prefers-reduced-motion: reduce), (max-height: 440px)");
  var finePointer = window.matchMedia("(hover: hover) and (pointer: fine)");

  var OPEN_END = 0.2; // share of scroll inside .explode spent pulling the window apart
  var target = 0, current = 0, active = null, ticking = false, last = 0;

  // Hero subtle 3D tilt state
  var heroTargetRx = 2.6, heroTargetRy = 0, heroRx = 2.6, heroRy = 0, heroHover = false;

  // Story 3D interactive stage state (pointer tilt + scroll depth)
  var storyTargetRx = 0, storyTargetRy = 0, storyRx = 0, storyRy = 0;
  var storyTargetSy = 0, storyTargetSs = 1, storySy = 0, storySs = 1;
  var storyHover = false;

  function clamp(v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
  function clampSigned(v) { return v < -1 ? -1 : v > 1 ? 1 : v; }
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
    if (reduceMotion.matches && storyArt) {
      storyArt.style.removeProperty("--rx");
      storyArt.style.removeProperty("--ry");
      storyArt.style.removeProperty("--sy");
      storyArt.style.removeProperty("--ss");
      storyArt.style.removeProperty("--mx");
      storyArt.style.removeProperty("--my");
      if (storyVisual) storyVisual.classList.remove("is-hover");
    }
    request();
  }

  // Per-step 3D camera zoom & pan targets so every UI layer fills the screen clearly
  var STEP_CAMERAS = {
    spectrum:  { x: "3%",   y: "4%",   s: 1.24, rx: "18deg", rz: "-8deg" },
    bandplan:  { x: "2%",   y: "18%",  s: 1.38, rx: "16deg", rz: "-6deg" },
    inspector: { x: "-26%", y: "4%",   s: 1.44, rx: "14deg", rz: "-5deg" },
    statusbar: { x: "0%",   y: "-20%", s: 1.36, rx: "14deg", rz: "-4deg" },
    decoders:  { x: "0%",   y: "2%",   s: 1.30, rx: "14deg", rz: "-5deg" }
  };

  function applyCamera(name) {
    if (!stage) return;
    var cam = name && STEP_CAMERAS[name];
    if (!cam) {
      stage.style.removeProperty("--cam-x");
      stage.style.removeProperty("--cam-y");
      stage.style.removeProperty("--cam-s");
      stage.style.removeProperty("--cam-rx");
      stage.style.removeProperty("--cam-rz");
      return;
    }
    stage.style.setProperty("--cam-x", cam.x);
    stage.style.setProperty("--cam-y", cam.y);
    stage.style.setProperty("--cam-s", String(cam.s));
    stage.style.setProperty("--cam-rx", cam.rx);
    stage.style.setProperty("--cam-rz", cam.rz);
  }

  function setActive(i) {
    if (i === active) return;
    active = i;
    var name = i >= 0 ? steps[i].getAttribute("data-step") : null;
    steps.forEach(function (li, n) { li.classList.toggle("on", n === i); });
    layers.forEach(function (el) { el.classList.toggle("on", el.getAttribute("data-layer") === name); });
    if (win) win.classList.toggle("focus", i >= 0);
    applyCamera(name);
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

    if (storyVisual && storyArt && !reduceMotion.matches) {
      var srect = storyVisual.getBoundingClientRect();
      var vh = Math.max(1, window.innerHeight);
      var sprog = clampSigned(((srect.top + srect.height * 0.5) - vh * 0.5) / (vh * 0.85));
      storyTargetSy = sprog * 16;
      storyTargetSs = 1.018 - Math.abs(sprog) * 0.036;
      if (!storyHover) {
        storyTargetRx = sprog * 2.2;
        storyTargetRy = 0;
      }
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

    if (storyArt && !reduceMotion.matches) {
      storyRx += (storyTargetRx - storyRx) * k;
      storyRy += (storyTargetRy - storyRy) * k;
      storySy += (storyTargetSy - storySy) * k;
      storySs += (storyTargetSs - storySs) * k;
      if (Math.abs(storyTargetRx - storyRx) < 0.01) storyRx = storyTargetRx;
      else needMore = true;
      if (Math.abs(storyTargetRy - storyRy) < 0.01) storyRy = storyTargetRy;
      else needMore = true;
      if (Math.abs(storyTargetSy - storySy) < 0.05) storySy = storyTargetSy;
      else needMore = true;
      if (Math.abs(storyTargetSs - storySs) < 0.0004) storySs = storyTargetSs;
      else needMore = true;
      storyArt.style.setProperty("--rx", storyRx.toFixed(3) + "deg");
      storyArt.style.setProperty("--ry", storyRy.toFixed(3) + "deg");
      storyArt.style.setProperty("--sy", storySy.toFixed(2) + "px");
      storyArt.style.setProperty("--ss", storySs.toFixed(4));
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

  if (storyVisual && storyArt && finePointer.matches) {
    storyVisual.addEventListener("pointermove", function (e) {
      if (reduceMotion.matches) return;
      var rect = storyVisual.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      var nx = (e.clientX - rect.left) / rect.width - 0.5;
      var ny = (e.clientY - rect.top) / rect.height - 0.5;
      storyHover = true;
      storyTargetRx = -ny * 8.5;
      storyTargetRy = nx * 10.5;
      storyArt.style.setProperty("--mx", ((nx + 0.5) * 100).toFixed(1) + "%");
      storyArt.style.setProperty("--my", ((ny + 0.5) * 100).toFixed(1) + "%");
      storyVisual.classList.add("is-hover");
      request();
    });
    storyVisual.addEventListener("pointerleave", function () {
      storyHover = false;
      storyVisual.classList.remove("is-hover");
      request();
    });
  }

  window.addEventListener("scroll", request, { passive: true });
  window.addEventListener("resize", request);
  if (staticExplode.addEventListener) {
    staticExplode.addEventListener("change", setMode);
    reduceMotion.addEventListener("change", setMode);
  }

  // Progressive copy-to-clipboard for Quick Start terminal cards (supports localized data-copied).
  var copyButtons = Array.prototype.slice.call(document.querySelectorAll(".qs-copy"));
  copyButtons.forEach(function (btn) {
    var defaultLabel = btn.getAttribute("data-copy-label") || btn.textContent || "Copy";
    var copiedLabel = btn.getAttribute("data-copied") || "Copied";
    btn.addEventListener("click", function () {
      var text = btn.getAttribute("data-copy") || "";
      if (!text) return;
      var finish = function () {
        btn.textContent = copiedLabel;
        btn.classList.add("is-copied");
        window.setTimeout(function () {
          btn.textContent = defaultLabel;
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

  // --- Interactive scroll-driven 3D motion for #modes, #sentinel, #quickstart, #themes, and #download 3D block ---
  var blockWrap = document.querySelector(".download-art");
  var blockImg = blockWrap ? blockWrap.querySelector("img") : null;
  var themesImg = document.querySelector(".themes img");
  var tiltCards = Array.prototype.slice.call(document.querySelectorAll(".mode-card, .sentinel-card, .qs-card"));

  var blockState = { rx: 4, ry: -6, y: 0, s: 1, trx: 4, try: -6, ty: 0, ts: 1, hover: false };
  var cardStates = tiltCards.map(function (el, idx) {
    return { el: el, col: idx % 3, rx: 0, ry: 0, y: 0, trx: 0, try: 0, ty: 0, hover: false };
  });

  var extraTicking = false;
  function extraMeasureAndDraw() {
    if (reduceMotion.matches || window.innerWidth <= 900) {
      if (blockImg) {
        blockImg.style.removeProperty("--brx");
        blockImg.style.removeProperty("--bry");
        blockImg.style.removeProperty("--by");
        blockImg.style.removeProperty("--bs");
      }
      if (themesImg) {
        themesImg.style.removeProperty("--trx");
        themesImg.style.removeProperty("--ty");
        themesImg.style.removeProperty("--ts");
      }
      cardStates.forEach(function (c) {
        c.el.style.removeProperty("--crx");
        c.el.style.removeProperty("--cry");
        c.el.style.removeProperty("--cy");
      });
      extraTicking = false;
      return;
    }

    var vh = Math.max(1, window.innerHeight);
    var needMore = false;
    var k = 0.14;

    if (blockWrap && blockImg) {
      var br = blockWrap.getBoundingClientRect();
      var bprog = clampSigned(((br.top + br.height * 0.5) - vh * 0.5) / (vh * 0.9));
      blockState.ty = bprog * 26;
      blockState.ts = 1.04 - Math.abs(bprog) * 0.06;
      if (!blockState.hover) {
        blockState.trx = bprog * 9;
        blockState.try = bprog * -14;
      }
      blockState.rx += (blockState.trx - blockState.rx) * k;
      blockState.ry += (blockState.try - blockState.ry) * k;
      blockState.y += (blockState.ty - blockState.y) * k;
      blockState.s += (blockState.ts - blockState.s) * k;
      blockImg.style.setProperty("--brx", blockState.rx.toFixed(2) + "deg");
      blockImg.style.setProperty("--bry", blockState.ry.toFixed(2) + "deg");
      blockImg.style.setProperty("--by", blockState.y.toFixed(2) + "px");
      blockImg.style.setProperty("--bs", blockState.s.toFixed(4));
      if (Math.abs(blockState.trx - blockState.rx) > 0.05 || Math.abs(blockState.try - blockState.ry) > 0.05 || Math.abs(blockState.ty - blockState.y) > 0.1) {
        needMore = true;
      }
    }

    if (themesImg) {
      var tr = themesImg.getBoundingClientRect();
      var tprog = clampSigned(((tr.top + tr.height * 0.5) - vh * 0.5) / (vh * 0.9));
      themesImg.style.setProperty("--trx", (tprog * 4.5).toFixed(2) + "deg");
      themesImg.style.setProperty("--ty", (tprog * 18).toFixed(2) + "px");
      themesImg.style.setProperty("--ts", (1.03 - Math.abs(tprog) * 0.05).toFixed(4));
    }

    cardStates.forEach(function (c) {
      var cr = c.el.getBoundingClientRect();
      var cprog = clampSigned(((cr.top + cr.height * 0.5) - vh * 0.5) / (vh * 0.9));
      c.ty = cprog * (10 + c.col * 6);
      if (!c.hover) {
        c.trx = cprog * 5.2;
        c.try = (c.col - 1) * (-cprog * 3.8);
      }
      c.rx += (c.trx - c.rx) * k;
      c.ry += (c.try - c.ry) * k;
      c.y += (c.ty - c.y) * k;
      c.el.style.setProperty("--crx", c.rx.toFixed(2) + "deg");
      c.el.style.setProperty("--cry", c.ry.toFixed(2) + "deg");
      c.el.style.setProperty("--cy", c.y.toFixed(2) + "px");
      if (Math.abs(c.trx - c.rx) > 0.05 || Math.abs(c.try - c.ry) > 0.05 || Math.abs(c.ty - c.y) > 0.1) {
        needMore = true;
      }
    });

    if (needMore) requestAnimationFrame(extraMeasureAndDraw);
    else extraTicking = false;
  }

  function requestExtra() {
    if (extraTicking) return;
    extraTicking = true;
    requestAnimationFrame(extraMeasureAndDraw);
  }

  if (blockWrap && finePointer.matches) {
    blockWrap.addEventListener("pointermove", function (e) {
      if (reduceMotion.matches) return;
      var r = blockWrap.getBoundingClientRect();
      var nx = (e.clientX - r.left) / Math.max(1, r.width) - 0.5;
      var ny = (e.clientY - r.top) / Math.max(1, r.height) - 0.5;
      blockState.hover = true;
      blockState.trx = -ny * 18;
      blockState.try = nx * 22;
      requestExtra();
    });
    blockWrap.addEventListener("pointerleave", function () {
      blockState.hover = false;
      requestExtra();
    });
  }

  if (finePointer.matches) {
    cardStates.forEach(function (c) {
      c.el.addEventListener("pointermove", function (e) {
        if (reduceMotion.matches || window.innerWidth <= 900) return;
        var r = c.el.getBoundingClientRect();
        var nx = (e.clientX - r.left) / Math.max(1, r.width) - 0.5;
        var ny = (e.clientY - r.top) / Math.max(1, r.height) - 0.5;
        c.hover = true;
        c.trx = -ny * 10;
        c.try = nx * 12;
        c.el.classList.add("is-hover");
        requestExtra();
      });
      c.el.addEventListener("pointerleave", function () {
        c.hover = false;
        c.el.classList.remove("is-hover");
        requestExtra();
      });
    });
  }

  window.addEventListener("scroll", requestExtra, { passive: true });
  window.addEventListener("resize", requestExtra);

  // --- Scroll-driven morphing #modes switcher (Full -> Simple -> Field) ---
  var modesMorph = document.querySelector(".modes-morph");
  var morphFrame = document.querySelector(".morph-frame");
  var modePillsWrap = document.querySelector(".mode-pills");
  var modePills = Array.prototype.slice.call(document.querySelectorAll(".mode-pill"));
  var modeImgs = Array.prototype.slice.call(document.querySelectorAll(".morph-img"));
  var modeCaps = Array.prototype.slice.call(document.querySelectorAll(".morph-cap"));
  var activeModeIdx = 0;

  function setModeIdx(idx) {
    if (idx === activeModeIdx && morphFrame && morphFrame.getAttribute("data-active-mode") === String(idx)) return;
    activeModeIdx = idx;
    if (morphFrame) morphFrame.setAttribute("data-active-mode", String(idx));
    if (modePillsWrap) modePillsWrap.style.setProperty("--mode-idx", String(idx));
    modePills.forEach(function (b, n) {
      var on = n === idx;
      b.classList.toggle("on", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    modeImgs.forEach(function (im, n) { im.classList.toggle("on", n === idx); });
    modeCaps.forEach(function (cp, n) { cp.classList.toggle("on", n === idx); });
  }

  function updateModesMorph() {
    if (!modesMorph || staticExplode.matches) return;
    var mr = modesMorph.getBoundingClientRect();
    var scrollable = Math.max(1, mr.height - window.innerHeight);
    var p = clamp(-mr.top / scrollable);
    var idx = p < 0.34 ? 0 : (p < 0.68 ? 1 : 2);
    setModeIdx(idx);
  }

  modePills.forEach(function (btn, idx) {
    btn.addEventListener("click", function () {
      setModeIdx(idx);
      if (!modesMorph || staticExplode.matches) return;
      var scrollable = Math.max(1, modesMorph.offsetHeight - window.innerHeight);
      var share = idx === 0 ? 0.12 : (idx === 1 ? 0.50 : 0.88);
      var top = modesMorph.getBoundingClientRect().top + window.scrollY + scrollable * share;
      window.scrollTo({ top: top, behavior: "smooth" });
    });
  });

  window.addEventListener("scroll", updateModesMorph, { passive: true });
  window.addEventListener("resize", updateModesMorph);
  updateModesMorph();

  setMode();
  requestExtra();
})();
