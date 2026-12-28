/* Ember entry splash: pixel-exact Living Flame animation (strict ES5 for LG webOS 4.4 / Android TV). */
(function () {
  "use strict";

  var CONTOURS = {"squircle": [[-0.1696, -0.8982], [-0.125, -0.9018], [-0.0804, -0.9018], [-0.0357, -0.9018], [0.0089, -0.9018], [0.0536, -0.9018], [0.0982, -0.9018], [0.1429, -0.9018], [0.1875, -0.8929], [0.2321, -0.8893], [0.2768, -0.8804], [0.3214, -0.8714], [0.3661, -0.8589], [0.4107, -0.8446], [0.4554, -0.8268], [0.5, -0.8054], [0.5446, -0.7839], [0.5893, -0.7554], [0.6339, -0.7214], [0.6786, -0.6786], [0.7196, -0.6339], [0.7536, -0.5893], [0.7786, -0.5446], [0.8018, -0.5], [0.8214, -0.4554], [0.8393, -0.4107], [0.8518, -0.3661], [0.8643, -0.3214], [0.8732, -0.2768], [0.8821, -0.2321], [0.8857, -0.1875], [0.8929, -0.1429], [0.8929, -0.0982], [0.8929, -0.0536], [0.8929, -0.0089], [0.8929, 0.0357], [0.8929, 0.0804], [0.8929, 0.125], [0.8875, 0.1696], [0.8839, 0.2143], [0.875, 0.2589], [0.8661, 0.3036], [0.8536, 0.3482], [0.8429, 0.3929], [0.825, 0.4375], [0.8054, 0.4821], [0.7839, 0.5268], [0.7589, 0.5714], [0.7268, 0.6161], [0.6875, 0.6607], [0.6429, 0.7054], [0.5982, 0.7393], [0.5536, 0.7696], [0.5089, 0.7929], [0.4643, 0.8143], [0.4196, 0.8321], [0.375, 0.8464], [0.3304, 0.8607], [0.2857, 0.8696], [0.2411, 0.8786], [0.1964, 0.8839], [0.1518, 0.8911], [0.1071, 0.8929], [0.0625, 0.8929], [0.0179, 0.8929], [-0.0268, 0.8929], [-0.0714, 0.8929], [-0.1161, 0.8929], [-0.1607, 0.8911], [-0.2054, 0.8839], [-0.25, 0.8786], [-0.2946, 0.8696], [-0.3393, 0.8607], [-0.3839, 0.8464], [-0.4286, 0.8321], [-0.4732, 0.8143], [-0.5179, 0.7929], [-0.5625, 0.7696], [-0.6071, 0.7393], [-0.6518, 0.7054], [-0.6964, 0.6607], [-0.7357, 0.6161], [-0.7679, 0.5714], [-0.7929, 0.5268], [-0.8143, 0.4821], [-0.8339, 0.4375], [-0.8518, 0.3929], [-0.8625, 0.3482], [-0.875, 0.3036], [-0.8839, 0.2589], [-0.8929, 0.2143], [-0.8964, 0.1696], [-0.9018, 0.125], [-0.9018, 0.0804], [-0.9018, 0.0357], [-0.9018, -0.0089], [-0.9018, -0.0536], [-0.9018, -0.0982], [-0.9018, -0.1429], [-0.8946, -0.1875], [-0.8911, -0.2321], [-0.8821, -0.2768], [-0.8732, -0.3214], [-0.8607, -0.3661], [-0.8482, -0.4107], [-0.8304, -0.4554], [-0.8107, -0.5], [-0.7875, -0.5446], [-0.7625, -0.5893], [-0.7286, -0.6339], [-0.6875, -0.6786], [-0.6429, -0.7214], [-0.5982, -0.7554], [-0.5536, -0.7839], [-0.5089, -0.8054], [-0.4643, -0.8268], [-0.4196, -0.8446], [-0.375, -0.8589], [-0.3304, -0.8714], [-0.2857, -0.8804], [-0.2411, -0.8893], [-0.1964, -0.8929]], "flame": [[0.0232, -0.4893], [0.0268, -0.4732], [0.0268, -0.4464], [0.0268, -0.4196], [0.0304, -0.3929], [0.0357, -0.3661], [0.0411, -0.3393], [0.0482, -0.3125], [0.0589, -0.2857], [0.0679, -0.2589], [0.0786, -0.2321], [0.0911, -0.2054], [0.1054, -0.1786], [0.1179, -0.1518], [0.1304, -0.125], [0.1411, -0.0982], [0.1536, -0.0714], [0.1679, -0.0446], [0.1821, -0.0196], [0.2054, -0.0143], [0.2321, -0.0321], [0.2536, -0.0536], [0.2696, -0.0804], [0.2821, -0.1071], [0.2893, -0.1339], [0.2946, -0.1607], [0.2946, -0.1875], [0.2964, -0.2036], [0.3125, -0.1875], [0.3357, -0.1607], [0.3554, -0.1339], [0.375, -0.1071], [0.3911, -0.0804], [0.4071, -0.0536], [0.4214, -0.0268], [0.4321, 0.0], [0.4429, 0.0268], [0.4518, 0.0536], [0.4589, 0.0804], [0.4643, 0.1071], [0.4696, 0.1339], [0.4732, 0.1607], [0.4732, 0.1875], [0.4732, 0.2143], [0.4732, 0.2411], [0.4714, 0.2679], [0.4661, 0.2946], [0.4589, 0.3214], [0.4518, 0.3482], [0.4393, 0.375], [0.425, 0.4018], [0.4071, 0.4286], [0.3839, 0.4554], [0.3571, 0.4821], [0.3304, 0.5054], [0.3036, 0.5232], [0.2768, 0.5375], [0.25, 0.55], [0.2232, 0.5589], [0.1964, 0.5679], [0.1696, 0.575], [0.1429, 0.5804], [0.1161, 0.5857], [0.0946, 0.5839], [0.0839, 0.5625], [0.0768, 0.5357], [0.0696, 0.5089], [0.0607, 0.4821], [0.0464, 0.4554], [0.0339, 0.4286], [0.0161, 0.4018], [-0.0054, 0.375], [-0.0268, 0.3518], [-0.0518, 0.3518], [-0.0732, 0.375], [-0.0929, 0.4018], [-0.1089, 0.4286], [-0.1232, 0.4554], [-0.1339, 0.4821], [-0.1429, 0.5089], [-0.15, 0.5357], [-0.1571, 0.5625], [-0.1714, 0.5786], [-0.1964, 0.575], [-0.2232, 0.5696], [-0.25, 0.5625], [-0.2768, 0.5536], [-0.3036, 0.5429], [-0.3304, 0.5286], [-0.3571, 0.5143], [-0.3839, 0.4929], [-0.4071, 0.4714], [-0.4268, 0.4464], [-0.4464, 0.4196], [-0.4625, 0.3929], [-0.4732, 0.3661], [-0.4804, 0.3393], [-0.4857, 0.3125], [-0.4911, 0.2857], [-0.4911, 0.2589], [-0.4911, 0.2321], [-0.4911, 0.2054], [-0.4875, 0.1786], [-0.4821, 0.1518], [-0.4786, 0.125], [-0.4696, 0.0982], [-0.4607, 0.0714], [-0.4518, 0.0446], [-0.4393, 0.0179], [-0.425, -0.0089], [-0.4071, -0.0357], [-0.3893, -0.0625], [-0.3696, -0.0893], [-0.3482, -0.1161], [-0.3321, -0.1214], [-0.3304, -0.0982], [-0.3304, -0.0714], [-0.325, -0.0446], [-0.3179, -0.0179], [-0.3089, 0.0089], [-0.2946, 0.0357], [-0.275, 0.0625], [-0.25, 0.0821], [-0.2304, 0.0714], [-0.2214, 0.0446], [-0.2143, 0.0179], [-0.2054, -0.0089], [-0.1964, -0.0357], [-0.1875, -0.0625], [-0.1786, -0.0893], [-0.1679, -0.1161], [-0.1571, -0.1429], [-0.1464, -0.1696], [-0.1357, -0.1964], [-0.1232, -0.2232], [-0.1089, -0.25], [-0.0964, -0.2768], [-0.0839, -0.3036], [-0.0696, -0.3304], [-0.0554, -0.3571], [-0.0429, -0.3839], [-0.0286, -0.4107], [-0.0125, -0.4375], [0.0054, -0.4643], [0.0196, -0.4875]]};
  var FLAME_BASE_Y = 0.5857;
  var FLAME_TOP_Y = -0.4893;
  var DURATION = 2.25;
  var FADE_MS = 350;

  function clamp(v, a, b) { return v < a ? a : (v > b ? b : v); }
  function smoothstep(a, b, x) {
    var t = clamp((x - a) / (b - a), 0, 1);
    return t * t * (3 - 2 * t);
  }
  function easeOutCubic(t) { t = clamp(t, 0, 1); return 1 - Math.pow(1 - t, 3); }
  function lerp(a, b, t) { return a + (b - a) * t; }

  var sparks = [];
  for (var i = 0; i < 40; i++) {
    var seed = Math.sin(i * 78.233) * 43758.5453;
    var r1 = seed - Math.floor(seed);
    var r2 = (Math.sin(i * 19.19) * 12345.67) % 1;
    if (r2 < 0) r2 += 1;
    var r3 = (Math.sin(i * 41.7) * 9876.5) % 1;
    if (r3 < 0) r3 += 1;
    sparks.push({
      x0: (r1 - 0.5) * 135,
      y0: 42 + r2 * 36,
      vx: (r1 - 0.5) * 68,
      vy: -(90 + r3 * 160),
      wobbleFreq: 3.5 + r2 * 5,
      wobbleAmp: 7 + r1 * 16,
      size: 1.5 + r3 * 2.6,
      delay: r2 * 0.85,
      life: 0.72 + r1 * 0.80,
      hot: r3 > 0.65
    });
  }

  function start(playSoundFn) {
    var el = document.getElementById("entry-splash");
    var canvas = document.getElementById("entry-canvas");
    if (!el || !canvas || !canvas.getContext) return;
    var ctx = canvas.getContext("2d");
    if (!ctx) {
      el.classList.add("is-hidden");
      return;
    }

    var logoImg = new Image();
    var logoReady = false;
    logoImg.onload = function () { logoReady = true; };
    logoImg.src = "assets/icons/ember_logo.png";

    var rafId = null;
    var dismissed = false;
    var startTime = (window.performance && performance.now) ? performance.now() : Date.now();
    var PNG_SIZE = 180;
    var HALF = PNG_SIZE / 2;

    if (typeof playSoundFn === "function") {
      try { playSoundFn("intro"); } catch (e) {}
    }

    function dismiss() {
      if (dismissed) return;
      dismissed = true;
      if (rafId && window.cancelAnimationFrame) cancelAnimationFrame(rafId);
      document.removeEventListener("keydown", onSkip, true);
      el.removeEventListener("click", onSkip, true);
      el.classList.add("is-fading");
      setTimeout(function () {
        el.classList.add("is-hidden");
        el.classList.remove("is-fading");
      }, FADE_MS);
    }

    function onSkip(ev) {
      /* Allow skipping after the initial ignition beat (0.45s) */
      var now = (window.performance && performance.now) ? performance.now() : Date.now();
      if ((now - startTime) < 450) return;
      if (ev && ev.stopPropagation) ev.stopPropagation();
      if (ev && ev.preventDefault) ev.preventDefault();
      dismiss();
    }

    document.addEventListener("keydown", onSkip, true);
    el.addEventListener("click", onSkip, true);

    function traceSquircle(cx, cy, scale) {
      var pts = CONTOURS.squircle;
      var r = HALF * scale;
      ctx.beginPath();
      for (var k = 0; k < pts.length; k++) {
        var x = cx + pts[k][0] * r;
        var y = cy + pts[k][1] * r;
        if (k === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
      }
      ctx.closePath();
    }

    function traceFlame(cx, cy, grow, live, t) {
      var pts = CONTOURS.flame;
      var span = FLAME_BASE_Y - FLAME_TOP_Y;
      ctx.beginPath();
      for (var k = 0; k < pts.length; k++) {
        var nx = pts[k][0];
        var ny = pts[k][1];
        var h = clamp((FLAME_BASE_Y - ny) / span, 0, 1);
        var bend = Math.pow(h, 1.55) * live;
        var dx = bend * (
          Math.sin(t * 12.5 + ny * 3.8 + nx * 2.4) * 0.085 +
          Math.sin(t * 21.0 - nx * 4.0) * 0.032
        );
        var dy = bend * (
          Math.cos(t * 14.2 + nx * 3.5) * 0.070 +
          Math.sin(t * 24.5 + ny * 2.0) * 0.028
        );
        var gy = FLAME_BASE_Y + (ny - FLAME_BASE_Y) * grow + dy;
        var gx = nx * (0.85 + 0.15 * grow) + dx;
        var x = cx + gx * HALF;
        var y = cy + gy * HALF;
        if (k === 0) ctx.moveTo(x, y); else ctx.lineTo(x, y);
      }
      ctx.closePath();
    }

    function render(t) {
      var W = canvas.width;
      var H = canvas.height;
      var cx = W / 2;
      var cy = H / 2 - 28;

      ctx.fillStyle = "#14171C";
      ctx.fillRect(0, 0, W, H);

      var grow = easeOutCubic(clamp((t - 0.08) / 0.42, 0, 1));
      var live = smoothstep(0.08, 0.24, t) * (1 - smoothstep(1.05, 1.80, t));
      var squircleA = smoothstep(0.45, 0.92, t);
      var settle = smoothstep(1.75, 2.05, t);
      var thumpKick = t >= 0.46 ? Math.exp(-(t - 0.46) * 8.0) : 0;

      var glowFlicker = 1 + live * Math.sin(t * 17) * 0.12 + thumpKick * 0.24;
      var gRad = 310 * glowFlicker;
      var gInt = smoothstep(0.08, 0.45, t) * (1 - 0.4 * settle) + thumpKick * 0.24;
      if (gInt > 0.005) {
        var g = ctx.createRadialGradient(cx, cy, 0, cx, cy, gRad);
        g.addColorStop(0, "rgba(255, 240, 190, " + clamp(gInt * 0.72, 0, 1).toFixed(3) + ")");
        g.addColorStop(0.26, "rgba(255, 165, 45, " + clamp(gInt * 0.52, 0, 1).toFixed(3) + ")");
        g.addColorStop(0.6, "rgba(225, 78, 18, " + clamp(gInt * 0.20, 0, 1).toFixed(3) + ")");
        g.addColorStop(1, "rgba(20, 23, 28, 0)");
        ctx.fillStyle = g;
        ctx.fillRect(cx - gRad, cy - gRad, gRad * 2, gRad * 2);
      }

      var spInt = 1 - 0.65 * settle;
      for (var s = 0; s < sparks.length; s++) {
        var sp = sparks[s];
        var et = t - (0.10 + sp.delay);
        if (et > 0 && et < sp.life) {
          var p = et / sp.life;
          var sx = cx + sp.x0 + sp.vx * p + Math.sin(et * sp.wobbleFreq) * sp.wobbleAmp * p;
          var sy = cy + sp.y0 + sp.vy * p;
          var sa = Math.sin(p * Math.PI) * spInt;
          ctx.fillStyle = sp.hot
            ? "rgba(255, 238, 175, " + sa.toFixed(3) + ")"
            : "rgba(255, 138, 40, " + (sa * 0.9).toFixed(3) + ")";
          ctx.beginPath();
          ctx.arc(sx, sy, sp.size * (1 - p * 0.55), 0, Math.PI * 2);
          ctx.fill();
        }
      }

      if (settle < 0.999) {
        ctx.save();
        ctx.globalAlpha = 1 - settle;
        if (squircleA > 0.01) {
          traceSquircle(cx, cy, 0.88 + 0.12 * easeOutCubic(squircleA));
          ctx.fillStyle = "rgba(245, 184, 61, " + squircleA.toFixed(3) + ")";
          ctx.fill();
        }
        if (grow > 0.01) {
          traceFlame(cx, cy, grow, live, t);
          var fg = ctx.createLinearGradient(cx, cy + HALF * 0.6, cx, cy - HALF * 0.5);
          var whiteMix = smoothstep(0.55, 1.45, t);
          fg.addColorStop(0, "rgb(255," + Math.round(lerp(115, 255, whiteMix)) + "," + Math.round(lerp(25, 255, whiteMix)) + ")");
          fg.addColorStop(0.55, "rgb(255," + Math.round(lerp(210, 255, whiteMix)) + "," + Math.round(lerp(90, 255, whiteMix)) + ")");
          fg.addColorStop(1, "#FFFFFF");
          ctx.fillStyle = fg;
          ctx.fill();
        }
        ctx.restore();
      }

      if (logoReady && settle > 0.001) {
        ctx.save();
        ctx.globalAlpha = settle;
        ctx.drawImage(logoImg, cx - HALF, cy - HALF, PNG_SIZE, PNG_SIZE);
        ctx.restore();
      }

      var wp = easeOutCubic(clamp((t - 0.82) / 0.60, 0, 1));
      if (wp > 0.005) {
        ctx.save();
        ctx.globalAlpha = wp;
        ctx.font = "600 42px Figtree, sans-serif";
        ctx.fillStyle = "#F4F4F5";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        var spw = (1 - wp) * 5;
        var chars = "ember".split("");
        var widths = [];
        var total = spw * (chars.length - 1);
        for (var c = 0; c < chars.length; c++) {
          var w = ctx.measureText(chars[c]).width;
          widths.push(w);
          total += w;
        }
        var cur = cx - total / 2;
        for (var k = 0; k < chars.length; k++) {
          ctx.fillText(chars[k], cur + widths[k] / 2, cy + 132 + (1 - wp) * 12);
          cur += widths[k] + spw;
        }
        ctx.restore();
      }
    }

    function tick(now) {
      if (dismissed) return;
      var cur = typeof now === "number" ? now : Date.now();
      var t = (cur - startTime) / 1000;
      render(t);
      if (t >= DURATION) {
        dismiss();
      } else if (window.requestAnimationFrame) {
        rafId = requestAnimationFrame(tick);
      } else {
        setTimeout(function () { tick(Date.now()); }, 16);
      }
    }

    render(0);
    if (window.requestAnimationFrame) rafId = requestAnimationFrame(tick);
    else setTimeout(function () { tick(Date.now()); }, 16);
  }

  window.EmberEntry = { start: start };
})();
