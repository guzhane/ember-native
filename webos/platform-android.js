/*
 * Ember Android TV platform shim.
 *
 * Loaded before app.js. When the Android host has injected window.EmberAndroid
 * (a @JavascriptInterface bridge), this defines window.EmberPlatform, whose
 * createVideo() returns a NativeVideo object that implements the subset of
 * HTMLVideoElement used by app.js while delegating playback to native ExoPlayer.
 *
 * Without window.EmberAndroid (webOS, LAN browsers) this file does nothing.
 *
 * ES5 only: this runs on old Chromium builds as well.
 */
(function () {
  'use strict';

  var bridge = window.EmberAndroid;
  if (!bridge) return;

  var CLASS_PLATFORM = 'platform-android';
  var CLASS_PLAYING = 'ember-native-playing';
  var SEEK_GUARD_MS = 1000;
  var SEEK_GUARD_TOLERANCE = 1.5;

  /* ---------------------------------------------------------------------
     Helpers
     --------------------------------------------------------------------- */
  function now() {
    return new Date().getTime();
  }

  function htmlClass(name, on) {
    var el = document.documentElement;
    if (!el) return;
    if (el.classList) {
      if (on) el.classList.add(name);
      else el.classList.remove(name);
      return;
    }
    var parts = (el.className || '').split(/\s+/);
    var out = [];
    for (var i = 0; i < parts.length; i++) {
      if (parts[i] && parts[i] !== name) out.push(parts[i]);
    }
    if (on) out.push(name);
    el.className = out.join(' ');
  }

  function makeEvent(type, bubbles, cancelable) {
    var ev = null;
    try {
      ev = new Event(type, { bubbles: !!bubbles, cancelable: !!cancelable });
    } catch (e) {
      ev = null;
    }
    if (!ev && document.createEvent) {
      ev = document.createEvent('Event');
      ev.initEvent(type, !!bubbles, !!cancelable);
    }
    return ev;
  }

  function resolvedThenable() {
    if (typeof Promise !== 'undefined' && Promise.resolve) {
      return Promise.resolve();
    }
    var t = {
      then: function (onOk) {
        if (typeof onOk === 'function') {
          try { onOk(); } catch (e) {}
        }
        return t;
      },
      'catch': function () {
        return t;
      }
    };
    return t;
  }

  function num(v, fallback) {
    var n = Number(v);
    return isFinite(n) ? n : fallback;
  }

  function callBridge(name, a, b) {
    try {
      if (typeof bridge[name] !== 'function') return undefined;
      if (arguments.length >= 3) return bridge[name](a, b);
      if (arguments.length === 2) return bridge[name](a);
      return bridge[name]();
    } catch (e) {
      return undefined;
    }
  }

  /* ---------------------------------------------------------------------
     WebVTT parsing
     --------------------------------------------------------------------- */
  var TS_RE = /^(?:(\d+):)?(\d{1,2}):(\d{1,2})(?:[.,](\d+))?$/;

  function parseTimestamp(s) {
    var m = TS_RE.exec(String(s).replace(/^\s+|\s+$/g, ''));
    if (!m) return NaN;
    var h = m[1] ? parseInt(m[1], 10) : 0;
    var mi = parseInt(m[2], 10);
    var se = parseInt(m[3], 10);
    var frac = m[4] ? parseFloat('0.' + m[4]) : 0;
    return h * 3600 + mi * 60 + se + frac;
  }

  function parseVtt(text) {
    var cues = [];
    if (!text) return cues;
    var src = String(text);
    if (src.charCodeAt(0) === 0xFEFF) src = src.slice(1);
    src = src.replace(/\r\n?/g, '\n');
    var lines = src.split('\n');

    var blocks = [];
    var cur = [];
    for (var i = 0; i < lines.length; i++) {
      if (/^\s*$/.test(lines[i])) {
        if (cur.length) { blocks.push(cur); cur = []; }
      } else {
        cur.push(lines[i]);
      }
    }
    if (cur.length) blocks.push(cur);

    for (var b = 0; b < blocks.length; b++) {
      var blk = blocks[b];
      var first = blk[0];
      if (/^WEBVTT(\s|$)/.test(first)) continue;
      if (/^(NOTE|STYLE|REGION)(\s|$)/.test(first)) continue;

      var ti = -1;
      for (var j = 0; j < blk.length && j < 2; j++) {
        if (blk[j].indexOf('-->') !== -1) { ti = j; break; }
      }
      if (ti === -1) continue;

      var timing = blk[ti];
      var arrow = timing.indexOf('-->');
      var startStr = timing.slice(0, arrow);
      var rest = timing.slice(arrow + 3).replace(/^\s+/, '');
      var endStr = rest.split(/\s+/)[0];
      var start = parseTimestamp(startStr);
      var end = parseTimestamp(endStr);
      if (!isFinite(start) || !isFinite(end)) continue;

      cues.push({
        id: ti === 1 ? blk[0] : '',
        startTime: start,
        endTime: end,
        text: blk.slice(ti + 1).join('\n')
      });
    }
    return cues;
  }

  /* ---------------------------------------------------------------------
     TextTrack-like objects
     --------------------------------------------------------------------- */
  function createTextTrack(trackEl, getTime) {
    var mode = 'disabled';
    var tt = {
      label: trackEl.label || '',
      language: trackEl.srclang || '',
      kind: trackEl.kind || 'subtitles',
      cues: [],
      activeCues: [],
      oncuechange: null,
      _el: trackEl,
      _removed: false,
      _loaded: false
    };

    /* Recompute the active cue set; returns true when it changed. */
    tt._recompute = function (t) {
      var next = [];
      if (mode !== 'disabled') {
        var cs = tt.cues;
        for (var i = 0; i < cs.length; i++) {
          if (cs[i].startTime <= t && t < cs[i].endTime) next.push(cs[i]);
        }
      }
      var prev = tt.activeCues;
      var changed = prev.length !== next.length;
      if (!changed) {
        for (var k = 0; k < next.length; k++) {
          if (prev[k] !== next[k]) { changed = true; break; }
        }
      }
      if (changed) tt.activeCues = next;
      return changed;
    };

    Object.defineProperty(tt, 'mode', {
      enumerable: true,
      get: function () { return mode; },
      set: function (v) {
        var m = String(v);
        if (m !== 'disabled' && m !== 'hidden' && m !== 'showing') return;
        mode = m;
        tt._recompute(getTime());
      }
    });

    return tt;
  }

  function loadTextTrack(tt, getTime) {
    var url = tt._el.src || (tt._el.getAttribute ? tt._el.getAttribute('src') : '');
    if (!url || typeof XMLHttpRequest === 'undefined') return;
    var xhr;
    try {
      xhr = new XMLHttpRequest();
      xhr.open('GET', url, true);
    } catch (e) {
      return;
    }
    xhr.onreadystatechange = function () {
      if (xhr.readyState !== 4) return;
      if (tt._removed) return;
      var ok = (xhr.status >= 200 && xhr.status < 300) || (xhr.status === 0 && !!xhr.responseText);
      if (!ok) return;
      tt.cues = parseVtt(xhr.responseText);
      tt._loaded = true;
      tt._recompute(getTime());
      var ev = makeEvent('load', false, false);
      if (ev && tt._el.dispatchEvent) {
        try { tt._el.dispatchEvent(ev); } catch (e2) {}
      }
    };
    try { xhr.send(); } catch (e3) {}
  }

  /* ---------------------------------------------------------------------
     NativeVideo
     --------------------------------------------------------------------- */
  var activeVideo = null;

  function createVideo(realEl) {
    var src = '';
    var paused = true;
    var currentTime = 0;
    var duration = NaN;
    var bufferedEnd = 0;
    var metadataSeen = false;
    var seekGuard = null;
    var listeners = {};
    var trackEls = [];
    var textTracks = [];
    var audioTracks = [];

    var v = { _realEl: realEl };

    function getTime() { return currentTime; }

    function dispatch(type) {
      var list = listeners[type];
      if (!list || !list.length) return;
      var copy = list.slice();
      var ev = { type: type, target: v, currentTarget: v };
      for (var i = 0; i < copy.length; i++) {
        try { copy[i].call(v, ev); } catch (e) {
          if (window.console && window.console.error) window.console.error(e);
        }
      }
    }

    function updateCues(fire) {
      var changedTracks = [];
      for (var i = 0; i < textTracks.length; i++) {
        if (textTracks[i]._recompute(currentTime)) changedTracks.push(textTracks[i]);
      }
      if (!fire) return;
      for (var j = 0; j < changedTracks.length; j++) {
        var t = changedTracks[j];
        if (typeof t.oncuechange === 'function') {
          try { t.oncuechange({ type: 'cuechange', target: t }); } catch (e) {}
        }
      }
    }

    function resetMediaState() {
      paused = true;
      currentTime = 0;
      duration = NaN;
      bufferedEnd = 0;
      metadataSeen = false;
      seekGuard = null;
      audioTracks = [];
      v.error = null;
    }

    function unload() {
      var had = !!src;
      src = '';
      resetMediaState();
      htmlClass(CLASS_PLAYING, false);
      updateCues(false);
      return had;
    }

    function setSrc(url) {
      url = url == null ? '' : String(url);
      if (!url) {
        unload();
        callBridge('stop');
        return;
      }
      src = url;
      resetMediaState();
      paused = false;
      htmlClass(CLASS_PLAYING, true);
      updateCues(false);
      callBridge('load', url, 0);
    }

    function buildAudioTracks(list) {
      var out = [];
      function makeEntry(idx, info) {
        var enabled = !!info.enabled;
        var entry = {
          id: String(idx),
          kind: 'main',
          label: info.label == null ? '' : String(info.label),
          language: info.language == null ? '' : String(info.language)
        };
        Object.defineProperty(entry, 'enabled', {
          enumerable: true,
          get: function () { return enabled; },
          set: function (val) {
            if (!val) { enabled = false; return; }
            var wasEnabled = enabled;
            for (var k = 0; k < out.length; k++) {
              if (out[k] !== entry) out[k]._setEnabled(false);
            }
            enabled = true;
            if (!wasEnabled) callBridge('selectAudioTrack', idx);
          }
        });
        entry._setEnabled = function (val) { enabled = !!val; };
        return entry;
      }
      for (var i = 0; i < list.length; i++) out.push(makeEntry(i, list[i] || {}));
      return out;
    }

    /* --- element-like properties --- */
    Object.defineProperty(v, 'src', {
      enumerable: true,
      get: function () { return src; },
      set: setSrc
    });
    Object.defineProperty(v, 'currentSrc', {
      get: function () { return src; }
    });
    Object.defineProperty(v, 'paused', {
      enumerable: true,
      get: function () { return paused; }
    });
    Object.defineProperty(v, 'currentTime', {
      enumerable: true,
      get: function () { return currentTime; },
      set: function (val) {
        var t = Number(val);
        if (!isFinite(t)) return;
        if (t < 0) t = 0;
        currentTime = t;
        if (!src) return;
        seekGuard = { target: t, at: now() };
        callBridge('seekTo', t);
        updateCues(true);
      }
    });
    Object.defineProperty(v, 'duration', {
      enumerable: true,
      get: function () { return duration; }
    });
    Object.defineProperty(v, 'buffered', {
      enumerable: true,
      get: function () {
        var end = bufferedEnd;
        var has = !!src && end > 0;
        return {
          length: has ? 1 : 0,
          start: function () { return 0; },
          end: function () { return end; }
        };
      }
    });
    Object.defineProperty(v, 'audioTracks', {
      enumerable: true,
      get: function () { return audioTracks; }
    });
    Object.defineProperty(v, 'textTracks', {
      enumerable: true,
      get: function () { return textTracks; }
    });
    Object.defineProperty(v, 'firstChild', {
      enumerable: true,
      get: function () { return trackEls.length ? trackEls[0] : null; }
    });

    v.play = function () {
      if (src) {
        paused = false;
        callBridge('play');
      }
      return resolvedThenable();
    };

    v.pause = function () {
      if (src) callBridge('pause');
      paused = true;
    };

    v.load = function () {
      if (src) {
        var url = src;
        resetMediaState();
        paused = false;
        callBridge('load', url, 0);
      } else {
        callBridge('stop');
      }
    };

    v.removeAttribute = function (name) {
      if (String(name).toLowerCase() !== 'src') return;
      if (unload()) callBridge('stop');
    };

    v.appendChild = function (node) {
      if (!node) return node;
      var tag = String(node.tagName || node.nodeName || '').toLowerCase();
      if (tag !== 'track') return node;
      for (var i = 0; i < trackEls.length; i++) {
        if (trackEls[i] === node) return node;
      }
      trackEls.push(node);
      var tt = createTextTrack(node, getTime);
      textTracks.push(tt);
      loadTextTrack(tt, getTime);
      return node;
    };

    v.removeChild = function (node) {
      for (var i = 0; i < trackEls.length; i++) {
        if (trackEls[i] === node) {
          trackEls.splice(i, 1);
          var removed = textTracks.splice(i, 1)[0];
          if (removed) {
            removed._removed = true;
            removed.oncuechange = null;
          }
          return node;
        }
      }
      throw new Error('NativeVideo.removeChild: node is not a child');
    };

    v.querySelectorAll = function (sel) {
      if (String(sel).toLowerCase() === 'track') return trackEls.slice();
      return [];
    };

    v.addEventListener = function (type, fn) {
      if (typeof fn !== 'function') return;
      var list = listeners[type] || (listeners[type] = []);
      for (var i = 0; i < list.length; i++) {
        if (list[i] === fn) return;
      }
      list.push(fn);
    };

    v.removeEventListener = function (type, fn) {
      var list = listeners[type];
      if (!list) return;
      for (var i = 0; i < list.length; i++) {
        if (list[i] === fn) { list.splice(i, 1); return; }
      }
    };

    /* --- native event intake --- */
    v._onNative = function (evt) {
      var type = evt.type;
      if (type === 'tracks') {
        if (!src) return;
        audioTracks = buildAudioTracks(evt.audio && evt.audio.length ? evt.audio : []);
        return;
      }
      /* Media events for no loaded media are stale (arrived after stop()). */
      if (!src) return;

      if (type === 'state') {
        var t = num(evt.currentTime, currentTime);
        if (seekGuard) {
          if (Math.abs(t - seekGuard.target) <= SEEK_GUARD_TOLERANCE || now() - seekGuard.at > SEEK_GUARD_MS) {
            seekGuard = null;
          } else {
            t = currentTime;
          }
        }
        currentTime = t < 0 ? 0 : t;
        var d = num(evt.duration, -1);
        duration = d < 0 ? NaN : d;
        if (typeof evt.paused === 'boolean') paused = evt.paused;
        bufferedEnd = num(evt.bufferedEnd, 0);
        updateCues(true);
        if (!paused) dispatch('timeupdate');
      } else if (type === 'loadedmetadata') {
        var md = num(evt.duration, -1);
        duration = md < 0 ? NaN : md;
        metadataSeen = true;
        dispatch('loadedmetadata');
      } else if (type === 'playing') {
        paused = false;
        dispatch('playing');
      } else if (type === 'pause') {
        paused = true;
        dispatch('pause');
      } else if (type === 'waiting') {
        dispatch('waiting');
      } else if (type === 'ended') {
        /* An 'ended' before this load's metadata belongs to previous media. */
        if (!metadataSeen) return;
        paused = true;
        dispatch('ended');
      } else if (type === 'error') {
        paused = true;
        v.error = { code: 4, message: evt.message ? String(evt.message) : '' };
        dispatch('error');
      }
    };

    activeVideo = v;
    return v;
  }

  /* ---------------------------------------------------------------------
     Keys / lifecycle
     --------------------------------------------------------------------- */
  function dispatchKey(code) {
    var kc = Number(code);
    if (!isFinite(kc)) return;
    var ev = makeEvent('keydown', true, true);
    if (!ev) return;
    try {
      Object.defineProperty(ev, 'keyCode', { get: function () { return kc; } });
      Object.defineProperty(ev, 'which', { get: function () { return kc; } });
    } catch (e) {}
    document.dispatchEvent(ev);
  }

  function onNative(evt) {
    if (!evt || typeof evt !== 'object') return;
    var type = evt.type;
    if (type === 'key') {
      dispatchKey(evt.keyCode);
      return;
    }
    if (type === 'hoststop') {
      var ev = makeEvent('pagehide', false, false);
      if (ev) window.dispatchEvent(ev);
      return;
    }
    if (activeVideo) activeVideo._onNative(evt);
  }

  /* Comma-separated audio codec tokens the device can play ('' when unknown). */
  function audioCodecs() {
    var raw = callBridge('audioCodecs');
    if (typeof raw !== 'string' || !raw) return '';
    var list;
    try {
      list = JSON.parse(raw);
    } catch (e) {
      return '';
    }
    if (!list || Object.prototype.toString.call(list) !== '[object Array]') return '';
    var out = [];
    for (var i = 0; i < list.length; i++) {
      var t = list[i];
      if (typeof t === 'string' && /^[a-z0-9]+$/.test(t)) out.push(t);
    }
    return out.join(',');
  }

  window.EmberPlatform = {
    isAndroid: true,
    createVideo: createVideo,
    _onNative: onNative,
    dispatchKey: dispatchKey,
    exit: function () { callBridge('exit'); },
    audioCodecs: audioCodecs,
    sound: function (name) { callBridge('sound', String(name)); },
    _parseVtt: parseVtt
  };

  htmlClass(CLASS_PLATFORM, true);
})();
