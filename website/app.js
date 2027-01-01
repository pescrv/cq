/* cqradio.app: progressive enhancement only. The page reads cleanly without JS.
 * Zero cookies, zero tracking, zero third-party requests. */
(function () {
  "use strict";

  var root = document.documentElement;
  var explode = document.querySelector(".explode");
  var stage = document.querySelector(".stage");
  var stageCam = document.querySelector(".stage-cam");
  var win = document.querySelector(".win");
  var steps = Array.prototype.slice.call(document.querySelectorAll(".steps li"));
  var layers = Array.prototype.slice.call(document.querySelectorAll("[data-layer]"));
  var heroStage = document.querySelector(".hero-stage");
  var heroFrame = document.querySelector(".shot-frame-hero");
  var storyVisual = document.querySelector(".story-visual");
  var storyArt = document.querySelector(".story-art");

  // #modes scroll-morphing showcase + 3D titanium smartphone
  var modesMorph = document.querySelector(".modes-morph");
  var morphStage = document.querySelector(".morph-stage");
  var morphFrame = document.querySelector(".morph-frame");
  var modePillsWrap = document.querySelector(".mode-pills");
  var modePills = Array.prototype.slice.call(document.querySelectorAll(".mode-pill"));
  var modeCaps = Array.prototype.slice.call(document.querySelectorAll(".morph-cap"));
  var imgSimple = document.querySelector(".morph-img-simple");
  var imgField = document.querySelector(".morph-img-field");
  var morphNeedle = document.querySelector(".morph-needle");

  // Reduced motion or ultra-short viewport: keep exploded/morph stages clean & static.
  // Desktop and mobile both get the interactive scroll-driven 3D scenes.
  var reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  var staticExplode = window.matchMedia("(prefers-reduced-motion: reduce), (max-height: 440px)");
  var finePointer = window.matchMedia("(hover: hover) and (pointer: fine)");

  function clamp(v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
  function clampSigned(v) { return v < -1 ? -1 : v > 1 ? 1 : v; }
  // Flat across the reading zone, easing in only towards the viewport edges.
  function edgeTilt(v, zone) {
    var a = Math.abs(v);
    return a <= zone ? 0 : (v < 0 ? -1 : 1) * ease(clamp((a - zone) / (1 - zone)));
  }
  function clampRange(v, lo, hi) { return v < lo ? lo : v > hi ? hi : v; }
  function lerp(a, b, t) { return a + (b - a) * t; }
  function ease(t) { return t * t * (3 - 2 * t); }
  function smoothstep(edge0, edge1, x) {
    return ease(clamp((x - edge0) / Math.max(0.0001, edge1 - edge0)));
  }

  // --- #studio 3D exploded scene & damped camera rig ---
  var OPEN_END = 0.2;
  var target = 0, current = 0, active = null, ticking = false, last = 0;

  var CAM_OVERVIEW = { x: 0, y: 0, s: 1.0, rx: 48, rz: -30 };
  var STEP_CAMERAS = {
    spectrum:  { x: 2.5,  y: 1.0,  s: 1.18, rx: 22, rz: -10 },
    bandplan:  { x: 5.0,  y: 14.0, s: 1.34, rx: 17, rz: -6 },
    inspector: { x: -2.0, y: 1.0,  s: 1.20, rx: 17, rz: -6 },
    decoders:  { x: 1.0,  y: 1.5,  s: 1.18, rx: 17, rz: -6 }
  };

  var cam = { x: 0, y: 0, s: 1.0, rx: 48, rz: -30 };
  var camT = { x: 0, y: 0, s: 1.0, rx: 48, rz: -30 };

  function updateCameraTargets(name) {
    var base = (name && STEP_CAMERAS[name]) ? STEP_CAMERAS[name] : CAM_OVERVIEW;
    var mobile = window.innerWidth <= 900;
    camT.x = mobile ? base.x * 0.25 : base.x;
    camT.y = mobile ? 0 : base.y;
    camT.s = mobile ? 1 + (base.s - 1) * 0.38 : base.s;
    camT.rx = base.rx;
    camT.rz = base.rz;
  }

  var camV = { x: 0, y: 0, s: 0, rx: 0, rz: 0 };
  var CAM_EPS = { x: 0.01, y: 0.01, s: 0.0005, rx: 0.02, rz: 0.02 };
  var CAM_OMEGA = 7.5;

  function stepCamera(dt) {
    var moving = false;
    var decay = Math.exp(-CAM_OMEGA * dt);
    Object.keys(cam).forEach(function (a) {
      var d = cam[a] - camT[a];
      var c = camV[a] + CAM_OMEGA * d;
      cam[a] = camT[a] + (d + c * dt) * decay;
      camV[a] = (camV[a] - CAM_OMEGA * c * dt) * decay;
      if (Math.abs(cam[a] - camT[a]) < CAM_EPS[a] && Math.abs(camV[a]) < CAM_EPS[a] * 4) {
        cam[a] = camT[a];
        camV[a] = 0;
      } else {
        moving = true;
      }
    });
    return moving;
  }

  function writeCamera() {
    if (stageCam) {
      stageCam.style.setProperty("--cam-x", cam.x.toFixed(3) + "%");
      stageCam.style.setProperty("--cam-y", cam.y.toFixed(3) + "%");
    }
    if (stage) {
      stage.style.setProperty("--cam-s", cam.s.toFixed(4));
      stage.style.setProperty("--cam-rx", cam.rx.toFixed(2) + "deg");
      stage.style.setProperty("--cam-rz", cam.rz.toFixed(2) + "deg");
    }
  }

  function setActive(i) {
    if (i === active) return;
    active = i;
    var name = i >= 0 && steps[i] ? steps[i].getAttribute("data-step") : null;
    steps.forEach(function (li, n) { li.classList.toggle("on", n === i); });
    layers.forEach(function (el) { el.classList.toggle("on", el.getAttribute("data-layer") === name); });
    if (win) win.classList.toggle("focus", i >= 0);
    updateCameraTargets(name);
  }

  // --- #modes continuous morph & 3D titanium smartphone state ---
  var modeTarget = 0, modeCur = 0, activeModeIdx = -1;
  var mStageW = 900, mStageH = 560;
  var mRx = 0, mRy = 0, mTRx = 0, mTRy = 0;
  var mHover = false, mHoverNx = 0, mHoverNy = 0, mHoverMix = 0;

  function measureModesStage() {
    if (!morphStage) return;
    var r = morphStage.getBoundingClientRect();
    if (r.width > 0) mStageW = r.width;
    if (r.height > 0) mStageH = Math.max(240, r.height - 24);
  }

  function setModeUi(idx) {
    if (idx === activeModeIdx) return;
    activeModeIdx = idx;
    if (morphFrame) morphFrame.setAttribute("data-active-mode", String(idx));
    if (modePillsWrap) modePillsWrap.style.setProperty("--mode-idx", String(idx));
    modePills.forEach(function (b, n) {
      var on = n === idx;
      b.classList.toggle("on", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    });
    modeCaps.forEach(function (cp, n) { cp.classList.toggle("on", n === idx); });
  }

  function drawModes(p, isStatic) {
    if (!morphFrame) return;
    var t01 = smoothstep(0.22, 0.40, p);
    var t12 = smoothstep(0.56, 0.84, p);
    var simpleMix = t01 * (1 - t12);
    var isMobile = window.innerWidth <= 900;

    var availW = Math.max(260, mStageW);
    var availH = Math.max(240, mStageH);

    // Desktop Full (16:10) -> Desktop Simple (slightly refined 16:10) -> 3D Titanium Field Phone
    var w0 = isMobile
      ? Math.min(availW, 350)
      : Math.min(availW * 0.94, 880, availH * 1.6);
    var h0 = w0 / 1.6;
    var w1 = w0 * (isMobile ? 0.95 : 0.935);
    var h1 = w1 / 1.6;

    // Field phone: a 390 x 844 screen with a border 4.2 % of its width on every side.
    var h2 = availH;
    var screenW = h2 / (844 / 390 + 0.084);
    if (screenW * 1.084 > availW * 0.8) {
      screenW = availW * 0.8 / 1.084;
      h2 = screenW * (844 / 390 + 0.084);
    }
    var inset2 = screenW * 0.042;
    var w2 = screenW + inset2 * 2;
    var r2 = screenW * 0.135 + inset2;

    var w = lerp(lerp(w0, w1, t01), w2, t12);
    var h = lerp(lerp(h0, h1, t01), h2, t12);
    var r = lerp(lerp(16, 18, t01), r2, t12);
    var inset = lerp(1, inset2, t12);

    morphFrame.style.setProperty("--m-w", w.toFixed(2) + "px");
    morphFrame.style.setProperty("--m-h", h.toFixed(2) + "px");
    morphFrame.style.setProperty("--m-r", r.toFixed(2) + "px");
    morphFrame.style.setProperty("--m-inset", inset.toFixed(2) + "px");
    morphFrame.style.setProperty("--pu", (screenW / 390).toFixed(4) + "px");
    morphFrame.style.setProperty("--phone", t12.toFixed(4));
    morphFrame.style.setProperty("--simple", simpleMix.toFixed(4));

    var modePos = t01 + t12;
    if (modePillsWrap) {
      modePillsWrap.style.setProperty("--mode-pos", modePos.toFixed(4));
    }

    // The amber needle sweeps across the glass and wipes in the next layout, so two
    // screenshots are never blended into an unreadable double exposure.
    var wipeSimple = t01;
    var wipeField = smoothstep(0.3, 0.95, t12);
    var sweep = wipeField > 0 ? wipeField : wipeSimple;
    if (imgSimple) imgSimple.style.clipPath = "inset(0 " + ((1 - wipeSimple) * 100).toFixed(3) + "% 0 0)";
    if (imgField) imgField.style.clipPath = "inset(0 " + ((1 - wipeField) * 100).toFixed(3) + "% 0 0)";
    if (morphNeedle) {
      morphNeedle.style.transform = "translate3d(" + (sweep * (w - inset * 2)).toFixed(2) + "px,0,0)";
      morphNeedle.style.opacity = isStatic ? "0" : clamp(Math.sin(Math.PI * sweep) * 2.4).toFixed(3);
    }

    // Subtle 3D titanium smartphone tilt, side-edge extrusion, and specular sheen
    var rx = isStatic ? 0 : mRx;
    var ry = isStatic ? 0 : mRy;
    morphFrame.style.setProperty("--m-rx", rx.toFixed(3) + "deg");
    morphFrame.style.setProperty("--m-ry", ry.toFixed(3) + "deg");
    morphFrame.style.setProperty("--m-edge-x", clampRange(-ry * 0.3, -4, 4).toFixed(2) + "px");
    morphFrame.style.setProperty("--m-edge-y", clampRange(rx * 0.25, -2, 2).toFixed(2) + "px");
    morphFrame.style.setProperty("--m-sheen-x", clampRange(42 + ry * 2.2, 5, 95).toFixed(2) + "%");
    morphFrame.style.setProperty("--m-hover", isStatic ? "0" : mHoverMix.toFixed(4));

    setModeUi(t12 > 0.5 ? 2 : (t01 > 0.5 ? 1 : 0));
  }

  // Hero subtle 3D tilt state
  var heroTargetRx = 2.6, heroTargetRy = 0, heroRx = 2.6, heroRy = 0, heroHover = false;

  // Story 3D interactive stage state (pointer tilt + scroll depth)
  var storyTargetRx = 0, storyTargetRy = 0, storyRx = 0, storyRy = 0;
  var storyTargetSy = 0, storyTargetSs = 1, storySy = 0, storySs = 1;
  var storyHover = false;

  function setMode() {
    var useScrollScene = !staticExplode.matches;
    root.classList.toggle("js", useScrollScene);
    measureModesStage();

    if (!useScrollScene && stage && win) {
      stage.style.removeProperty("--e");
      stage.style.removeProperty("--cam-s");
      stage.style.removeProperty("--cam-rx");
      stage.style.removeProperty("--cam-rz");
      if (stageCam) {
        stageCam.style.removeProperty("--cam-x");
        stageCam.style.removeProperty("--cam-y");
      }
      setActive(-1);
    }
    if (!useScrollScene && morphFrame) {
      drawModes(activeModeIdx === 2 ? 1 : (activeModeIdx === 1 ? 0.5 : 0), true);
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

  function measure() {
    var max = root.scrollHeight - window.innerHeight;
    root.style.setProperty("--read", max > 0 ? clamp(window.scrollY / max).toFixed(4) : "0");

    if (explode && !staticExplode.matches) {
      var box = explode.getBoundingClientRect();
      target = clamp(-box.top / Math.max(1, box.height - window.innerHeight));
    }

    if (modesMorph && !staticExplode.matches) {
      var mr = modesMorph.getBoundingClientRect();
      var mScrollable = Math.max(1, mr.height - window.innerHeight);
      modeTarget = clamp(-mr.top / mScrollable);
    }

    if (heroFrame && !reduceMotion.matches && !heroHover) {
      var progress = clamp(window.scrollY / Math.max(260, window.innerHeight * 0.65));
      heroTargetRx = 2.6 * (1 - progress);
      heroTargetRy = 0;
    }

    if (storyVisual && storyArt && !reduceMotion.matches) {
      var srect = storyVisual.getBoundingClientRect();
      var vh = Math.max(1, window.innerHeight);
      var sprog = clampSigned(((srect.top + srect.height * 0.5) - vh * 0.5) / (vh * 0.85));
      storyTargetSy = sprog * 14;
      storyTargetSs = 1 - Math.abs(sprog) * 0.03;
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
    var kCam = 1 - Math.pow(0.86, dt / 16.7);
    last = now;
    measure();

    var needMore = false;

    if (explode && stage && win && !staticExplode.matches) {
      current += (target - current) * k;
      if (Math.abs(target - current) < 0.0004) current = target;
      else needMore = true;

      stage.style.setProperty("--e", ease(clamp((current - 0.02) / OPEN_END)).toFixed(4));
      var at = (current - OPEN_END) / (1 - OPEN_END);
      setActive(at < 0 ? -1 : Math.min(steps.length - 1, Math.floor(at * steps.length)));

      // Critically damped spring: velocity is continuous, so every step change eases
      // in as well as out and a fast scroll simply redirects the move mid-flight.
      if (stepCamera(dt / 1000)) needMore = true;
      writeCamera();
    }

    if (modesMorph && morphFrame && !staticExplode.matches) {
      modeCur += (modeTarget - modeCur) * k;
      if (Math.abs(modeTarget - modeCur) < 0.0004) modeCur = modeTarget;
      else needMore = true;

      var t12Now = smoothstep(0.56, 0.84, modeCur);
      var isMobile = window.innerWidth <= 900;
      var hoverGoal = mHover && !isMobile ? 1 : 0;

      if (mHover && !isMobile) {
        mTRx = -mHoverNy * (7 + 3 * t12Now);
        mTRy = mHoverNx * (9 + 7 * t12Now);
      } else {
        // The phone turns while it forms and comes to rest square to the reader, where
        // its screenshot is drawn pixel for pixel instead of resampled at an angle.
        var turn = Math.sin(Math.PI * t12Now);
        mTRx = 4 * turn;
        mTRy = -16 * turn;
      }

      mRx += (mTRx - mRx) * kCam;
      mRy += (mTRy - mRy) * kCam;
      mHoverMix += (hoverGoal - mHoverMix) * kCam;

      if (Math.abs(mTRx - mRx) < 0.015) mRx = mTRx; else needMore = true;
      if (Math.abs(mTRy - mRy) < 0.015) mRy = mTRy; else needMore = true;
      if (Math.abs(hoverGoal - mHoverMix) < 0.005) mHoverMix = hoverGoal; else needMore = true;

      drawModes(modeCur, false);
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

  // Click or keyboard-activate any #studio step to jump smoothly to that layer inside the scene.
  function scrollToStep(index) {
    if (!explode || staticExplode.matches) return;
    var scrollable = Math.max(1, explode.offsetHeight - window.innerHeight);
    var share = OPEN_END + ((index + 0.5) / steps.length) * (1 - OPEN_END);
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

  // Click any #modes pill to jump smoothly (or switch directly under reduced motion)
  modePills.forEach(function (btn, idx) {
    btn.addEventListener("click", function () {
      if (!modesMorph || staticExplode.matches) {
        drawModes(idx === 0 ? 0 : (idx === 1 ? 0.5 : 1), true);
        return;
      }
      var scrollable = Math.max(1, modesMorph.offsetHeight - window.innerHeight);
      var share = idx === 0 ? 0.08 : (idx === 1 ? 0.48 : 0.92);
      var top = modesMorph.getBoundingClientRect().top + window.scrollY + scrollable * share;
      window.scrollTo({ top: top, behavior: "smooth" });
    });
  });

  if (morphStage && finePointer.matches) {
    morphStage.addEventListener("pointermove", function (e) {
      if (reduceMotion.matches || window.innerWidth <= 900) return;
      var rect = morphStage.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      mHover = true;
      mHoverNx = clampSigned(((e.clientX - rect.left) / rect.width - 0.5) * 2) * 0.5;
      mHoverNy = clampSigned(((e.clientY - rect.top) / rect.height - 0.5) * 2) * 0.5;
      request();
    });
    morphStage.addEventListener("pointerleave", function () {
      mHover = false;
      request();
    });
  }

  if (heroStage && heroFrame && finePointer.matches) {
    heroStage.addEventListener("pointermove", function (e) {
      if (reduceMotion.matches) return;
      var rect = heroStage.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return;
      var nx = (e.clientX - rect.left) / rect.width - 0.5;
      var ny = (e.clientY - rect.top) / rect.height - 0.5;
      heroHover = true;
      heroTargetRx = -ny * 4.5;
      heroTargetRy = nx * 4.5;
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
      storyTargetRx = -ny * 6;
      storyTargetRy = nx * 8;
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
  window.addEventListener("resize", function () {
    measureModesStage();
    updateCameraTargets(active >= 0 && steps[active] ? steps[active].getAttribute("data-step") : null);
    request();
  });
  if (staticExplode.addEventListener) {
    staticExplode.addEventListener("change", setMode);
    reduceMotion.addEventListener("change", setMode);
  }

  // Progressive copy-to-clipboard for Quick Start terminal cards (supports localized data-copied).
  var copyButtons = Array.prototype.slice.call(document.querySelectorAll(".qs-copy"));
  copyButtons.forEach(function (btn) {
    var idleText = btn.textContent.trim() || "Copy";
    var doneText = btn.getAttribute("data-copied") || "Copied";
    var ariaLabel = btn.getAttribute("aria-label") || idleText;
    var resetTimer = 0;
    // Both labels share one grid cell, so the pill keeps its width while they swap.
    btn.innerHTML = '<span class="qs-copy-idle"></span><span class="qs-copy-done">' +
      '<svg viewBox="0 0 12 12" fill="none" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M1.5 6.5 4.6 9.5 10.5 2.8"/></svg><em></em></span>';
    btn.querySelector(".qs-copy-idle").textContent = idleText;
    btn.querySelector("em").textContent = doneText;
    btn.addEventListener("click", function () {
      var text = btn.getAttribute("data-copy") || "";
      if (!text) return;
      var finish = function () {
        btn.classList.add("is-copied");
        btn.setAttribute("aria-label", doneText);
        window.clearTimeout(resetTimer);
        resetTimer = window.setTimeout(function () {
          btn.classList.remove("is-copied");
          btn.setAttribute("aria-label", ariaLabel);
        }, 1800);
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

  // --- Interactive scroll-driven 3D motion for #quickstart, #themes, and #download 3D block ---
  var blockWrap = document.querySelector(".download-art");
  var blockImg = blockWrap ? blockWrap.querySelector("img") : null;
  var themesImg = document.querySelector(".themes img");
  var tiltCards = Array.prototype.slice.call(document.querySelectorAll(".qs-card"));

  var blockState = { rx: 4, ry: -6, y: 0, s: 1, trx: 4, try: -6, ty: 0, ts: 1, hover: false };
  var cardStates = tiltCards.map(function (el) {
    return { el: el, rx: 0, ry: 0, y: 0, trx: 0, try: 0, ty: 0 };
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
      var edge = edgeTilt(cprog, 0.62);
      c.ty = edge * 18;
      c.trx = edge * 7;
      c.try = 0;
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

  // Pointer-tracked light on hairline panels (painted by CSS from --gx/--gy).
  if (finePointer.matches) {
    Array.prototype.slice.call(document.querySelectorAll(".qs-card")).forEach(function (el) {
      el.addEventListener("pointermove", function (e) {
        var r = el.getBoundingClientRect();
        el.style.setProperty("--gx", (e.clientX - r.left).toFixed(0) + "px");
        el.style.setProperty("--gy", (e.clientY - r.top).toFixed(0) + "px");
      }, { passive: true });
    });
  }

  window.addEventListener("scroll", requestExtra, { passive: true });
  window.addEventListener("resize", requestExtra);

  // #sentinel: the four outputs of the diagram are tabs for the sessions below it.
  var sentinel = document.querySelector(".sentinel");
  var snTabs = sentinel ? Array.prototype.slice.call(sentinel.querySelectorAll(".sn-out")) : [];
  var snWires = sentinel ? Array.prototype.slice.call(sentinel.querySelectorAll(".sn-w")) : [];
  function showSession(i, focus) {
    snTabs.forEach(function (tab, n) {
      var on = n === i;
      tab.classList.toggle("on", on);
      tab.setAttribute("aria-selected", on ? "true" : "false");
      tab.tabIndex = on ? 0 : -1;
      document.getElementById(tab.getAttribute("aria-controls")).classList.toggle("on", on);
      if (snWires[n]) snWires[n].classList.toggle("on", on);
    });
    if (focus) snTabs[i].focus();
  }
  if (snTabs.length) {
    sentinel.classList.add("has-tabs");
    showSession(0);
    snTabs.forEach(function (tab, n) {
      tab.addEventListener("click", function () { showSession(n); });
      tab.addEventListener("keydown", function (e) {
        var last = snTabs.length - 1;
        var to = { ArrowDown: n + 1, ArrowRight: n + 1, ArrowUp: n - 1, ArrowLeft: n - 1, Home: 0, End: last }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        showSession(to > last ? 0 : to < 0 ? last : to, true);
      });
    });
  }

  // Docs on phones: bring the current guide into view inside the swipeable row.
  var docChip = document.querySelector('.docs-sidebar h4:first-child + ul a[aria-current="page"]');
  if (docChip) {
    var docRow = docChip.parentNode.parentNode;
    docRow.scrollLeft = docChip.offsetLeft - docRow.offsetLeft - 20;
  }

  // How-to video chapters.
  var howto = document.querySelector("#howto video");
  Array.prototype.forEach.call(document.querySelectorAll("#howto .chapters button"), function (b) {
    b.addEventListener("click", function () {
      var seek = function () { howto.currentTime = Number(b.getAttribute("data-t")); };
      if (howto.readyState > 0) seek();
      else howto.addEventListener("loadedmetadata", seek, { once: true });
      howto.play();
    });
  });

  setMode();
  requestExtra();
})();
