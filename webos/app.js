(function () {
  'use strict';

  /* ========================================================================
     CONSTANTS & API CONFIG
     ======================================================================== */
  var DEFAULT_PI_API = 'http://192.168.1.140:8097';
  var STORAGE_API_KEY = 'ember_api_base';
  var WALL_COLS = 8;
  var LIVE_CAT_COLS = 4;
  var LIVE_GROUP_COLS = 6;
  var PAGE_LIMIT = 64;
  var SPOT_CYCLE_MS = 10000;
  var OSD_HIDE_MS = 5000;
  var SEEK_HOLD_MS = 3000;
  var SEEK_REPEAT_MS = 700;
  var PROGRESS_INTERVAL_MS = 15000;

  var NAV_PAGES = ['home', 'jellyfin', 'trex', 'live'];

  var LIVE_TONES = [
    '#3A1F22', '#1F2A3A', '#1F3326', '#33261A',
    '#2A2E1C', '#3A2A12', '#2C1F3A', '#14303A',
    '#3A1F33', '#1F3A36', '#33331A', '#262A33'
  ];

  var KB_SEARCH_ROWS = [
    ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'],
    ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'],
    ['k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't'],
    ['u', 'v', 'w', 'x', 'y', 'z', '-', "'", '.', '&']
  ];

  var KB_URL_ROWS = [
    ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'],
    ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'],
    ['k', 'l', 'm', 'n', 'o', 'p', 'q', 'r', 's', 't'],
    ['u', 'v', 'w', 'x', 'y', 'z', '-', ':', '.', '/']
  ];

  var KB_ACTION_IDS = ['space', 'delete', 'clear', 'done'];

  /* Profiles + PIN pad + Up-next (docs/specs/profiles-autoplay/spec.md) */
  var STORAGE_PROFILE_KEY = 'ember_profile_id';
  var PROFILES_TIMEOUT_MS = 6000;
  var AVATAR_PALETTE = ['#F5B83D', '#E5484D', '#3E9BF5', '#46A758', '#8E4EC6', '#F76B15', '#12A594', '#D6409F'];
  var PIN_LEN = 4;
  var PIN_SHAKE_MS = 420;
  var PIN_GRID = [
    ['1', '2', '3'],
    ['4', '5', '6'],
    ['7', '8', '9'],
    ['del', '0', 'ok']
  ];
  var UP_NEXT_LEAD_SECS = 30;
  var UP_NEXT_COUNTDOWN_SECS = 10;
  var UP_NEXT_MIN_DURATION_SECS = 120;

  /* ========================================================================
     DOM REFERENCES
     ======================================================================== */
  var elStage = document.getElementById('stage');
  var elBrowseRoot = document.getElementById('browse-root');
  var elPageRoot = document.getElementById('page-root');
  var elNavClock = document.getElementById('nav-clock');
  var elInfoOverlay = document.getElementById('info-overlay');
  var elModalOverlay = document.getElementById('modal-overlay');
  var elKbOverlay = document.getElementById('keyboard-overlay');
  var elSettingsOverlay = document.getElementById('settings-overlay');
  var elToast = document.getElementById('toast');
  var elProfilesOverlay = document.getElementById('profiles-overlay');
  var elPinOverlay = document.getElementById('pinpad-overlay');

  var elPlayerRoot = document.getElementById('player-root');
  var elVideo = (window.EmberPlatform && window.EmberPlatform.createVideo) ? window.EmberPlatform.createVideo(document.getElementById('video-el')) : document.getElementById('video-el');
  var elSubtitleOverlay = document.getElementById('subtitle-overlay');
  var elPlayerSpinner = document.getElementById('player-spinner');
  var elPlayerError = document.getElementById('player-error');
  var elOsd = document.getElementById('osd');
  var elOsdClock = document.getElementById('osd-clock');
  var elOsdInfo = document.getElementById('osd-info');
  var elOsdTitle = document.getElementById('osd-title');
  var elOsdSubtitle = document.getElementById('osd-subtitle');
  var elOsdFileinfo = document.getElementById('osd-fileinfo');
  var elOsdBarWrap = document.getElementById('osd-bar-wrap');
  var elOsdBarBuf = document.getElementById('osd-bar-buf');
  var elOsdBarFill = document.getElementById('osd-bar-fill');
  var elOsdBarNib = document.getElementById('osd-bar-nib');
  var elOsdTimesLeft = document.getElementById('osd-times-left');
  var elOsdTimesRight = document.getElementById('osd-times-right');
  var elOsdDrawer = document.getElementById('osd-drawer');
  var elOsdActions = document.getElementById('osd-actions');
  var elOsdSeekHint = document.getElementById('osd-seek-hint');
  var elPlayerToast = document.getElementById('player-toast');
  var elUpNext = document.getElementById('upnext-card');

  /* ========================================================================
     APPLICATION STATE
     ======================================================================== */
  var state = {
    apiBase: '',
    connected: null,
    layer: 'page', /* 'page' | 'nav' | 'info' | 'modal' | 'keyboard' | 'settings' | 'player' | 'profiles' | 'pinpad' */
    page: 'home',  /* 'home' | 'jellyfin' | 'trex' | 'live' */
    navIndex: 0,
    activeXhr: null,
    toastTimer: null,
    spotTimer: null,
    dirtyHome: false,

    home: {
      data: null,
      loading: false,
      error: null,
      zone: 'spot', /* 'spot' | 'rows' */
      spotIndex: 0,
      rowIndex: 0,
      rowCols: [],
      rowScrolls: []
    },

    jf: {
      kind: 'movie',
      items: [],
      total: 0,
      loading: false,
      loadingMore: false,
      error: null,
      zone: 'grid', /* 'header' | 'grid' */
      headerIdx: 0, /* 0 Movies, 1 Shows */
      gridIdx: 0,
      topRow: 0
    },

    trex: {
      kind: 'movie',
      text: '',
      categoryId: '',
      categoryName: '',
      year: '',
      browse: null,
      searchItems: [],
      searchTotal: 0,
      loading: false,
      loadingMore: false,
      error: null,
      zone: 'browse', /* 'header' | 'browse' | 'grid' */
      headerIdx: 0,   /* 0 Movies, 1 Shows, 2 Search, 3 Category, 4 Year */
      browseRow: 0,
      browseCols: [0, 0],
      browseScrolls: [0, 0],
      gridIdx: 0,
      topRow: 0,
      openPicker: null /* null | 'category' | 'year' */
    },

    live: {
      data: null,
      loading: false,
      error: null,
      groupView: null, /* { id, name, channels } or null */
      zone: 'fav',     /* 'fav' | 'groups' | 'channels' */
      favIdx: 0,
      favScroll: 0,
      groupIdx: 0,
      groupTopRow: 0,
      chanIdx: 0,
      chanTopRow: 0
    },

    info: {
      item: null,
      data: null,
      loading: false,
      error: null,
      returnLayer: 'page',
      zone: 'actions', /* 'actions' | 'seasons' | 'episodes' */
      actionIdx: 0,
      lastActionIdx: 0,
      actions: [],
      seasonIdx: 0,
      episodes: [],
      episodesLoading: false,
      episodeIdx: 0,
      epScroll: 0,
      castActive: false
    },

    modal: {
      kind: '',  /* 'category' | 'year' */
      items: [], /* [{ value, label, active }] */
      idx: 0,
      topIdx: 0,
      returnLayer: 'page',
      onSelect: null
    },

    profiles: {
      supported: false, /* server has /api/profiles */
      bootFailed: false, /* last GET /api/profiles could not reach the server */
      booting: false,
      handlingStale: false,
      list: [],
      activeId: null,
      idx: 0,
      gate: false,      /* startup / stale-id gate: Back does nothing */
      returnLayer: 'page'
    },

    pin: {
      purpose: 'unlock', /* 'unlock' | 'set' | 'change' | 'remove' */
      stage: 'current',  /* 'current' | 'new' | 'confirm' */
      profile: null,
      digits: '',
      current: '',
      fresh: '',
      message: '',
      awaiting: false,
      row: 0,
      col: 0,
      returnLayer: 'profiles',
      shakeTimer: null,
      onDone: null
    },

    kb: {
      mode: 'search', /* 'search' | 'url' | 'name' */
      title: '',
      placeholder: 'Movies and shows',
      doneLabel: 'Done',
      text: '',
      row: 1,
      col: 0,
      returnLayer: 'page',
      onSubmit: null
    },

    settings: {
      level: 'root', /* 'root' | 'info' | 'subtitles' | 'profile' | 'confirmDelete' */
      rows: [],
      idx: 0,
      parentIdx: 0,
      returnLayer: 'page',
      sys: null
    },

    player: {
      active: false,
      returnLayer: 'page',
      item: null,
      play: null,
      liveChannels: [],
      liveChanIdx: -1,
      usedFallback: false,
      seekApplied: false,
      osdVisible: false,
      osdFocus: 'buttons', /* 'bar' | 'buttons' */
      osdTimer: null,
      seekTimer: null,
      seekOffset: 0,
      seekDir: 0,
      seekStreak: 0,
      seekLastAt: 0,
      progressTimer: null,
      actionIdx: 0,
      actions: [],
      drawer: null, /* null | 'audio' | 'subtitles' | 'channels' */
      drawerOpenerIdx: 0,
      drawerItems: [],
      drawerIdx: 0,
      drawerTop: 0,
      selectedSubIdx: -1,
      userChoseSubtitle: false,
      findingSubtitles: false,
      syncingSubtitles: false,
      subOffset: 0,
      errorState: false,
      errorBtnIdx: 0,
      upnext: {
        visible: false,
        cancelled: false, /* Cancel: hidden for the rest of this episode */
        countdown: 0,
        timer: null,
        focus: 0 /* 0 Play now, 1 Cancel */
      }
    }
  };

  /* ========================================================================
     UTILITIES (STRICT ES5 FOR LG WEBOS 4.4 / CHROMIUM 53)
     ======================================================================== */
  function escapeHtml(s) {
    if (s === null || s === undefined) return '';
    return String(s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
      .replace(/'/g, '&#39;');
  }

  function svgCheckHtml() {
    return '<svg class="ui-check-svg" width="20" height="20" viewBox="0 0 20 20" fill="none">' +
      '<path d="M4.2 10.6L8.1 14.5L15.8 6.2" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>' +
      '</svg>';
  }

  function trimStr(s) {
    return s ? String(s).replace(/^\s+|\s+$/g, '') : '';
  }

  function formatCount(n) {
    var s = String(Math.floor(n || 0));
    var out = '';
    var cnt = 0;
    for (var i = s.length - 1; i >= 0; i--) {
      if (cnt > 0 && cnt % 3 === 0) out = ',' + out;
      out = s.charAt(i) + out;
      cnt++;
    }
    return out;
  }

  function cleanApiUrl(u) {
    var s = trimStr(u);
    if (!s) return '';
    if (!/^https?:\/\//i.test(s)) {
      s = 'http://' + s;
    }
    return s.replace(/\/+$/, '');
  }

  function shortHostOf(u) {
    if (!u) return '';
    return String(u).replace(/^https?:\/\//i, '').replace(/\/+$/, '');
  }

  function getQueryParam(name) {
    var q = window.location.search;
    if (!q || q.length < 2) return '';
    var parts = q.substring(1).split('&');
    for (var i = 0; i < parts.length; i++) {
      var kv = parts[i].split('=');
      if (decodeURIComponent(kv[0]) === name) {
        return kv.length > 1 ? decodeURIComponent(kv[1].replace(/\+/g, ' ')) : '';
      }
    }
    return '';
  }

  function resolveInitialApiBase() {
    var fromQuery = cleanApiUrl(getQueryParam('api'));
    if (fromQuery) return fromQuery;

    try {
      var saved = cleanApiUrl(window.localStorage.getItem(STORAGE_API_KEY));
      if (saved) return saved;
    } catch (e) {}

    if (window.location.protocol === 'http:' || window.location.protocol === 'https:') {
      return cleanApiUrl(window.location.origin);
    }
    var injected = cleanApiUrl(window.EMBER_DEFAULT_SERVER || window.EMBER_SERVER_URL || '');
    if (injected) return injected;
    return DEFAULT_PI_API;
  }

  function resolveUrl(u) {
    if (!u) return '';
    var s = String(u);
    if (/^https?:\/\//i.test(s) || s.indexOf('data:') === 0) return s;
    if (s.charAt(0) === '/') return state.apiBase + s;
    return state.apiBase + '/' + s;
  }

  function normItem(raw) {
    if (!raw) return null;
    var obj = raw.item ? raw.item : raw;
    if (!obj || !obj.id) return null;
    return {
      source: String(obj.source || 'jf').toLowerCase(),
      kind: String(obj.kind || 'movie').toLowerCase(),
      id: String(obj.id)
    };
  }

  function pad2(n) {
    return n < 10 ? '0' + n : '' + n;
  }

  function formatClock(date) {
    var d = date || new Date();
    return pad2(d.getHours()) + ':' + pad2(d.getMinutes());
  }

  function formatEndsAt(remainingSecs) {
    if (!remainingSecs || remainingSecs <= 0 || !isFinite(remainingSecs)) return '';
    var d = new Date(Date.now() + remainingSecs * 1000);
    return 'Ends ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes());
  }

  function formatEndsAtUnix(unixSecs) {
    if (!unixSecs || !isFinite(unixSecs)) return '';
    var d = new Date(unixSecs * 1000);
    return 'Ends ' + pad2(d.getHours()) + ':' + pad2(d.getMinutes());
  }

  function formatDuration(secs, forceHours) {
    if (!secs || secs < 0 || !isFinite(secs)) return forceHours ? '0:00:00' : '0:00';
    var total = Math.round(secs);
    var h = Math.floor(total / 3600);
    var m = Math.floor((total % 3600) / 60);
    var s = total % 60;
    if (h > 0 || forceHours) {
      return h + ':' + pad2(m) + ':' + pad2(s);
    }
    return m + ':' + pad2(s);
  }

  function formatMins(secs) {
    if (!secs || secs <= 0) return '';
    var m = Math.round(secs / 60);
    if (m >= 60) {
      var h = Math.floor(m / 60);
      var rm = m % 60;
      return rm > 0 ? (h + 'h ' + rm + 'm') : (h + 'h');
    }
    return m + 'm';
  }

  function initialsOf(name) {
    var s = trimStr(name);
    if (!s) return '?';
    var parts = s.split(/\s+/);
    if (parts.length >= 2) {
      return (parts[0].charAt(0) + parts[parts.length - 1].charAt(0)).toUpperCase();
    }
    return s.substring(0, 2).toUpperCase();
  }

  function scrollToRange(current, index, pitch, len, view) {
    var lo = index * pitch;
    var hi = lo + len;
    if (lo < current) return lo;
    if (hi > current + view) return Math.ceil((hi - view) / pitch) * pitch;
    return current;
  }

  function setTransform(el, val) {
    if (!el) return;
    el.style.webkitTransform = val;
    el.style.transform = val;
  }

  function releaseImages(root) {
    if (!root) return;
    var imgs = root.getElementsByTagName('img');
    for (var i = 0; i < imgs.length; i++) {
      var src = imgs[i].getAttribute('src') || '';
      if (src.indexOf('assets/') !== 0) {
        imgs[i].removeAttribute('src');
      }
    }
  }

  /* ========================================================================
     UI SOUNDS (Felt taps, same WAVs as the Pi; muted while the player is up)
     ======================================================================== */
  var SOUND_NAMES = ['cursor', 'click', 'back', 'out', 'notify', 'intro'];
  /* webos/assets/sounds/ holds copies of assets/sounds/ with the Pi's x3.5 mix gain baked in
     (Android's SoundPool cannot amplify), so Web Audio plays them at unity. */
  var SOUND_GAIN = 1.0;
  var sfx = { ctx: null, gain: null, buffers: {}, pending: {}, failed: false };

  function sfxLoad(name) {
    var xhr = new XMLHttpRequest();
    try {
      xhr.open('GET', 'assets/sounds/' + name + '.wav', true);
      xhr.responseType = 'arraybuffer';
    } catch (e) {
      return;
    }
    xhr.onreadystatechange = function () {
      if (xhr.readyState !== 4) return;
      /* status 0 with a body: webOS serves the app from file:// */
      if (!xhr.response || !(xhr.status === 0 || (xhr.status >= 200 && xhr.status < 300))) return;
      try {
        var maybe = sfx.ctx.decodeAudioData(xhr.response, function (buf) {
          sfx.buffers[name] = buf;
          if (sfx.pending[name]) {
            delete sfx.pending[name];
            uiSound(name);
          }
        }, function () {});
        if (maybe && typeof maybe.then === 'function') maybe.then(null, function () {});
      } catch (e2) {}
    };
    try { xhr.send(null); } catch (e3) {}
  }

  function sfxInit() {
    if (sfx.ctx || sfx.failed) return !!sfx.ctx;
    try {
      var Ctor = window.AudioContext || window.webkitAudioContext;
      if (!Ctor) { sfx.failed = true; return false; }
      sfx.ctx = new Ctor();
      sfx.gain = sfx.ctx.createGain();
      sfx.gain.gain.value = SOUND_GAIN;
      sfx.gain.connect(sfx.ctx.destination);
    } catch (e) {
      sfx.ctx = null;
      sfx.failed = true;
      return false;
    }
    for (var i = 0; i < SOUND_NAMES.length; i++) sfxLoad(SOUND_NAMES[i]);
    return true;
  }

  function uiSound(name) {
    if (state.layer === 'player') return;
    var P = window.EmberPlatform;
    if (P && typeof P.sound === 'function') {
      try { P.sound(name); } catch (e) {}
      return;
    }
    if (!sfxInit()) return;
    try {
      var ctx = sfx.ctx;
      if (ctx.state === 'suspended' && typeof ctx.resume === 'function') {
        var r = ctx.resume();
        if (r && typeof r.then === 'function') r.then(null, function () {});
      }
      var buf = sfx.buffers[name];
      if (!buf) {
        if (name === 'intro') sfx.pending[name] = true;
        return;
      }
      var src = ctx.createBufferSource();
      src.buffer = buf;
      src.connect(sfx.gain);
      if (src.start) src.start(0);
      else if (src.noteOn) src.noteOn(0);
    } catch (e2) {}
  }

  function showToast(msg, inPlayer) {
    if (!inPlayer) uiSound('notify');
    var target = inPlayer ? elPlayerToast : elToast;
    var other = inPlayer ? elToast : elPlayerToast;
    other.classList.add('is-hidden');
    target.textContent = msg;
    target.classList.remove('is-hidden');
    if (state.toastTimer) clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(function () {
      target.classList.add('is-hidden');
    }, 2600);
  }

  /* ========================================================================
     NETWORK HELPER (XHR)
     ======================================================================== */
  /* Every /api/ call except /api/profiles* carries the active profile (a query
     parameter, not a header: no CORS preflight, older servers ignore it). */
  function withProfileParam(path) {
    var pid = state.profiles.activeId;
    if (pid === null || pid === undefined || !state.profiles.supported) return path;
    if (path.indexOf('/api/') !== 0 || path.indexOf('/api/profiles') === 0) return path;
    var hashAt = path.indexOf('#');
    var hash = '';
    if (hashAt >= 0) {
      hash = path.substring(hashAt);
      path = path.substring(0, hashAt);
    }
    return path + (path.indexOf('?') >= 0 ? '&' : '?') + 'profile=' + encodeURIComponent(String(pid)) + hash;
  }

  /* cb(err, data, status, errorCode): status/errorCode let callers tell a 403
     wrong_pin from a 400 invalid_name; older callers ignore the extra args. */
  function apiRequest(method, path, body, timeoutMs, cb) {
    var xhr = new XMLHttpRequest();
    var sentPath = withProfileParam(path);
    var sentProfile = sentPath !== path;
    var sentProfileId = state.profiles.activeId;
    var url = state.apiBase + sentPath;
    var done = false;

    function finish(err, data, status, code) {
      if (done) return;
      done = true;
      if (cb) cb(err, data, status || 0, code || '');
    }

    try {
      xhr.open(method, url, true);
    } catch (e) {
      finish('Invalid server URL: ' + state.apiBase, null);
      return null;
    }

    xhr.timeout = timeoutMs || 15000;
    if (body !== null && body !== undefined) {
      xhr.setRequestHeader('Content-Type', 'application/json');
    }

    xhr.onreadystatechange = function () {
      if (xhr.readyState !== 4) return;
      if (xhr.status >= 200 && xhr.status < 300) {
        state.connected = true;
        if (!xhr.responseText) {
          finish(null, {});
          return;
        }
        try {
          var parsed = JSON.parse(xhr.responseText);
          finish(null, parsed);
        } catch (e) {
          finish('Invalid JSON response', null);
        }
      } else if (xhr.status === 0) {
        if (!xhr._aborted) {
          state.connected = false;
          finish('Cannot reach Ember server (' + state.apiBase + ')', null);
        }
      } else {
        var code = '';
        try {
          var errBody = JSON.parse(xhr.responseText || '{}');
          if (errBody && typeof errBody.error === 'string') code = errBody.error;
        } catch (e2) {}
        /* Only when the id sent is still active: a late reply for an old id must not
           undo a profile the user has just picked. */
        if (xhr.status === 404 && code === 'unknown_profile' && sentProfile &&
            sentProfileId === state.profiles.activeId) {
          handleUnknownProfile();
        }
        finish('Server error ' + xhr.status, null, xhr.status, code);
      }
    };

    xhr.ontimeout = function () {
      state.connected = false;
      finish('Request timed out (' + state.apiBase + ')', null);
    };

    xhr.onerror = function () {
      state.connected = false;
      finish('Network error (' + state.apiBase + ')', null);
    };

    try {
      xhr.send(body !== null && body !== undefined ? JSON.stringify(body) : null);
    } catch (e) {
      finish('Request failed', null);
    }
    return xhr;
  }

  function abortActivePageXhr() {
    if (state.activeXhr) {
      state.activeXhr._aborted = true;
      try { state.activeXhr.abort(); } catch (e) {}
      state.activeXhr = null;
    }
  }

  /* ========================================================================
     1920x1080 VIRTUAL CANVAS SCALING & CLOCK
     ======================================================================== */
  function scaleStage() {
    var vw = window.innerWidth || 1920;
    var vh = window.innerHeight || 1080;
    if (vw === 1920 && vh === 1080) {
      setTransform(elStage, 'none');
      return;
    }
    var scale = Math.min(vw / 1920, vh / 1080);
    var ox = Math.floor((vw - 1920 * scale) / 2);
    var oy = Math.floor((vh - 1080 * scale) / 2);
    setTransform(elStage, 'translate3d(' + ox + 'px, ' + oy + 'px, 0) scale(' + scale + ')');
  }

  function updateClock() {
    var t = formatClock();
    elNavClock.textContent = t;
    elOsdClock.textContent = t;
  }

  /* ========================================================================
     SHARED HTML BUILDERS (META, POSTER, LANDSCAPE, CHANNEL TILE)
     ======================================================================== */
  function sourceIconPath(src) {
    if (!src) return '';
    var s = String(src).toLowerCase();
    if (s === 'jf' || s === 'jellyfin') return 'assets/icons/src_jf.png';
    if (s === 'trex') return 'assets/icons/src_trex.png';
    return '';
  }

  function buildMetaHtml(metaText, ratings, fileinfo, source) {
    var html = '<div class="ember-meta-l1">';
    if (metaText) {
      html += '<span class="ember-meta-text">' + escapeHtml(metaText) + '</span>';
    }
    if (ratings) {
      if (ratings.imdb) {
        html += '<span class="meta-rating"><img src="assets/icons/rt_imdb.png" width="46" height="24" alt="IMDb">' + escapeHtml(ratings.imdb) + '</span>';
      }
      if (ratings.rt) {
        html += '<span class="meta-rating"><img src="assets/icons/rt_tomato.png" width="24" height="24" alt="RT">' + escapeHtml(ratings.rt) + '</span>';
      }
      if (ratings.aud) {
        html += '<span class="meta-rating"><img src="assets/icons/rt_popcorn.png" width="24" height="24" alt="Audience">' + escapeHtml(ratings.aud) + '</span>';
      }
    }
    var srcIcon = sourceIconPath(source);
    if (!fileinfo && srcIcon) {
      html += '<img class="meta-src-icon" src="' + srcIcon + '" alt="">';
    }
    html += '</div>';

    if (fileinfo) {
      html += '<div class="ember-meta-l2">';
      if (srcIcon) {
        html += '<img src="' + srcIcon + '" alt="">';
      }
      html += '<span>' + escapeHtml(fileinfo) + '</span></div>';
    }
    return html;
  }

  function buildPosterCardHtml(it, dataAttrs, fallbackRank) {
    var imgUrl = resolveUrl(it.image);
    var title = it.title || '';
    var rankVal = (it.rank !== undefined && it.rank !== null && it.rank > 0) ? it.rank : (fallbackRank || 0);
    var html = '<div class="poster-card" ' + dataAttrs + '>';
    html += '<div class="poster-art">';
    html += '<div class="poster-fallback">' + escapeHtml(title) + '</div>';
    if (imgUrl) {
      html += '<img class="poster-img" src="' + escapeHtml(imgUrl) + '" alt="" onload="if(this.previousSibling)this.previousSibling.style.display=\'none\'" onerror="this.style.display=\'none\'">';
    }
    if (rankVal > 0) {
      html += '<div class="badge-rank">#' + escapeHtml(rankVal) + '</div>';
    } else if (it.tag) {
      html += '<div class="badge-tag">' + escapeHtml(it.tag) + '</div>';
    }
    if (it.watched) {
      html += '<div class="badge-watched"><img src="assets/icons/check.png" alt=""></div>';
    }
    html += '</div>';
    html += '<div class="poster-caption">' + escapeHtml(title) + '</div>';
    html += '</div>';
    return html;
  }

  function buildLandscapeCardHtml(it, dataAttrs) {
    var imgUrl = resolveUrl(it.image);
    var title = it.title || '';
    var subText = '';
    if (it.sub) {
      subText = String(it.sub);
    } else if (it.episode && Array.isArray(it.episode) && it.episode.length >= 2) {
      subText = 'S' + it.episode[0] + ' E' + it.episode[1];
    } else if (it.year) {
      subText = String(it.year);
    }
    var pct = it.progress ? Math.max(0, Math.min(100, Math.round(it.progress * 100))) : 0;

    var html = '<div class="land-card" ' + dataAttrs + '>';
    html += '<div class="land-art">';
    html += '<div class="poster-fallback">' + escapeHtml(title) + '</div>';
    if (imgUrl) {
      html += '<img class="land-img" src="' + escapeHtml(imgUrl) + '" alt="" onload="if(this.previousSibling)this.previousSibling.style.display=\'none\'" onerror="this.style.display=\'none\'">';
    }
    if (pct > 0) {
      html += '<div class="land-prog-track"><div class="land-prog-tint"></div><div class="land-prog-fill" style="width:' + pct + '%"></div></div>';
    }
    html += '</div>';
    html += '<div class="land-cap-row">';
    html += '<div class="land-title' + (subText ? ' has-sub' : '') + '">' + escapeHtml(title) + '</div>';
    if (subText) {
      html += '<div class="land-sub">' + escapeHtml(subText) + '</div>';
    }
    html += '</div>';
    html += '</div>';
    return html;
  }

  function buildLiveChanTileHtml(ch, dataAttrs) {
    var logo = resolveUrl(ch.icon);
    var nowTitle = ch.now && ch.now.title ? ch.now.title : (typeof ch.now === 'string' ? ch.now : '');
    var caption = nowTitle ? nowTitle : (ch.name || '');
    var numStr = (ch.num !== undefined && ch.num !== null && ch.num !== 0) ? String(ch.num) : '';

    var html = '<div class="live-chan-card" ' + dataAttrs + '>';
    html += '<div class="live-chan-box">';
    if (numStr) {
      html += '<div class="live-chan-num">' + escapeHtml(numStr) + '</div>';
    }
    html += '<div class="live-chan-dot"></div>';
    html += '<div class="live-chan-fallback">' + escapeHtml(ch.name || '') + '</div>';
    if (logo) {
      html += '<img class="live-chan-picon" src="' + escapeHtml(logo) + '" alt="" onload="if(this.previousSibling)this.previousSibling.style.display=\'none\'" onerror="this.style.display=\'none\'">';
    }
    html += '</div>';
    html += '<div class="live-chan-cap">' + escapeHtml(caption) + '</div>';
    html += '</div>';
    return html;
  }

  /* ========================================================================
     SPOTLIGHT AUTO-CYCLE
     ======================================================================== */
  function stopSpotTimer() {
    if (state.spotTimer) {
      clearInterval(state.spotTimer);
      state.spotTimer = null;
    }
  }

  function resetSpotTimer() {
    stopSpotTimer();
    if (state.page !== 'home' || state.layer !== 'page' || state.home.zone !== 'spot') return;
    var spots = state.home.data && state.home.data.spotlight;
    if (!spots || spots.length <= 1) return;
    state.spotTimer = setInterval(function () {
      if (state.page !== 'home' || state.layer !== 'page' || state.home.zone !== 'spot') {
        stopSpotTimer();
        return;
      }
      var list = state.home.data && state.home.data.spotlight;
      if (!list || list.length <= 1) return;
      state.home.spotIndex = (state.home.spotIndex + 1) % list.length;
      updateSpotlightDom();
    }, SPOT_CYCLE_MS);
  }

  /* ========================================================================
     PAGE SWITCHING & DATA LOADING
     ======================================================================== */
  function switchPage(pageName, forceReload) {
    if (state.page === pageName && !forceReload && elPageRoot.innerHTML !== '') {
      state.layer = 'page';
      updateFocus();
      return;
    }
    stopSpotTimer();
    abortActivePageXhr();
    releaseImages(elPageRoot);
    state.page = pageName;
    state.layer = 'page';
    state.navIndex = NAV_PAGES.indexOf(pageName);
    if (state.navIndex < 0) state.navIndex = 0;

    if (pageName === 'home') {
      loadHome(forceReload || state.dirtyHome);
    } else if (pageName === 'jellyfin') {
      loadJellyfin(false);
    } else if (pageName === 'trex') {
      loadTrex(false);
    } else if (pageName === 'live') {
      loadLive(forceReload);
    }
    updateNavDom();
  }

  /* ---- HOME ---- */
  function homeRowHeight(ri) {
    var rows = state.home.data && state.home.data.rows;
    if (!rows || !rows[ri]) return 375;
    return rows[ri].kind === 'landscape' ? 283 : 375;
  }

  function homeRowTop(ri) {
    var y = 0;
    for (var i = 0; i < ri; i++) {
      y += homeRowHeight(i) + 28;
    }
    return y;
  }

  function loadHome(force) {
    if (state.home.data && !force) {
      renderHome();
      return;
    }
    state.dirtyHome = false;
    state.home.loading = true;
    state.home.error = null;
    renderLoading(!state.home.data);
    state.activeXhr = apiRequest('GET', '/api/home', null, 15000, function (err, data) {
      state.home.loading = false;
      if (state.page !== 'home') return;
      if (err) {
        state.home.error = err;
        renderError('Could not load Home', err + ' — Press Up then Settings to configure Server URL.');
        return;
      }
      state.home.data = {
        spotlight: (data && data.spotlight) ? data.spotlight : [],
        rows: (data && data.rows) ? data.rows.filter(function (r) { return r && r.items && r.items.length > 0; }) : []
      };
      if (state.home.spotIndex >= state.home.data.spotlight.length) {
        state.home.spotIndex = 0;
      }
      if (state.home.data.spotlight.length === 0) {
        state.home.zone = 'rows';
      } else if (!state.home.zone) {
        state.home.zone = 'spot';
      }
      state.home.rowCols = [];
      state.home.rowScrolls = [];
      for (var i = 0; i < state.home.data.rows.length; i++) {
        state.home.rowCols.push(0);
        state.home.rowScrolls.push(0);
      }
      if (state.home.rowIndex >= state.home.data.rows.length) {
        state.home.rowIndex = 0;
      }
      renderHome();
    });
  }

  function renderHome() {
    var d = state.home.data;
    if (!d || (d.spotlight.length === 0 && d.rows.length === 0)) {
      renderError('Your library is syncing…', 'No spotlight items or rows yet. Open Settings to refresh.');
      return;
    }
    var hasSpot = d.spotlight.length > 0;
    var html = '<div class="home-screen' + (hasSpot ? '' : ' no-spot') + '" id="home-screen">';

    if (hasSpot) {
      html += '<div class="spot-bg-wrap"><img class="spot-bg-img" id="spot-bg-img" src="" alt=""></div>';
      html += '<div class="spot-seam"></div>';
      html += '<div class="spot-scrim-l"></div><div class="spot-scrim-b"></div><div class="spot-dim"></div><div class="spot-scrim-t"></div>';
      html += '<div class="spot-group" id="spot-group">';
      html += '<div class="spot-content" id="spot-content" data-click="spot">';
      html += '<div class="spot-kicker">SPOTLIGHT</div>';
      html += '<div class="spot-logo-box" id="spot-logo-box"></div>';
      html += '<div class="spot-title-fallback is-hidden" id="spot-title-fallback"></div>';
      html += '<div class="spot-meta-wrap" id="spot-meta-wrap"></div>';
      html += '<div class="spot-plot" id="spot-plot"></div>';
      html += '<div class="spot-hint"><img src="assets/icons/key_ok.png" alt=""><span>Details &amp; play</span></div>';
      html += '</div>';
      html += '<div class="spot-dots" id="spot-dots">';
      for (var s = 0; s < d.spotlight.length; s++) {
        html += '<div class="spot-dot" data-spot-dot="' + s + '"></div>';
      }
      html += '</div>';
      html += '</div>';
    }

    html += '<div class="home-rows-clip" id="home-rows-clip"><div class="home-rows-track" id="home-rows-track">';
    for (var ri = 0; ri < d.rows.length; ri++) {
      var row = d.rows[ri];
      var isLand = row.kind === 'landscape';
      html += '<div class="home-row" data-row-idx="' + ri + '" data-row-kind="' + (isLand ? 'landscape' : 'poster') + '">';
      html += '<div class="row-header">' + escapeHtml(row.title) + '</div>';
      html += '<div class="row-strip-wrap"><div class="row-strip" id="home-strip-' + ri + '">';
      for (var ci = 0; ci < row.items.length; ci++) {
        var attrs = 'data-home-row="' + ri + '" data-home-col="' + ci + '"';
        html += isLand ? buildLandscapeCardHtml(row.items[ci], attrs) : buildPosterCardHtml(row.items[ci], attrs, 0);
      }
      html += '</div></div>';
      html += '<div class="row-right-fade is-hidden" id="home-fade-' + ri + '"></div>';
      html += '</div>';
    }
    html += '</div></div></div>';

    elPageRoot.innerHTML = html;
    if (hasSpot) {
      updateSpotlightDom();
    }
    updateFocus();
    resetSpotTimer();
  }

  function updateSpotlightDom() {
    var d = state.home.data;
    if (!d || !d.spotlight || d.spotlight.length === 0) return;
    var spot = d.spotlight[state.home.spotIndex] || d.spotlight[0];
    var bgEl = document.getElementById('spot-bg-img');
    var logoBox = document.getElementById('spot-logo-box');
    var titleFb = document.getElementById('spot-title-fallback');
    var metaWrap = document.getElementById('spot-meta-wrap');
    var plotEl = document.getElementById('spot-plot');
    var dotsEl = document.getElementById('spot-dots');

    if (bgEl) {
      var bgUrl = resolveUrl(spot.backdrop);
      if (bgUrl) {
        bgEl.style.display = 'block';
        bgEl.src = bgUrl;
      } else {
        bgEl.style.display = 'none';
        bgEl.removeAttribute('src');
      }
    }
    if (logoBox && titleFb) {
      var logoUrl = resolveUrl(spot.logo);
      logoBox.innerHTML = '';
      if (logoUrl) {
        titleFb.classList.add('is-hidden');
        logoBox.classList.remove('is-hidden');
        var lImg = document.createElement('img');
        lImg.className = 'spot-logo-img';
        lImg.alt = spot.title || '';
        lImg.onerror = function () {
          logoBox.classList.add('is-hidden');
          titleFb.textContent = spot.title || '';
          titleFb.classList.remove('is-hidden');
        };
        lImg.src = logoUrl;
        logoBox.appendChild(lImg);
      } else {
        logoBox.classList.add('is-hidden');
        titleFb.textContent = spot.title || '';
        titleFb.classList.remove('is-hidden');
      }
    }
    if (metaWrap) {
      metaWrap.innerHTML = buildMetaHtml(spot.meta, spot.ratings, spot.fileinfo, spot.source || (spot.item && spot.item.source));
    }
    if (plotEl) {
      plotEl.textContent = spot.plot || '';
    }
    if (dotsEl) {
      var dots = dotsEl.children;
      for (var i = 0; i < dots.length; i++) {
        if (i === state.home.spotIndex) dots[i].classList.add('is-active');
        else dots[i].classList.remove('is-active');
      }
    }
  }

  /* ---- JELLYFIN ---- */
  function loadJellyfin(append) {
    var jf = state.jf;
    if (append) {
      if (jf.loadingMore || jf.items.length >= jf.total) return;
      jf.loadingMore = true;
    } else {
      abortActivePageXhr();
      jf.loading = true;
      jf.error = null;
      jf.items = [];
      jf.total = 0;
      jf.gridIdx = 0;
      jf.topRow = 0;
      renderJellyfinShell();
    }
    var offset = append ? jf.items.length : 0;
    var url = '/api/jellyfin?kind=' + encodeURIComponent(jf.kind) +
      '&sort=date_added&offset=' + offset + '&limit=' + PAGE_LIMIT;

    var req = apiRequest('GET', url, null, 15000, function (err, data) {
      if (append) jf.loadingMore = false;
      else jf.loading = false;
      if (state.page !== 'jellyfin') return;
      if (err) {
        if (!append) {
          jf.error = err;
          renderJellyfinBody();
        }
        return;
      }
      var list = (data && data.items) ? data.items : [];
      jf.total = (data && typeof data.total === 'number') ? data.total : (offset + list.length);
      if (append) {
        var prevLen = jf.items.length;
        for (var i = 0; i < list.length; i++) jf.items.push(list[i]);
        appendWallRows('jf-wall-track', jf.items, prevLen, 'data-jf-idx');
      } else {
        jf.items = list;
        if (jf.items.length === 0) jf.zone = 'header';
        renderJellyfinBody();
      }
      var capEl = document.getElementById('jf-caption');
      if (capEl) {
        var noun = jf.kind === 'movie' ? (jf.total === 1 ? 'movie' : 'movies') : (jf.total === 1 ? 'show' : 'shows');
        capEl.textContent = 'Newest added first · ' + formatCount(jf.total) + ' ' + noun;
      }
      updateFocus();
    });
    if (!append) state.activeXhr = req;
  }

  function renderJellyfinShell() {
    var jf = state.jf;
    var html = '<div class="full-screen">';
    html += '<div class="jf-header">';
    html += '<div class="seg-tabs">';
    html += '<div class="seg-tab seg-tab-movies' + (jf.kind === 'movie' ? ' is-selected' : '') + '" data-jf-hdr="0">Movies</div>';
    html += '<div class="seg-tab seg-tab-shows' + (jf.kind === 'show' ? ' is-selected' : '') + '" data-jf-hdr="1">Shows</div>';
    html += '</div>';
    html += '<div class="jf-caption" id="jf-caption"></div>';
    html += '</div>';
    html += '<div class="jf-wall-vp" id="jf-wall-vp"><div class="wall-track" id="jf-wall-track"></div></div>';
    html += '<div class="wall-bottom-fade is-hidden" id="jf-bottom-fade"></div>';
    html += '</div>';
    elPageRoot.innerHTML = html;
    renderJellyfinBody();
    updateFocus();
  }

  function renderJellyfinBody() {
    var jf = state.jf;
    var track = document.getElementById('jf-wall-track');
    if (!track) return;
    if (jf.loading) {
      track.innerHTML = buildLoaderHtml(false);
      return;
    }
    if (jf.error) {
      track.innerHTML = '<div class="center-msg"><div class="center-msg-title">Could not load Jellyfin</div><div class="center-msg-sub">' + escapeHtml(jf.error) + '</div></div>';
      return;
    }
    if (jf.items.length === 0) {
      track.innerHTML = '<div class="center-msg"><div class="center-msg-title">No items found</div></div>';
      return;
    }
    track.innerHTML = buildWallRowsHtml(jf.items, 0, 'data-jf-idx');
  }

  function buildWallRowsHtml(items, startIdx, attrName) {
    var html = '';
    for (var i = startIdx; i < items.length; i += WALL_COLS) {
      html += '<div class="wall-row">';
      var end = Math.min(i + WALL_COLS, items.length);
      for (var j = i; j < end; j++) {
        html += buildPosterCardHtml(items[j], attrName + '="' + j + '"', 0);
      }
      html += '</div>';
    }
    return html;
  }

  function appendWallRows(trackId, items, prevLen, attrName) {
    var track = document.getElementById(trackId);
    if (!track) return;
    if (prevLen % WALL_COLS !== 0) {
      track.innerHTML = buildWallRowsHtml(items, 0, attrName);
      return;
    }
    var frag = document.createElement('div');
    frag.innerHTML = buildWallRowsHtml(items, prevLen, attrName);
    while (frag.firstChild) {
      track.appendChild(frag.firstChild);
    }
  }

  /* ---- TREX VOD ---- */
  function isTrexFiltered() {
    var t = state.trex;
    return !!(t.text || t.categoryId || t.year);
  }

  function loadTrex(appendSearch) {
    if (isTrexFiltered()) {
      loadTrexSearch(appendSearch);
    } else {
      loadTrexBrowse();
    }
  }

  function loadTrexBrowse() {
    var t = state.trex;
    abortActivePageXhr();
    t.loading = true;
    t.error = null;
    t.browse = null;
    t.browseRow = 0;
    t.browseCols = [0, 0];
    t.browseScrolls = [0, 0];
    renderTrexShell();
    state.activeXhr = apiRequest('GET', '/api/trex/browse?kind=' + encodeURIComponent(t.kind), null, 15000, function (err, data) {
      t.loading = false;
      if (state.page !== 'trex') return;
      if (err) {
        t.error = err;
        renderTrexBody();
        return;
      }
      t.browse = {
        newItems: (data && data['new']) ? data['new'] : [],
        trending: (data && data.trending) ? data.trending : [],
        categories: (data && data.categories) ? data.categories : [],
        years: (data && data.years) ? data.years : []
      };
      if (t.zone === 'grid') t.zone = 'browse';
      if (getTrexBrowseRows().length === 0) t.zone = 'header';
      renderTrexBody();
      updateFocus();
    });
  }

  function loadTrexSearch(append) {
    var t = state.trex;
    if (append) {
      if (t.loadingMore || t.searchItems.length >= t.searchTotal) return;
      t.loadingMore = true;
    } else {
      abortActivePageXhr();
      t.loading = true;
      t.error = null;
      t.searchItems = [];
      t.searchTotal = 0;
      t.gridIdx = 0;
      t.topRow = 0;
      renderTrexShell();
    }
    var offset = append ? t.searchItems.length : 0;
    var url = '/api/trex/search?kind=' + encodeURIComponent(t.kind) +
      '&text=' + encodeURIComponent(t.text) +
      '&category=' + encodeURIComponent(t.categoryId) +
      '&year=' + encodeURIComponent(t.year) +
      '&sort=added&offset=' + offset + '&limit=' + PAGE_LIMIT;

    var req = apiRequest('GET', url, null, 15000, function (err, data) {
      if (append) t.loadingMore = false;
      else t.loading = false;
      if (state.page !== 'trex') return;
      if (err) {
        if (!append) {
          t.error = err;
          renderTrexBody();
        }
        return;
      }
      var list = (data && data.items) ? data.items : [];
      t.searchTotal = (data && typeof data.total === 'number') ? data.total : (offset + list.length);
      if (append) {
        var prevLen = t.searchItems.length;
        for (var i = 0; i < list.length; i++) t.searchItems.push(list[i]);
        appendWallRows('trex-wall-track', t.searchItems, prevLen, 'data-trex-idx');
      } else {
        t.searchItems = list;
        if (t.searchItems.length > 0) t.zone = 'grid';
        else t.zone = 'header';
        renderTrexBody();
      }
      var stEl = document.getElementById('trex-results-status');
      if (stEl) {
        var word = t.searchTotal === 1 ? 'result' : 'results';
        stEl.textContent = formatCount(t.searchTotal) + ' ' + word + '   ·   Press Back to clear';
      }
      updateFocus();
    });
    if (!append) state.activeXhr = req;
  }

  function renderTrexShell() {
    var t = state.trex;
    var searchPlaceholder = t.kind === 'movie' ? 'Search movies' : 'Search shows';
    var searchText = t.text ? t.text : searchPlaceholder;
    var catLabel = t.categoryName ? t.categoryName : 'Category';
    var yearLabel = t.year ? String(t.year) : 'Year';

    var html = '<div class="full-screen">';
    html += '<div class="trex-header">';
    html += '<div class="seg-tabs">';
    html += '<div class="seg-tab seg-tab-movies' + (t.kind === 'movie' ? ' is-selected' : '') + '" data-trex-hdr="0">Movies</div>';
    html += '<div class="seg-tab seg-tab-shows' + (t.kind === 'show' ? ' is-selected' : '') + '" data-trex-hdr="1">Shows</div>';
    html += '</div>';

    html += '<div class="trex-search' + (t.text ? ' has-query' : '') + '" data-trex-hdr="2">';
    html += '<img src="assets/icons/search.png" alt="">';
    html += '<span class="trex-search-text">' + escapeHtml(searchText) + '</span>';
    html += '</div>';

    html += '<div class="trex-drop trex-drop-cat' + (t.categoryId ? ' has-value' : '') + (t.openPicker === 'category' ? ' is-picker-open' : '') + '" id="trex-drop-cat" data-trex-hdr="3">';
    html += '<span class="trex-drop-label">' + escapeHtml(catLabel) + '</span>';
    html += '<img class="trex-drop-chev" src="assets/icons/chevron.png" alt="">';
    html += '</div>';

    html += '<div class="trex-drop trex-drop-year' + (t.year ? ' has-value' : '') + (t.openPicker === 'year' ? ' is-picker-open' : '') + '" id="trex-drop-year" data-trex-hdr="4">';
    html += '<span class="trex-drop-label">' + escapeHtml(yearLabel) + '</span>';
    html += '<img class="trex-drop-chev" src="assets/icons/chevron.png" alt="">';
    html += '</div>';
    html += '</div>';

    html += '<div id="trex-body"></div>';
    html += '</div>';
    elPageRoot.innerHTML = html;
    renderTrexBody();
    updateFocus();
  }

  function renderTrexBody() {
    var t = state.trex;
    var body = document.getElementById('trex-body');
    if (!body) return;
    if (t.loading) {
      body.innerHTML = buildLoaderHtml(false);
      return;
    }
    if (t.error) {
      body.innerHTML = '<div class="center-msg"><div class="center-msg-title">Could not load Trex</div><div class="center-msg-sub">' + escapeHtml(t.error) + '</div></div>';
      return;
    }
    if (isTrexFiltered()) {
      var word = t.searchTotal === 1 ? 'result' : 'results';
      var statusText = formatCount(t.searchTotal) + ' ' + word + '   ·   Press Back to clear';
      var rHtml = '<div class="trex-results-status" id="trex-results-status">' + escapeHtml(statusText) + '</div>';
      if (t.searchItems.length === 0) {
        rHtml += '<div class="trex-results-vp"><div class="center-msg"><div class="center-msg-title">No matching titles</div><div class="center-msg-sub">Press Back to clear search &amp; filters.</div></div></div>';
      } else {
        rHtml += '<div class="trex-results-vp"><div class="wall-track" id="trex-wall-track">' + buildWallRowsHtml(t.searchItems, 0, 'data-trex-idx') + '</div></div>';
        rHtml += '<div class="wall-bottom-fade is-trex-results is-hidden" id="trex-bottom-fade"></div>';
      }
      body.innerHTML = rHtml;
      return;
    }

    var b = t.browse;
    if (!b || (b.newItems.length === 0 && b.trending.length === 0)) {
      body.innerHTML = '<div class="center-msg"><div class="center-msg-title">No Trex items yet</div></div>';
      return;
    }
    var rows = [];
    if (b.newItems.length > 0) {
      rows.push({ title: 'New releases', sub: '', items: b.newItems, ranked: false });
    }
    if (b.trending.length > 0) {
      rows.push({ title: 'Trending this week', sub: 'Trakt most-watched, available on Trex', items: b.trending, ranked: true });
    }

    var html = '';
    for (var ri = 0; ri < rows.length; ri++) {
      var r = rows[ri];
      html += '<div class="trex-browse-title row-' + ri + '">';
      html += '<span class="trex-browse-heading">' + escapeHtml(r.title) + '</span>';
      if (r.sub) {
        html += '<span class="trex-browse-sub">' + escapeHtml(r.sub) + '</span>';
      }
      html += '</div>';
      html += '<div class="trex-strip-clip row-' + ri + '"><div class="row-strip" id="trex-strip-' + ri + '">';
      for (var ci = 0; ci < r.items.length; ci++) {
        var fbRank = r.ranked ? (ci + 1) : 0;
        html += buildPosterCardHtml(r.items[ci], 'data-trex-brow="' + ri + '" data-trex-bcol="' + ci + '"', fbRank);
      }
      html += '</div><div class="row-right-fade is-hidden" id="trex-fade-' + ri + '"></div></div>';
    }
    body.innerHTML = html;
  }

  function getTrexBrowseRows() {
    var b = state.trex.browse;
    if (!b) return [];
    var rows = [];
    if (b.newItems.length > 0) rows.push(b.newItems);
    if (b.trending.length > 0) rows.push(b.trending);
    return rows;
  }

  /* ---- LIVE TV & LIVE GROUP ---- */
  function loadLive(force) {
    var lv = state.live;
    if (lv.groupView && !force) {
      renderLiveGroup();
      return;
    }
    if (lv.data && !force) {
      renderLiveMain();
      return;
    }
    abortActivePageXhr();
    lv.loading = true;
    lv.error = null;
    lv.groupView = null;
    renderLoading(false);
    state.activeXhr = apiRequest('GET', '/api/live', null, 15000, function (err, data) {
      lv.loading = false;
      if (state.page !== 'live') return;
      if (err) {
        lv.error = err;
        renderError('Could not load Live TV', err);
        return;
      }
      lv.data = {
        favourites: (data && data.favourites) ? data.favourites : [],
        groups: (data && data.groups) ? data.groups : [],
        epgSynced: !!(data && data.epg_synced)
      };
      lv.zone = lv.data.favourites.length > 0 ? 'fav' : 'groups';
      lv.favIdx = 0;
      lv.favScroll = 0;
      lv.groupIdx = 0;
      lv.groupTopRow = 0;
      renderLiveMain();
    });
  }

  function renderLiveMain() {
    var d = state.live.data;
    if (!d || (d.favourites.length === 0 && d.groups.length === 0)) {
      renderError('No Live TV channels', 'Refresh library from Settings or check your provider config.');
      return;
    }
    var hasFav = d.favourites.length > 0;
    var html = '<div class="full-screen">';

    if (hasFav) {
      html += '<div class="live-heading live-heading-fav"><span class="live-heading-title">Favourites</span></div>';
      html += '<div class="live-fav-clip"><div class="live-fav-strip" id="live-fav-strip">';
      for (var fi = 0; fi < d.favourites.length; fi++) {
        html += buildLiveChanTileHtml(d.favourites[fi], 'data-live-fav="' + fi + '"');
      }
      html += '</div><div class="row-right-fade is-hidden" id="live-fav-fade"></div></div>';
    }

    if (d.groups.length > 0) {
      html += '<div class="live-heading live-heading-cat' + (hasFav ? '' : ' no-fav') + '"><span class="live-heading-title">Categories</span></div>';
      html += '<div class="live-cat-clip' + (hasFav ? '' : ' no-fav') + '"><div class="live-cat-track" id="live-cat-track">';
      for (var i = 0; i < d.groups.length; i += LIVE_CAT_COLS) {
        html += '<div class="live-cat-row">';
        var end = Math.min(i + LIVE_CAT_COLS, d.groups.length);
        for (var j = i; j < end; j++) {
          var g = d.groups[j];
          var tone = LIVE_TONES[j % LIVE_TONES.length];
          var bgStyle = 'background: linear-gradient(135deg, ' + tone + ' 0%, #151517 100%);';
          html += '<div class="cat-card" style="' + bgStyle + '" data-live-grp="' + j + '">';
          if (g.logos && g.logos.length > 0) {
            html += '<div class="cat-card-logos">';
            var shownLogos = 0;
            for (var li = 0; li < g.logos.length && shownLogos < 2; li++) {
              if (!g.logos[li]) continue;
              html += '<img src="' + escapeHtml(resolveUrl(g.logos[li])) + '" alt="" onerror="this.style.display=\'none\'">';
              shownLogos++;
            }
            html += '</div>';
          }
          html += '<div class="cat-card-name">' + escapeHtml(g.name || 'Group') + '</div>';
          html += '<div class="cat-card-count">' + escapeHtml(String(g.count || 0)) + ' channels</div>';
          html += '</div>';
        }
        html += '</div>';
      }
      html += '</div></div>';
    }

    html += '</div>';
    elPageRoot.innerHTML = html;
    updateFocus();
  }

  function openLiveGroup(groupObj) {
    var lv = state.live;
    abortActivePageXhr();
    renderLoading(false);
    state.activeXhr = apiRequest('GET', '/api/live/group/' + encodeURIComponent(groupObj.id), null, 15000, function (err, data) {
      if (state.page !== 'live') return;
      if (err) {
        showToast('Failed to load category');
        renderLiveMain();
        return;
      }
      lv.groupView = {
        id: data.id || groupObj.id,
        name: data.name || groupObj.name,
        channels: (data && data.channels) ? data.channels : []
      };
      lv.zone = 'channels';
      lv.chanIdx = 0;
      lv.chanTopRow = 0;
      renderLiveGroup();
    });
  }

  function renderLiveGroup() {
    var gv = state.live.groupView;
    if (!gv) { renderLiveMain(); return; }
    var html = '<div class="full-screen">';
    html += '<div class="live-heading live-heading-fav">';
    html += '<span class="live-heading-title">' + escapeHtml(gv.name) + '</span>';
    html += '<span class="live-heading-count">' + escapeHtml(String(gv.channels.length)) + ' channels</span>';
    html += '</div>';
    if (gv.channels.length === 0) {
      html += '<div class="center-msg"><div class="center-msg-title">No channels in this category</div></div>';
    } else {
      html += '<div class="live-group-clip"><div class="live-group-track" id="live-group-track">';
      for (var i = 0; i < gv.channels.length; i += LIVE_GROUP_COLS) {
        html += '<div class="live-group-row">';
        var end = Math.min(i + LIVE_GROUP_COLS, gv.channels.length);
        for (var j = i; j < end; j++) {
          html += buildLiveChanTileHtml(gv.channels[j], 'data-live-ch="' + j + '"');
        }
        html += '</div>';
      }
      html += '</div></div>';
    }
    html += '</div>';
    elPageRoot.innerHTML = html;
    updateFocus();
  }

  function buildLoaderHtml(withLogo) {
    var html = '<div class="ember-loader">';
    if (withLogo) {
      html += '<img class="ember-loader-logo" src="assets/icons/ember_logo.png" alt="">';
    }
    html += '<div class="ember-dots"><span class="ember-dot d1"></span><span class="ember-dot d2"></span><span class="ember-dot d3"></span></div>';
    html += '</div>';
    return html;
  }

  function renderLoading(withLogo) {
    elPageRoot.innerHTML = buildLoaderHtml(!!withLogo);
  }

  function renderError(title, sub) {
    elPageRoot.innerHTML = '<div class="center-msg"><div class="center-msg-title">' + escapeHtml(title) + '</div><div class="center-msg-sub">' + escapeHtml(sub || '') + '</div></div>';
  }

  /* ========================================================================
     6. INFO OVERLAY SCREEN (info.rs 1:1)
     ======================================================================== */
  function isInfoShow(d) {
    if (!d) return false;
    var k = d.item && d.item.kind ? String(d.item.kind).toLowerCase() : '';
    return k === 'show' || (d.seasons && d.seasons.length > 0);
  }

  function openInfo(itemRaw) {
    var item = normItem(itemRaw);
    if (!item) return;
    stopSpotTimer();
    var inf = state.info;
    inf.returnLayer = state.layer === 'info' ? inf.returnLayer : 'page';
    inf.item = item;
    inf.data = null;
    inf.loading = true;
    inf.error = null;
    inf.zone = 'actions';
    inf.actionIdx = 0;
    inf.lastActionIdx = 0;
    inf.actions = [];
    inf.seasonIdx = 0;
    inf.episodes = [];
    inf.episodeIdx = 0;
    inf.epScroll = 0;
    inf.castActive = false;

    state.layer = 'info';
    elInfoOverlay.classList.remove('is-hidden');
    elInfoOverlay.innerHTML = buildLoaderHtml(false);
    updateFocus();

    var path = '/api/info/' + encodeURIComponent(item.source) + '/' + encodeURIComponent(item.kind) + '/' + encodeURIComponent(item.id);
    apiRequest('GET', path, null, 15000, function (err, data) {
      if (state.layer !== 'info' || !inf.item || inf.item.id !== item.id) return;
      inf.loading = false;
      if (err) {
        inf.error = err;
        elInfoOverlay.innerHTML = '<div class="center-msg"><div class="center-msg-title">Could not load details</div><div class="center-msg-sub">' + escapeHtml(err) + ' · Press Back</div></div>';
        return;
      }
      inf.data = data;
      inf.episodes = (data && data.episodes) ? data.episodes : [];
      if (data && data.seasons && data.seasons.length > 0 && inf.episodes.length > 0) {
        var firstEpSeason = inf.episodes[0].season;
        for (var si = 0; si < data.seasons.length; si++) {
          var sNum = typeof data.seasons[si] === 'object' ? (data.seasons[si].season || data.seasons[si].number) : data.seasons[si];
          if (sNum === firstEpSeason) { inf.seasonIdx = si; break; }
        }
      }
      rebuildInfoActions();
      renderInfo();
    });
  }

  function closeInfo() {
    releaseImages(elInfoOverlay);
    elInfoOverlay.innerHTML = '';
    elInfoOverlay.classList.add('is-hidden');
    state.layer = state.info.returnLayer || 'page';
    state.info.data = null;
    if (state.page === 'home' && state.dirtyHome) {
      loadHome(true);
    } else {
      updateFocus();
      if (state.page === 'home') resetSpotTimer();
    }
  }

  function rebuildInfoActions() {
    var d = state.info.data;
    if (!d) { state.info.actions = []; return; }
    var show = isInfoShow(d);
    var list = [];
    var playLabel = d.play_label || (d.resume_secs > 10 ? 'Resume' : 'Play');
    list.push({ id: 'play', label: playLabel, icon: 'assets/icons/play.png' });
    list.push({ id: 'watched', label: d.watched ? 'Mark unwatched' : 'Mark watched' });
    if (show && d.cast && d.cast.length > 0) {
      list.push({ id: 'cast', label: 'Cast' });
    }
    list.push({ id: 'mylist', label: d.in_my_list ? 'In My List' : 'Add to My List' });
    state.info.actions = list;
    if (state.info.actionIdx >= list.length) state.info.actionIdx = 0;
    if (state.info.lastActionIdx >= list.length) state.info.lastActionIdx = 0;
  }

  function buildInfoMetaLine(d) {
    if (d.meta) {
      var m = String(d.meta);
      if (!isInfoShow(d) && d.runtime_mins > 0 && m.indexOf('Ends ') < 0) {
        var remSecs = Math.max(0, d.runtime_mins * 60 - (d.resume_secs || 0));
        var ends = formatEndsAt(remSecs);
        if (ends) m += ' · ' + ends;
      }
      return m;
    }
    var parts = [];
    if (d.year) parts.push(String(d.year));
    if (d.runtime_mins > 0) {
      parts.push(formatMins(d.runtime_mins * 60));
    }
    if (d.genres) {
      parts.push(Array.isArray(d.genres) ? d.genres.join(', ') : String(d.genres));
    }
    if (!isInfoShow(d) && d.runtime_mins > 0) {
      var rSecs = Math.max(0, d.runtime_mins * 60 - (d.resume_secs || 0));
      var eStr = formatEndsAt(rSecs);
      if (eStr) parts.push(eStr);
    }
    return parts.join(' · ');
  }

  function renderInfo() {
    var inf = state.info;
    var d = inf.data;
    if (!d) return;

    var show = isInfoShow(d);
    var hasBg = !!d.backdrop;
    var bgUrl = resolveUrl(d.backdrop);
    var posterUrl = resolveUrl(d.poster);
    var logoUrl = resolveUrl(d.logo);
    var metaLine = buildInfoMetaLine(d);
    var src = (d.item && d.item.source) || (inf.item && inf.item.source);

    var html = '';
    if (hasBg && bgUrl) {
      html += '<div class="info-bg-wrap"><img class="info-bg-img" src="' + escapeHtml(bgUrl) + '" alt="" onerror="this.style.display=\'none\'"></div>';
      html += '<div class="info-scrim-l"></div>';
    }
    html += '<div class="info-scrim-b"></div>';
    if (!hasBg && posterUrl) {
      html += '<div class="info-fallback-poster' + (show ? ' is-show' : '') + '"><img src="' + escapeHtml(posterUrl) + '" alt="" onerror="this.parentNode.style.display=\'none\'"></div>';
    }

    html += '<div class="info-body">';
    html += '<div class="info-logo-box' + (logoUrl ? '' : ' is-hidden') + '" id="info-logo-box"></div>';
    html += '<div class="info-title-fallback' + (logoUrl ? ' is-hidden' : '') + '" id="info-title-fallback">' + escapeHtml(d.title || '') + '</div>';
    html += '<div class="info-meta-wrap">' + buildMetaHtml(metaLine, d.ratings, d.fileinfo, src) + '</div>';
    if (d.plot) {
      html += '<div class="info-plot">' + escapeHtml(d.plot) + '</div>';
    }

    html += '<div class="info-actions" id="info-actions">';
    for (var ai = 0; ai < inf.actions.length; ai++) {
      var act = inf.actions[ai];
      html += '<div class="info-btn" data-info-act="' + ai + '">';
      if (act.icon) html += '<img src="' + act.icon + '" alt="">';
      html += escapeHtml(act.label) + '</div>';
    }
    html += '</div>';

    if (show) {
      html += '<div class="info-show-layer' + (inf.castActive ? ' is-faded' : '') + '" id="info-show-layer"></div>';
    }
    if (d.cast && d.cast.length > 0) {
      var castFaded = show && !inf.castActive;
      html += '<div class="info-cast-layer' + (castFaded ? ' is-faded' : '') + '" id="info-cast-layer">' + buildInfoCastHtml(d, !hasBg && !!posterUrl) + '</div>';
    }
    html += '</div>';

    elInfoOverlay.innerHTML = html;

    if (logoUrl) {
      var iLogoBox = document.getElementById('info-logo-box');
      var iTitleFb = document.getElementById('info-title-fallback');
      if (iLogoBox) {
        var iImg = document.createElement('img');
        iImg.className = 'info-logo-img';
        iImg.alt = d.title || '';
        iImg.onerror = function () {
          iLogoBox.classList.add('is-hidden');
          if (iTitleFb) iTitleFb.classList.remove('is-hidden');
        };
        iImg.src = logoUrl;
        iLogoBox.appendChild(iImg);
      }
    }

    if (show) {
      renderInfoSeasonsEpisodes();
    }
    updateFocus();
  }

  function buildInfoCastHtml(d, hasRightPoster) {
    var html = '';
    if (d.crew) {
      html += '<div class="info-crew-line">' + escapeHtml(d.crew) + '</div>';
    }
    var maxCast = hasRightPoster ? 6 : 9;
    var lim = Math.min(maxCast, d.cast.length);
    html += '<div class="cast-row">';
    for (var ci = 0; ci < lim; ci++) {
      var p = d.cast[ci];
      var pImg = resolveUrl(p.image || p.photo || p.thumb);
      html += '<div class="cast-card">';
      html += '<div class="cast-disc">';
      if (pImg) {
        html += '<img src="' + escapeHtml(pImg) + '" alt="" onerror="this.style.display=\'none\'">';
      } else {
        html += '<div class="cast-initials">' + escapeHtml(initialsOf(p.name)) + '</div>';
      }
      html += '</div>';
      html += '<div class="cast-name">' + escapeHtml(p.name || '') + '</div>';
      html += '<div class="cast-role">' + escapeHtml(p.role || p.character || '') + '</div>';
      html += '</div>';
    }
    html += '</div>';
    return html;
  }

  function renderInfoSeasonsEpisodes() {
    var inf = state.info;
    var d = inf.data;
    var layer = document.getElementById('info-show-layer');
    if (!layer || !d) return;

    var seasons = (d.seasons && d.seasons.length > 0) ? d.seasons : [];
    var eps = inf.episodes || [];
    var html = '';

    if (seasons.length > 0) {
      var maxVis = 7;
      var firstSeason = Math.max(0, inf.seasonIdx + 1 - maxVis);
      var endSeason = Math.min(seasons.length, firstSeason + maxVis);
      html += '<div class="info-seasons-row">';
      html += '<div class="info-seasons-clip">';
      for (var si = firstSeason; si < endSeason; si++) {
        var s = seasons[si];
        var sNum = typeof s === 'object' ? (s.season !== undefined ? s.season : s.number) : s;
        var sLabel = (typeof s === 'object' && (s.name || s.title)) ? (s.name || s.title) : ('Season ' + sNum);
        html += '<div class="season-pill' + (si === inf.seasonIdx ? ' is-active' : '') + '" data-info-season="' + si + '">' + escapeHtml(sLabel) + '</div>';
      }
      html += '</div>';

      if (!inf.episodesLoading && eps.length > 0) {
        var wCount = 0;
        for (var wi = 0; wi < eps.length; wi++) {
          if (eps[wi].watched) wCount++;
        }
        var sumText = eps.length + (eps.length === 1 ? ' episode' : ' episodes');
        if (wCount > 0) sumText += ' · ' + wCount + ' watched';
        html += '<div class="info-ep-summary">' + escapeHtml(sumText) + '</div>';
      }
      html += '</div>';
    }

    if (inf.episodesLoading) {
      html += '<div class="ep-strip-clip">' + buildLoaderHtml(false) + '</div>';
    } else if (eps.length > 0) {
      html += '<div class="ep-strip-clip"><div class="ep-strip" id="info-ep-strip">';
      for (var ei = 0; ei < eps.length; ei++) {
        var ep = eps[ei];
        var epThumb = resolveUrl(ep.thumb || ep.image);
        var epNum = ep.episode || (ei + 1);
        var epTitle = epNum + ' · ' + (ep.title || ('Episode ' + epNum));
        var subRight = '';
        if (ep.resume_secs > 0 && ep.duration_secs > ep.resume_secs) {
          subRight = formatMins(ep.duration_secs - ep.resume_secs) + ' left';
        } else if (ep.duration_secs > 0) {
          subRight = formatMins(ep.duration_secs);
        }
        var pct = ep.progress ? Math.max(0, Math.min(100, Math.round(ep.progress * 100))) : 0;

        html += '<div class="land-card" data-info-ep="' + ei + '">';
        html += '<div class="land-art">';
        html += '<div class="poster-fallback">' + escapeHtml(epTitle) + '</div>';
        if (epThumb) {
          html += '<img class="land-img" src="' + escapeHtml(epThumb) + '" alt="" onload="if(this.previousSibling)this.previousSibling.style.display=\'none\'" onerror="this.style.display=\'none\'">';
        }
        if (pct > 0) {
          html += '<div class="land-prog-track"><div class="land-prog-tint"></div><div class="land-prog-fill" style="width:' + pct + '%"></div></div>';
        } else if (ep.watched) {
          html += '<div class="land-prog-watched"></div>';
        }
        html += '</div>';
        html += '<div class="land-cap-row">';
        html += '<div class="land-title">' + escapeHtml(epTitle) + '</div>';
        if (subRight) {
          html += '<div class="land-sub-ep">' + escapeHtml(subRight) + '</div>';
        }
        html += '</div>';
        html += '</div>';
      }
      html += '</div></div>';
    }
    layer.innerHTML = html;
  }

  function loadSeasonEpisodes(seasonIndex) {
    var inf = state.info;
    var d = inf.data;
    if (!d || !d.seasons || !d.seasons[seasonIndex]) return;
    var s = d.seasons[seasonIndex];
    var sNum = typeof s === 'object' ? (s.season !== undefined ? s.season : s.number) : s;
    inf.seasonIdx = seasonIndex;
    inf.episodeIdx = 0;
    inf.epScroll = 0;
    inf.episodesLoading = true;
    renderInfoSeasonsEpisodes();
    updateFocus();

    var path = '/api/episodes/' + encodeURIComponent(inf.item.source) + '/' + encodeURIComponent(inf.item.id) + '/' + encodeURIComponent(sNum);
    apiRequest('GET', path, null, 15000, function (err, data) {
      if (state.layer !== 'info' || inf.seasonIdx !== seasonIndex) return;
      inf.episodesLoading = false;
      if (err) {
        showToast('Could not load season ' + sNum);
        renderInfoSeasonsEpisodes();
        updateFocus();
        return;
      }
      inf.episodes = (data && data.episodes) ? data.episodes : [];
      renderInfoSeasonsEpisodes();
      updateFocus();
    });
  }

  function syncInfoCastCrossfade() {
    var inf = state.info;
    var d = inf.data;
    if (!d || !isInfoShow(d)) {
      updateFocus();
      return;
    }
    var act = inf.zone === 'actions' ? inf.actions[inf.actionIdx] : null;
    var showCast = !!(act && act.id === 'cast');
    inf.castActive = showCast;
    var showLayer = document.getElementById('info-show-layer');
    var castLayer = document.getElementById('info-cast-layer');
    if (showLayer) {
      if (showCast) showLayer.classList.add('is-faded');
      else showLayer.classList.remove('is-faded');
    }
    if (castLayer) {
      if (showCast) castLayer.classList.remove('is-faded');
      else castLayer.classList.add('is-faded');
    }
    updateFocus();
  }

  function executeInfoAction(act) {
    var inf = state.info;
    var d = inf.data;
    if (!d || !act) return;

    if (act.id === 'play') {
      var target = normItem(d.play) || normItem(d.item) || inf.item;
      startPlayback(target, null, -1);
    } else if (act.id === 'watched') {
      var nextWatched = !d.watched;
      d.watched = nextWatched;
      if (nextWatched) d.resume_secs = 0;
      if (isInfoShow(d) && inf.episodes) {
        for (var ei = 0; ei < inf.episodes.length; ei++) {
          inf.episodes[ei].watched = nextWatched;
          if (nextWatched) {
            inf.episodes[ei].resume_secs = 0;
            inf.episodes[ei].progress = 0;
          }
        }
      }
      state.dirtyHome = true;
      rebuildInfoActions();
      renderInfo();
      apiRequest('POST', '/api/watched', {
        source: inf.item.source,
        kind: inf.item.kind,
        id: inf.item.id,
        watched: nextWatched
      }, 10000, function (err) {
        if (err) showToast('Failed to update watched status');
        else showToast(nextWatched ? 'Marked watched' : 'Marked unwatched');
      });
    } else if (act.id === 'mylist') {
      toggleMyList(inf.item, function (inList) {
        if (state.info.data === d) {
          d.in_my_list = inList;
          rebuildInfoActions();
          renderInfo();
        }
      });
    }
  }

  function toggleMyList(itemRaw, cb) {
    var item = normItem(itemRaw);
    if (!item) return;
    apiRequest('POST', '/api/mylist', {
      source: item.source,
      kind: item.kind,
      id: item.id
    }, 10000, function (err, data) {
      if (err) {
        showToast('Could not update My List');
        return;
      }
      state.dirtyHome = true;
      var inList = !!(data && data.in_my_list);
      showToast(inList ? 'Added to My List' : 'Removed from My List');
      if (cb) cb(inList);
    });
  }

  /* ========================================================================
     4b. TREX ANCHORED DROPDOWN PICKER MODAL (trex.rs 1:1)
     ======================================================================== */
  function openDropdownModal(kind, items, onSelect) {
    var m = state.modal;
    m.returnLayer = state.layer;
    m.kind = kind;
    m.items = items;
    m.onSelect = onSelect;
    m.idx = 0;
    m.topIdx = 0;
    for (var i = 0; i < items.length; i++) {
      if (items[i].active) { m.idx = i; break; }
    }
    if (m.idx >= 10) m.topIdx = m.idx - 9;

    state.trex.openPicker = kind;
    var catDrop = document.getElementById('trex-drop-cat');
    var yearDrop = document.getElementById('trex-drop-year');
    if (catDrop) {
      if (kind === 'category') catDrop.classList.add('is-picker-open');
      else catDrop.classList.remove('is-picker-open');
    }
    if (yearDrop) {
      if (kind === 'year') yearDrop.classList.add('is-picker-open');
      else yearDrop.classList.remove('is-picker-open');
    }

    state.layer = 'modal';
    var panelCls = kind === 'year' ? 'drop-panel is-year' : 'drop-panel is-cat';
    var html = '<div class="' + panelCls + '"><div class="drop-list-clip"><div class="drop-list-track" id="modal-list-track">';
    for (var j = 0; j < items.length; j++) {
      html += '<div class="drop-row' + (items[j].active ? ' is-active' : '') + '" data-modal-idx="' + j + '">';
      html += '<span class="drop-row-label">' + escapeHtml(items[j].label) + '</span>';
      if (items[j].active) html += svgCheckHtml();
      html += '</div>';
    }
    html += '</div></div></div>';
    elModalOverlay.className = 'overlay is-dropdown';
    elModalOverlay.innerHTML = html;
    elModalOverlay.classList.remove('is-hidden');
    updateFocus();
  }

  function closeModal() {
    state.trex.openPicker = null;
    var catDrop = document.getElementById('trex-drop-cat');
    var yearDrop = document.getElementById('trex-drop-year');
    if (catDrop) catDrop.classList.remove('is-picker-open');
    if (yearDrop) yearDrop.classList.remove('is-picker-open');
    elModalOverlay.classList.add('is-hidden');
    elModalOverlay.innerHTML = '';
    state.layer = state.modal.returnLayer || 'page';
    updateFocus();
  }

  /* ========================================================================
     7. ON-SCREEN KEYBOARD MODAL (keyboard.rs 1:1)
     ======================================================================== */
  function getKbCharRows() {
    /* 'name' (profile names) shares the search grid: letters, digits, - ' . & */
    return state.kb.mode === 'url' ? KB_URL_ROWS : KB_SEARCH_ROWS;
  }

  function openKeyboard(opts) {
    var kb = state.kb;
    kb.returnLayer = state.layer;
    kb.mode = opts.mode || 'search';
    kb.title = opts.title || 'Search';
    kb.placeholder = opts.placeholder || 'Movies and shows';
    kb.doneLabel = opts.doneLabel || 'Done';
    kb.text = opts.initialText || '';
    kb.row = 1; /* 'a' */
    kb.col = 0;
    kb.onSubmit = opts.onSubmit || null;
    state.layer = 'keyboard';

    var charRows = getKbCharRows();
    var html = '<div class="kb-title">' + escapeHtml(kb.title) + '</div>';
    html += '<div class="kb-input">';
    if (kb.mode !== 'name') {
      html += '<img class="kb-input-icon" src="assets/icons/search.png" alt="">';
    } else {
      html += '<span class="kb-input-pad"></span>';
    }
    html += '<div class="kb-input-field" id="kb-input-field"></div>';
    html += '</div>';

    html += '<div class="kb-grid">';
    for (var r = 0; r < charRows.length; r++) {
      html += '<div class="kb-row">';
      for (var c = 0; c < charRows[r].length; c++) {
        html += '<div class="kb-key" data-kb-r="' + r + '" data-kb-c="' + c + '">' + escapeHtml(charRows[r][c]) + '</div>';
      }
      html += '</div>';
    }
    html += '</div>';

    html += '<div class="kb-actions">';
    html += '<div class="kb-act kb-act-space" data-kb-r="4" data-kb-c="0">Space</div>';
    html += '<div class="kb-act kb-act-std" data-kb-r="4" data-kb-c="1">Delete</div>';
    html += '<div class="kb-act kb-act-std" data-kb-r="4" data-kb-c="2">Clear</div>';
    html += '<div class="kb-act kb-act-std" data-kb-r="4" data-kb-c="3">' + escapeHtml(kb.doneLabel) + '</div>';
    html += '</div>';

    elKbOverlay.innerHTML = html;
    elKbOverlay.classList.remove('is-hidden');
    updateKbTextDom();
    updateFocus();
  }

  function closeKeyboard() {
    elKbOverlay.classList.add('is-hidden');
    elKbOverlay.innerHTML = '';
    state.layer = state.kb.returnLayer || 'page';
    updateFocus();
  }

  function updateKbTextDom() {
    var field = document.getElementById('kb-input-field');
    if (!field) return;
    if (!state.kb.text) {
      field.innerHTML = '<span class="kb-caret is-before"></span><span class="kb-placeholder">' + escapeHtml(state.kb.placeholder) + '</span>';
    } else {
      field.innerHTML = '<span class="kb-text">' + escapeHtml(state.kb.text) + '</span><span class="kb-caret is-after"></span>';
    }
  }

  function pressKbKey(r, c) {
    var charRows = getKbCharRows();
    if (r < 4) {
      var ch = charRows[r][c];
      if (ch !== undefined) {
        state.kb.text += ch;
        updateKbTextDom();
      }
      return;
    }
    var id = KB_ACTION_IDS[c];
    if (id === 'space') {
      state.kb.text += ' ';
      updateKbTextDom();
    } else if (id === 'delete') {
      state.kb.text = state.kb.text.slice(0, -1);
      updateKbTextDom();
    } else if (id === 'clear') {
      state.kb.text = '';
      updateKbTextDom();
    } else if (id === 'done') {
      var val = trimStr(state.kb.text);
      var cb = state.kb.onSubmit;
      closeKeyboard();
      if (cb) cb(val);
    }
  }

  var STORAGE_SUB_STYLE_KEY = 'ember_sub_style_v1';
  var SUB_STYLE_DEFS = [
    {
      key: 'size',
      label: 'Size',
      options: [
        { id: 'small', label: 'Small' },
        { id: 'medium', label: 'Medium' },
        { id: 'large', label: 'Large' },
        { id: 'xlarge', label: 'Extra Large' }
      ]
    },
    {
      key: 'position',
      label: 'Position',
      options: [
        { id: 'low', label: 'Low' },
        { id: 'medium', label: 'Medium' },
        { id: 'high', label: 'High' }
      ]
    },
    {
      key: 'background',
      label: 'Background',
      options: [
        { id: 'none', label: 'None' },
        { id: 'subtle', label: 'Subtle' },
        { id: 'dark', label: 'Dark' }
      ]
    },
    {
      key: 'color',
      label: 'Color',
      options: [
        { id: 'white', label: 'White' },
        { id: 'warm', label: 'Warm' },
        { id: 'yellow', label: 'Yellow' }
      ]
    }
  ];

  function defaultSubStyle() {
    return { size: 'medium', position: 'medium', background: 'none', color: 'white' };
  }

  function loadSubStyle() {
    var st = defaultSubStyle();
    try {
      var raw = window.localStorage.getItem(STORAGE_SUB_STYLE_KEY);
      if (raw) {
        var parsed = JSON.parse(raw);
        for (var i = 0; i < SUB_STYLE_DEFS.length; i++) {
          var def = SUB_STYLE_DEFS[i];
          var val = parsed && parsed[def.key];
          if (val) {
            for (var j = 0; j < def.options.length; j++) {
              if (def.options[j].id === val) {
                st[def.key] = val;
                break;
              }
            }
          }
        }
      }
    } catch (e) {}
    return st;
  }

  var subStyle = loadSubStyle();

  function saveSubStyle() {
    try {
      window.localStorage.setItem(STORAGE_SUB_STYLE_KEY, JSON.stringify(subStyle));
    } catch (e) {}
  }

  function subStyleOptionLabel(key, id) {
    for (var i = 0; i < SUB_STYLE_DEFS.length; i++) {
      if (SUB_STYLE_DEFS[i].key === key) {
        var opts = SUB_STYLE_DEFS[i].options;
        for (var j = 0; j < opts.length; j++) {
          if (opts[j].id === id) return opts[j].label;
        }
      }
    }
    return id || '';
  }

  function applySubStyle() {
    if (!elSubtitleOverlay) return;
    elSubtitleOverlay.className = 'subtitle-overlay'
      + ' sub-size-' + subStyle.size
      + ' sub-pos-' + subStyle.position
      + ' sub-bg-' + subStyle.background
      + ' sub-color-' + subStyle.color;
  }

  function cycleSubStyle(key, dir) {
    var step = dir < 0 ? -1 : 1;
    for (var i = 0; i < SUB_STYLE_DEFS.length; i++) {
      var def = SUB_STYLE_DEFS[i];
      if (def.key === key) {
        var opts = def.options;
        var curIdx = 0;
        for (var j = 0; j < opts.length; j++) {
          if (opts[j].id === subStyle[key]) { curIdx = j; break; }
        }
        var nextIdx = (curIdx + step + opts.length) % opts.length;
        subStyle[key] = opts[nextIdx].id;
        saveSubStyle();
        applySubStyle();
        return opts[nextIdx].label;
      }
    }
    return '';
  }

  function formatCueHtml(rawText) {
    var s = String(rawText || '').replace(/\r\n/g, '\n').replace(/\r/g, '\n');
    /* Escape HTML first, then restore safe WebVTT inline formatting tags */
    var esc = escapeHtml(s);
    esc = esc.replace(/&lt;(\/?)(i|b|u)&gt;/gi, '<$1$2>');
    esc = esc.replace(/&lt;[^&]*?&gt;/g, '');
    return esc.replace(/\n/g, '<br>');
  }

  function clearSubtitleOverlay() {
    if (elSubtitleOverlay) elSubtitleOverlay.innerHTML = '';
  }

  function formatSubOffset(secs) {
    var v = Math.round((secs || 0) * 10) / 10;
    if (v === 0) return '0.0s';
    return (v > 0 ? '+' : '') + v.toFixed(1) + 's';
  }

  function applySubtitleOffsetToTrack(track, offsetSecs) {
    if (!track || !track.cues) return;
    var cs = track.cues;
    for (var i = 0; i < cs.length; i++) {
      var c = cs[i];
      if (!c) continue;
      if (typeof c._origStart !== 'number') {
        c._origStart = c.startTime;
        c._origEnd = c.endTime;
      }
      var ns = Math.max(0, c._origStart + offsetSecs);
      var ne = Math.max(ns + 0.05, c._origEnd + offsetSecs);
      try {
        c.startTime = ns;
        c.endTime = ne;
      } catch (e) {}
    }
    track._appliedOffset = offsetSecs;
    if (typeof track._recompute === 'function') {
      track._recompute(elVideo && typeof elVideo.currentTime === 'number' ? elVideo.currentTime : 0);
    }
  }

  function adjustSubtitleOffset(deltaSecs) {
    var p = state.player;
    var next = Math.round(((p.subOffset || 0) + deltaSecs) * 10) / 10;
    if (next < -60) next = -60;
    if (next > 60) next = 60;
    p.subOffset = next;
    var tt = elVideo && elVideo.textTracks;
    if (tt && p.selectedSubIdx >= 0 && p.selectedSubIdx < tt.length) {
      applySubtitleOffsetToTrack(tt[p.selectedSubIdx], next);
    }
    renderActiveSubtitleCues();
  }

  function renderActiveSubtitleCues() {
    if (!elSubtitleOverlay) return;
    var p = state.player;
    var tt = elVideo && elVideo.textTracks;
    if (!tt || p.selectedSubIdx < 0 || p.selectedSubIdx >= tt.length) {
      elSubtitleOverlay.innerHTML = '';
      return;
    }
    var track = tt[p.selectedSubIdx];
    if (track && track.cues && track.cues.length > 0 && (track._appliedOffset || 0) !== (p.subOffset || 0)) {
      applySubtitleOffsetToTrack(track, p.subOffset || 0);
    }
    var cues = track && track.activeCues;
    if (!cues || cues.length === 0) {
      elSubtitleOverlay.innerHTML = '';
      return;
    }
    var html = '';
    for (var i = 0; i < cues.length; i++) {
      var text = cues[i] && cues[i].text;
      if (text) {
        html += '<div class="subtitle-cue">' + formatCueHtml(text) + '</div>';
      }
    }
    elSubtitleOverlay.innerHTML = html;
  }

  function applyActiveSubtitleTrack(trackIdx) {
    var p = state.player;
    p.selectedSubIdx = trackIdx;
    p.subOffset = 0;
    var tt = elVideo && elVideo.textTracks;
    if (tt) {
      for (var ti = 0; ti < tt.length; ti++) {
        tt[ti].oncuechange = null;
        if (ti === trackIdx) {
          if ((tt[ti]._appliedOffset || 0) !== 0) {
            applySubtitleOffsetToTrack(tt[ti], 0);
          }
          tt[ti].mode = 'hidden';
          tt[ti].oncuechange = renderActiveSubtitleCues;
        } else {
          tt[ti].mode = 'disabled';
        }
      }
    }
    applySubStyle();
    renderActiveSubtitleCues();
  }

  applySubStyle();

  /* ========================================================================
     8. SETTINGS MODAL (settings.rs 1:1)
     ======================================================================== */
  function openSettings() {
    stopSpotTimer();
    var s = state.settings;
    s.returnLayer = state.layer === 'settings' ? s.returnLayer : 'page';
    s.level = 'root';
    s.idx = 0;
    s.parentIdx = 0;
    state.layer = 'settings';
    renderSettings();
    elSettingsOverlay.classList.remove('is-hidden');
    updateFocus();
    refreshSettingsSystemInfo();
  }

  function closeSettings() {
    elSettingsOverlay.classList.add('is-hidden');
    elSettingsOverlay.innerHTML = '';
    state.layer = state.settings.returnLayer || 'page';
    updateFocus();
    if (state.page === 'home' && state.layer === 'page') resetSpotTimer();
  }

  function refreshSettingsSystemInfo() {
    apiRequest('GET', '/api/system', null, 6000, function (err, data) {
      if (!err && data) {
        state.settings.sys = data;
        if (state.layer === 'settings' && state.settings.level === 'info') {
          renderSettings();
        }
      }
    });
  }

  function settingsRootRows() {
    var rows = [];
    var ap = activeProfile();
    if (ap) {
      rows.push({ id: 'profile', label: 'Profile', val: ap.name });
    }
    rows.push({ id: 'refresh', label: 'Refresh Library', val: '' });
    rows.push({ id: 'subtitles', label: 'Subtitles', val: subStyleOptionLabel('size', subStyle.size) + ' · ' + subStyleOptionLabel('background', subStyle.background) });
    rows.push({ id: 'server', label: 'Server URL', val: shortHostOf(state.apiBase) });
    rows.push({ id: 'info', label: 'System Info', val: '' });
    rows.push({ id: 'exit', label: 'Exit Ember', val: '' });
    return rows;
  }

  function subtitleLangLabel(lang) {
    return String(lang || '').toLowerCase() === 'tr' ? 'Turkish' : 'English';
  }

  function subtitleMatchesLang(lang, label, pref) {
    var p = trimStr(pref).toLowerCase();
    var l = trimStr(lang).toLowerCase();
    var t = trimStr(label).toLowerCase();
    if (p === 'tr') {
      return l === 'tr' || l === 'tur' || l === 'turkish' || l === 't\u00fcrk\u00e7e' ||
        l.indexOf('tr-') === 0 || l.indexOf('tr_') === 0 ||
        t.indexOf('turkish') !== -1 || t.indexOf('t\u00fcrk\u00e7e') !== -1;
    }
    if (p === 'en') {
      return l === 'en' || l === 'eng' || l === 'english' ||
        l.indexOf('en-') === 0 || l.indexOf('en_') === 0 ||
        t.indexOf('english') !== -1;
    }
    return false;
  }

  function preferredSubtitleLang(play) {
    if (!play || play.live) return '';
    if (play.default_subtitle_lang) return String(play.default_subtitle_lang).toLowerCase();
    var ap = activeProfile();
    return (ap && ap.subtitle_lang) ? String(ap.subtitle_lang).toLowerCase() : 'en';
  }

  function findMatchingSubtitleTrackIndex(pref) {
    if (!pref || !elVideo.textTracks) return -1;
    var tt = elVideo.textTracks;
    for (var ti = 0; ti < tt.length; ti++) {
      if (subtitleMatchesLang(tt[ti].language, tt[ti].label, pref)) return ti;
    }
    return -1;
  }

  function settingsProfileRows() {
    var ap = activeProfile();
    if (!ap) return [];
    var rows = [];
    rows.push({ id: 'p_switch', label: 'Switch profile', val: '' });
    rows.push({ id: 'p_rename', label: 'Rename', val: ap.name });
    rows.push({ id: 'p_color', label: 'Colour', val: '', valHtml: '<span class="settings-swatch-wrap"><span class="settings-chev">‹</span><span class="settings-swatch" style="background:' + avatarColor(ap.color) + '"></span><span class="settings-chev">›</span></span>' });
    rows.push({ id: 'p_autoplay', label: 'Autoplay next episode', val: ap.autoplay ? 'On' : 'Off' });
    rows.push({ id: 'p_subtitle_lang', label: 'Default subtitles', val: subtitleLangLabel(ap.subtitle_lang) });
    if (ap.has_pin) {
      rows.push({ id: 'p_pin_change', label: 'Change PIN', val: '' });
      rows.push({ id: 'p_pin_remove', label: 'Remove PIN', val: '' });
    } else {
      rows.push({ id: 'p_pin_set', label: 'Set PIN', val: '' });
    }
    rows.push({ id: 'p_add', label: 'Add profile', val: '' });
    if (ap.id !== 1) {
      rows.push({ id: 'p_delete', label: 'Delete profile', val: '' });
    }
    return rows;
  }

  function renderSettings() {
    var s = state.settings;
    var html = '<div class="settings-card">';
    var rows = [];
    var title = 'Menu';
    if (s.level === 'info') {
      var sys = s.sys || {};
      var infoRows = [
        { k: 'IP Address', v: sys.ip || '—' },
        { k: 'CPU Temperature', v: sys.cpu_temp || '—' },
        { k: 'Disk Space', v: sys.disk || '—' },
        { k: 'Last Sync', v: sys.last_sync || '—' }
      ];
      html += '<div class="settings-title">System Info</div>';
      html += '<div class="settings-info-list">';
      for (var ii = 0; ii < infoRows.length; ii++) {
        html += '<div class="settings-info-row">';
        html += '<span class="settings-info-key">' + escapeHtml(infoRows[ii].k) + '</span>';
        html += '<span class="settings-info-val">' + escapeHtml(infoRows[ii].v) + '</span>';
        html += '</div>';
      }
      html += '</div>';
      s.rows = [];
      html += '</div>';
      elSettingsOverlay.innerHTML = html;
      updateFocus();
      return;
    }
    if (s.level === 'subtitles') {
      title = 'Subtitles';
      for (var si = 0; si < SUB_STYLE_DEFS.length; si++) {
        var sd = SUB_STYLE_DEFS[si];
        rows.push({ id: 'sub', sub: si, label: sd.label, val: subStyleOptionLabel(sd.key, subStyle[sd.key]) });
      }
    } else if (s.level === 'profile') {
      title = 'Profile';
      rows = settingsProfileRows();
      if (rows.length === 0) {
        s.level = 'root';
      }
    } else if (s.level === 'confirmDelete') {
      var dp = activeProfile();
      title = 'Delete ' + (dp ? dp.name : 'profile') + '?';
      rows = [
        { id: 'p_delete_cancel', label: 'Cancel', val: '' },
        { id: 'p_delete_confirm', label: 'Delete profile', val: '' }
      ];
    }
    if (s.level === 'root') {
      title = 'Menu';
      rows = settingsRootRows();
    }
    s.rows = rows;
    if (s.idx >= rows.length) s.idx = Math.max(0, rows.length - 1);

    html += '<div class="settings-title">' + escapeHtml(title) + '</div>';
    if (s.level === 'confirmDelete') {
      html += '<div class="settings-note">Its watch history and My List are removed. This can\'t be undone.</div>';
    }
    for (var ri = 0; ri < rows.length; ri++) {
      html += '<div class="settings-row" data-set-idx="' + ri + '">';
      html += '<span class="settings-row-label">' + escapeHtml(rows[ri].label) + '</span>';
      if (rows[ri].valHtml) {
        html += rows[ri].valHtml;
      } else if (rows[ri].val) {
        html += '<span class="settings-row-val">' + escapeHtml(rows[ri].val) + '</span>';
      }
      html += '</div>';
    }
    html += '</div>';
    elSettingsOverlay.innerHTML = html;
    updateFocus();
  }

  function settingsEnterLevel(level, idx) {
    var s = state.settings;
    if (s.level === 'root') s.parentIdx = s.idx;
    s.level = level;
    s.idx = idx || 0;
    renderSettings();
  }

  function settingsRowIndex(id) {
    var rows = state.settings.rows;
    for (var i = 0; i < rows.length; i++) {
      if (rows[i].id === id) return i;
    }
    return -1;
  }

  function executeSettingsItem(idx, dir) {
    var s = state.settings;
    var row = s.rows[idx];
    if (!row) return;
    var id = row.id;

    if (id === 'sub') {
      var def = SUB_STYLE_DEFS[row.sub];
      if (!def) return;
      cycleSubStyle(def.key, dir || 1);
      renderSettings();
      return;
    }
    if (id.indexOf('p_') === 0) {
      executeProfileSetting(id, dir);
      return;
    }
    if (dir) return; /* Left/Right do nothing on plain root rows */

    if (id === 'profile') {
      settingsEnterLevel('profile', 0);
    } else if (id === 'refresh') {
      if (state.profiles.bootFailed) {
        closeSettings();
        bootProfiles(false);
        return;
      }
      state.home.data = null;
      state.live.data = null;
      state.trex.browse = null;
      closeSettings();
      switchPage(state.page, true);
      showToast('Refreshing library…');
    } else if (id === 'subtitles') {
      settingsEnterLevel('subtitles', 0);
    } else if (id === 'server') {
      openKeyboard({
        mode: 'url',
        title: 'Server URL',
        placeholder: 'http://192.168.1.140:8097',
        doneLabel: 'Done',
        initialText: state.apiBase,
        onSubmit: function (newUrl) {
          var cleaned = cleanApiUrl(newUrl);
          if (!cleaned) return;
          state.apiBase = cleaned;
          try { window.localStorage.setItem(STORAGE_API_KEY, cleaned); } catch (e) {}
          clearProfileCaches();
          showToast('Server URL saved');
          closeSettings();
          /* A different server has its own profiles: run the startup gate again. */
          state.profiles.supported = false;
          state.profiles.activeId = null;
          bootProfiles(false);
        }
      });
    } else if (id === 'info') {
      settingsEnterLevel('info', 0);
      refreshSettingsSystemInfo();
    } else if (id === 'exit') {
      exitApp();
    }
  }

  /* Leave Ember: Android finishes the activity, webOS returns to the launcher (platformBack). */
  function exitApp() {
    if (window.EmberPlatform && typeof window.EmberPlatform.exit === 'function') {
      window.EmberPlatform.exit();
    } else if (window.webOSSystem && typeof window.webOSSystem.platformBack === 'function') {
      window.webOSSystem.platformBack();
    } else {
      window.close();
      if (state.layer === 'settings') closeSettings();
    }
  }

  /* ========================================================================
     8b. PROFILES: PICKER, PIN PAD, SETTINGS → PROFILE (spec §4, §6)
     ======================================================================== */
  function loadStoredProfileId() {
    try {
      var raw = window.localStorage.getItem(STORAGE_PROFILE_KEY);
      if (raw === null || raw === undefined || raw === '') return null;
      var n = parseInt(raw, 10);
      return isFinite(n) ? n : null;
    } catch (e) {
      return null;
    }
  }

  function storeProfileId(id) {
    try {
      if (id === null || id === undefined) window.localStorage.removeItem(STORAGE_PROFILE_KEY);
      else window.localStorage.setItem(STORAGE_PROFILE_KEY, String(id));
    } catch (e) {}
  }

  function findProfile(id) {
    if (id === null || id === undefined) return null;
    var list = state.profiles.list;
    for (var i = 0; i < list.length; i++) {
      if (list[i].id === id) return list[i];
    }
    return null;
  }

  function activeProfile() {
    if (!state.profiles.supported) return null;
    return findProfile(state.profiles.activeId);
  }

  function replaceProfile(p) {
    var list = state.profiles.list;
    for (var i = 0; i < list.length; i++) {
      if (list[i].id === p.id) {
        list[i] = p;
        return;
      }
    }
    list.push(p);
  }

  function avatarColor(c) {
    var n = AVATAR_PALETTE.length;
    var i = parseInt(c, 10);
    if (!isFinite(i)) i = 0;
    return AVATAR_PALETTE[((i % n) + n) % n];
  }

  function profileInitial(name) {
    var s = trimStr(name);
    return s ? s.charAt(0).toUpperCase() : '?';
  }

  function capitaliseFirst(s) {
    var t = trimStr(s);
    return t ? t.charAt(0).toUpperCase() + t.substring(1) : '';
  }

  function svgLockHtml() {
    return '<svg class="profile-lock-svg" width="22" height="22" viewBox="0 0 20 20" fill="none">' +
      '<rect x="4" y="9" width="12" height="8.5" rx="2" fill="currentColor"/>' +
      '<path d="M6.8 9V6.6a3.2 3.2 0 0 1 6.4 0V9" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>' +
      '</svg>';
  }

  function clearProfileCaches() {
    state.home.data = null;
    state.home.zone = 'spot';
    state.home.spotIndex = 0;
    state.home.rowIndex = 0;
    state.home.rowCols = [];
    state.home.rowScrolls = [];
    state.live.data = null;
    state.live.groupView = null;
    state.trex.browse = null;
    state.trex.searchItems = [];
    state.trex.searchTotal = 0;
    state.jf.items = [];
    state.jf.total = 0;
    state.info.item = null;
    state.info.data = null;
    state.dirtyHome = false;
  }

  /* Hide every browse overlay without running their close side effects. */
  function closeAllOverlays() {
    releaseImages(elInfoOverlay);
    var els = [elInfoOverlay, elModalOverlay, elKbOverlay, elSettingsOverlay, elProfilesOverlay, elPinOverlay];
    for (var i = 0; i < els.length; i++) {
      els[i].classList.add('is-hidden');
      els[i].innerHTML = '';
    }
    elModalOverlay.className = 'overlay is-hidden';
    state.trex.openPicker = null;
    state.info.item = null;
    state.info.data = null;
    state.layer = 'page';
  }

  function setActiveProfile(id) {
    state.profiles.activeId = id;
    storeProfileId(id);
  }

  /* Startup gate (spec §4). Also re-run after a Server URL change, on Refresh when the
     last attempt could not reach the server, and when the server reports the stored
     profile unknown (forceGate). An older server without /api/profiles keeps today's
     behaviour: no profile parameter, no picker. */
  function bootProfiles(forceGate) {
    var pr = state.profiles;
    if (pr.booting) return;
    pr.booting = true;
    stopSpotTimer();
    abortActivePageXhr();
    releaseImages(elPageRoot);
    state.layer = 'page';
    state.page = 'home';
    state.navIndex = 0;
    updateNavDom();
    renderLoading(true);
    apiRequest('GET', '/api/profiles', null, PROFILES_TIMEOUT_MS, function (err, data, status) {
      pr.booting = false;
      pr.handlingStale = false;
      if (err || !data || typeof data.length !== 'number' || data.length === 0) {
        pr.supported = false;
        pr.list = [];
        pr.activeId = null;
        pr.bootFailed = !!err && !status;
        switchPage('home', true);
        return;
      }
      pr.supported = true;
      pr.bootFailed = false;
      pr.list = data;
      var remembered = findProfile(loadStoredProfileId());
      if (forceGate || data.length > 1 || data[0].has_pin || (remembered && remembered.has_pin)) {
        pr.activeId = null;
        openProfiles(true, remembered ? remembered.id : null);
      } else {
        setActiveProfile(data[0].id);
        switchPage('home', true);
      }
    });
  }

  /* 404 unknown_profile: the stored profile is gone (deleted elsewhere, other server).
     Forget it, drop playback without reporting (a 'stop' would 404 again) and reopen
     the picker as a gate. */
  function handleUnknownProfile() {
    var pr = state.profiles;
    if (pr.handlingStale) return;
    pr.handlingStale = true;
    storeProfileId(null);
    pr.activeId = null;
    setTimeout(function () {
      if (state.player.active) stopPlayback(true);
      closeAllOverlays();
      clearProfileCaches();
      bootProfiles(true);
    }, 0);
  }

  function openProfiles(gate, focusId) {
    var pr = state.profiles;
    stopSpotTimer();
    if (state.layer !== 'profiles' && state.layer !== 'pinpad') {
      pr.returnLayer = state.layer;
    }
    pr.gate = !!gate;
    pr.idx = 0;
    var want = (focusId !== null && focusId !== undefined) ? focusId : pr.activeId;
    for (var i = 0; i < pr.list.length; i++) {
      if (pr.list[i].id === want) { pr.idx = i; break; }
    }
    state.layer = 'profiles';
    renderProfiles();
    elProfilesOverlay.classList.remove('is-hidden');
    updateFocus();
  }

  function renderProfiles() {
    var pr = state.profiles;
    var html = '<div class="profiles-title">Who\'s watching?</div>';
    html += '<div class="profiles-row">';
    for (var i = 0; i < pr.list.length; i++) {
      var pf = pr.list[i];
      html += '<div class="profile-tile" data-profile-idx="' + i + '">';
      html += '<div class="profile-avatar" style="background:' + avatarColor(pf.color) + '">' + escapeHtml(profileInitial(pf.name)) + '</div>';
      html += '<div class="profile-name">' + escapeHtml(pf.name) + '</div>';
      html += '<div class="profile-lock">' + (pf.has_pin ? svgLockHtml() : '') + '</div>';
      html += '</div>';
    }
    html += '</div>';
    html += '<div class="profiles-hint">' + (pr.gate ? 'Choose a profile' : 'Back to return') + '</div>';
    elProfilesOverlay.innerHTML = html;
  }

  function closeProfiles() {
    var pr = state.profiles;
    elProfilesOverlay.classList.add('is-hidden');
    elProfilesOverlay.innerHTML = '';
    pr.gate = false;
    state.layer = pr.returnLayer || 'page';
    if (state.layer === 'settings') renderSettings();
    else updateFocus();
  }

  function chooseProfile(idx) {
    var pr = state.profiles;
    var pf = pr.list[idx];
    if (!pf) return;
    if (!pr.gate && pf.id === pr.activeId) {
      closeProfiles();
      return;
    }
    if (pf.has_pin) {
      openPinpad({
        purpose: 'unlock',
        profile: pf,
        onDone: function () { selectProfile(pf); }
      });
      return;
    }
    selectProfile(pf);
  }

  /* Make pf active: forget every cached page (rows carry per-profile watch state)
     and reload Home. */
  function selectProfile(pf) {
    var pr = state.profiles;
    var wasGate = pr.gate;
    var changed = pr.activeId !== pf.id;
    setActiveProfile(pf.id);
    pr.gate = false;
    pr.handlingStale = false;
    closeAllOverlays();
    clearProfileCaches();
    switchPage('home', true);
    if (changed && !wasGate) showToast('Watching as ' + pf.name);
  }

  function handleProfilesKey(action) {
    var pr = state.profiles;
    if (action === 'back') {
      if (!pr.gate) closeProfiles();
      return;
    }
    if (action === 'left') {
      if (pr.idx > 0) { pr.idx--; updateFocus(); }
    } else if (action === 'right') {
      if (pr.idx < pr.list.length - 1) { pr.idx++; updateFocus(); }
    } else if (action === 'ok') {
      chooseProfile(pr.idx);
    }
  }

  /* ---- PIN pad ----
     Stages per purpose (mirrors ember-ui pinpad.rs): unlock = current; set = new →
     confirm; change = current → new → confirm; remove = current. One request at the end;
     awaiting blocks a double submit. Keys: D-pad + OK on the grid, digits 0-9 (top row
     and numpad) type directly, Backspace (keyCode 8, desktop) deletes a digit, while the
     remote's Back (461) / Escape cancel the pad: Back must always be a way out. */
  function pinStages(purpose) {
    if (purpose === 'set') return ['new', 'confirm'];
    if (purpose === 'change') return ['current', 'new', 'confirm'];
    return ['current'];
  }

  function openPinpad(opts) {
    var pn = state.pin;
    pn.returnLayer = state.layer;
    pn.purpose = opts.purpose || 'unlock';
    pn.profile = opts.profile;
    pn.onDone = opts.onDone || null;
    pn.stage = pinStages(pn.purpose)[0];
    pn.digits = '';
    pn.current = '';
    pn.fresh = '';
    pn.message = '';
    pn.awaiting = false;
    pn.row = 0;
    pn.col = 0;
    state.layer = 'pinpad';
    renderPinpad();
    elPinOverlay.classList.remove('is-hidden');
    updateFocus();
  }

  function closePinpad() {
    var pn = state.pin;
    if (pn.shakeTimer) { clearTimeout(pn.shakeTimer); pn.shakeTimer = null; }
    elPinOverlay.classList.add('is-hidden');
    elPinOverlay.innerHTML = '';
    pn.awaiting = false;
    state.layer = pn.returnLayer || 'page';
    if (state.layer === 'settings') renderSettings();
    else updateFocus();
  }

  function pinTitle() {
    var pn = state.pin;
    var name = pn.profile ? pn.profile.name : '';
    if (pn.stage === 'new') return 'Choose a 4-digit PIN';
    if (pn.stage === 'confirm') return 'Confirm the new PIN';
    if (pn.purpose === 'unlock') return 'Enter PIN for ' + name;
    return 'Enter current PIN';
  }

  function renderPinpad() {
    var pn = state.pin;
    var pf = pn.profile;
    var html = '<div class="pin-screen">';
    if (pf) {
      html += '<div class="pin-avatar" style="background:' + avatarColor(pf.color) + '">' + escapeHtml(profileInitial(pf.name)) + '</div>';
    }
    html += '<div class="pin-title" id="pin-title">' + escapeHtml(pinTitle()) + '</div>';
    html += '<div class="pin-dots" id="pin-dots"></div>';
    html += '<div class="pin-msg" id="pin-msg"></div>';
    html += '<div class="pin-grid">';
    for (var r = 0; r < PIN_GRID.length; r++) {
      html += '<div class="pin-row">';
      for (var c = 0; c < PIN_GRID[r].length; c++) {
        var k = PIN_GRID[r][c];
        var label = k === 'del' ? '⌫' : (k === 'ok' ? 'OK' : k);
        var cls = 'pin-key' + (k === 'del' ? ' is-del' : '') + (k === 'ok' ? ' is-ok' : '');
        html += '<div class="' + cls + '" data-pin-r="' + r + '" data-pin-c="' + c + '">' + label + '</div>';
      }
      html += '</div>';
    }
    html += '</div>';
    html += '<div class="pin-hint">Back to cancel</div>';
    html += '</div>';
    elPinOverlay.innerHTML = html;
    updatePinDom();
  }

  function updatePinDom() {
    var pn = state.pin;
    var dots = document.getElementById('pin-dots');
    if (dots) {
      var h = '';
      for (var i = 0; i < PIN_LEN; i++) {
        h += '<span class="pin-dot' + (i < pn.digits.length ? ' is-filled' : '') + '"></span>';
      }
      dots.innerHTML = h;
    }
    var msg = document.getElementById('pin-msg');
    if (msg) msg.textContent = pn.message || '';
    var title = document.getElementById('pin-title');
    if (title) title.textContent = pinTitle();
    var okKey = elPinOverlay.querySelector('.pin-key.is-ok');
    if (okKey) {
      if (pn.digits.length === PIN_LEN && !pn.awaiting) okKey.classList.remove('is-disabled');
      else okKey.classList.add('is-disabled');
    }
  }

  function pinShake() {
    var pn = state.pin;
    var dots = document.getElementById('pin-dots');
    if (!dots) return;
    dots.classList.remove('is-shaking');
    void dots.offsetWidth; /* restart the animation */
    dots.classList.add('is-shaking');
    if (pn.shakeTimer) clearTimeout(pn.shakeTimer);
    pn.shakeTimer = setTimeout(function () {
      pn.shakeTimer = null;
      var d = document.getElementById('pin-dots');
      if (d) d.classList.remove('is-shaking');
    }, PIN_SHAKE_MS);
  }

  /* Wrong PIN / mismatch: clear, shake, show the message, restart at stage. */
  function pinReject(message, stage) {
    var pn = state.pin;
    pn.awaiting = false;
    pn.digits = '';
    pn.stage = stage || pinStages(pn.purpose)[0];
    if (pn.stage === pinStages(pn.purpose)[0]) {
      pn.current = '';
      pn.fresh = '';
    }
    pn.message = message;
    pn.row = 0;
    pn.col = 0;
    updatePinDom();
    updateFocus();
    pinShake();
  }

  function pinTypeDigit(d) {
    var pn = state.pin;
    if (pn.awaiting || pn.digits.length >= PIN_LEN) return;
    pn.digits += d;
    pn.message = '';
    if (pn.digits.length === PIN_LEN) {
      pn.row = 3;
      pn.col = 2;
    }
    updatePinDom();
    updateFocus();
  }

  function pinDelete() {
    var pn = state.pin;
    if (pn.awaiting || pn.digits.length === 0) return;
    pn.digits = pn.digits.slice(0, -1);
    pn.message = '';
    updatePinDom();
  }

  function pressPinKey(r, c) {
    var k = PIN_GRID[r] && PIN_GRID[r][c];
    if (!k) return;
    if (k === 'del') pinDelete();
    else if (k === 'ok') submitPin();
    else pinTypeDigit(k);
  }

  function submitPin() {
    var pn = state.pin;
    if (pn.awaiting || pn.digits.length < PIN_LEN) return;
    var entry = pn.digits;
    if (pn.stage === 'current') {
      pn.current = entry;
      if (pn.purpose === 'change') {
        pn.stage = 'new';
        pn.digits = '';
        pn.message = '';
        pn.row = 0;
        pn.col = 0;
        updatePinDom();
        updateFocus();
        return;
      }
    } else if (pn.stage === 'new') {
      pn.fresh = entry;
      pn.stage = 'confirm';
      pn.digits = '';
      pn.message = '';
      pn.row = 0;
      pn.col = 0;
      updatePinDom();
      updateFocus();
      return;
    } else if (pn.stage === 'confirm' && entry !== pn.fresh) {
      pn.fresh = '';
      pinReject('PINs don\'t match', 'new');
      return;
    }

    var pf = pn.profile;
    if (!pf) return;
    var base = '/api/profiles/' + encodeURIComponent(String(pf.id));
    var path;
    var body;
    if (pn.purpose === 'unlock') {
      path = base + '/unlock';
      body = { pin: pn.current };
    } else if (pn.purpose === 'set') {
      path = base + '/pin';
      body = { pin: pn.fresh };
    } else if (pn.purpose === 'change') {
      path = base + '/pin';
      body = { current: pn.current, pin: pn.fresh };
    } else {
      path = base + '/pin';
      body = { current: pn.current, pin: '' };
    }
    pn.awaiting = true;
    updatePinDom();
    var purpose = pn.purpose;
    apiRequest('POST', path, body, 8000, function (err, data, status, code) {
      if (state.layer !== 'pinpad' || state.pin.purpose !== purpose || state.pin.profile !== pf) return;
      if (!err) {
        var cb = pn.onDone;
        closePinpad();
        if (cb) cb();
        return;
      }
      if (status === 403 || code === 'wrong_pin') {
        pinReject('Wrong PIN');
      } else if (status === 404) {
        pinReject('Profile not found');
      } else if (status === 400) {
        pinReject('PIN must be 4 digits');
      } else {
        pinReject(status ? 'Could not check PIN' : 'Cannot reach Ember server');
      }
    });
  }

  function handlePinKey(action, rawEvent) {
    var pn = state.pin;
    var kc = rawEvent ? rawEvent.keyCode : 0;
    if (kc >= 48 && kc <= 57 && !rawEvent.shiftKey) {
      rawEvent.preventDefault();
      pinTypeDigit(String(kc - 48));
      return;
    }
    if (kc >= 96 && kc <= 105) {
      rawEvent.preventDefault();
      pinTypeDigit(String(kc - 96));
      return;
    }
    if (kc === 8) {
      pinDelete();
      return;
    }
    if (!action) return;
    if (action === 'back') {
      closePinpad();
      return;
    }
    if (action === 'left') {
      if (pn.col > 0) { pn.col--; updateFocus(); }
    } else if (action === 'right') {
      if (pn.col < 2) { pn.col++; updateFocus(); }
    } else if (action === 'up') {
      if (pn.row > 0) { pn.row--; updateFocus(); }
    } else if (action === 'down') {
      if (pn.row < PIN_GRID.length - 1) { pn.row++; updateFocus(); }
    } else if (action === 'ok') {
      pressPinKey(pn.row, pn.col);
    }
  }

  /* ---- Settings → Profile ---- */
  function updateActiveProfile(body, okMsg) {
    var ap = activeProfile();
    if (!ap) return;
    apiRequest('POST', '/api/profiles/' + encodeURIComponent(String(ap.id)), body, 8000, function (err, data, status, code) {
      if (err || !data || data.id === undefined) {
        if (code === 'invalid_name') showToast('Names are 1 to 24 characters');
        else showToast('Could not update profile');
        return;
      }
      replaceProfile(data);
      if (state.layer === 'settings') renderSettings();
      if (okMsg) showToast(okMsg);
    });
  }

  function executeProfileSetting(id, dir) {
    var s = state.settings;
    var ap = activeProfile();
    if (!ap) return;

    if (id === 'p_color') {
      var n = AVATAR_PALETTE.length;
      var next = (((ap.color + (dir || 1)) % n) + n) % n;
      ap.color = next; /* optimistic: the swatch follows each press at once */
      renderSettings();
      updateActiveProfile({ color: next }, '');
      return;
    }
    if (id === 'p_autoplay') {
      ap.autoplay = !ap.autoplay;
      renderSettings();
      updateActiveProfile({ autoplay: ap.autoplay }, '');
      return;
    }
    if (id === 'p_subtitle_lang') {
      ap.subtitle_lang = (String(ap.subtitle_lang || '').toLowerCase() === 'tr') ? 'en' : 'tr';
      renderSettings();
      updateActiveProfile({ subtitle_lang: ap.subtitle_lang }, '');
      return;
    }
    if (dir) return;

    if (id === 'p_switch') {
      /* Refresh first: another screen may have added or removed profiles. */
      apiRequest('GET', '/api/profiles', null, PROFILES_TIMEOUT_MS, function (err, data) {
        if (state.layer !== 'settings') return;
        if (!err && data && typeof data.length === 'number' && data.length > 0) {
          state.profiles.list = data;
        }
        openProfiles(false, ap.id);
      });
    } else if (id === 'p_rename') {
      openKeyboard({
        mode: 'name',
        title: 'Rename profile',
        placeholder: 'Profile name',
        doneLabel: 'Save',
        initialText: ap.name,
        onSubmit: function (val) {
          var name = capitaliseFirst(val);
          if (!name) return;
          updateActiveProfile({ name: name }, 'Profile renamed');
        }
      });
    } else if (id === 'p_pin_set' || id === 'p_pin_change' || id === 'p_pin_remove') {
      var purpose = id === 'p_pin_set' ? 'set' : (id === 'p_pin_change' ? 'change' : 'remove');
      openPinpad({
        purpose: purpose,
        profile: ap,
        onDone: function () {
          ap.has_pin = purpose !== 'remove';
          if (state.layer === 'settings') {
            renderSettings(); /* rows changed: Set PIN <-> Change / Remove PIN */
            state.settings.idx = Math.max(0, settingsRowIndex(purpose === 'remove' ? 'p_pin_set' : 'p_pin_change'));
            updateFocus();
          }
          showToast(purpose === 'set' ? 'PIN set' : (purpose === 'change' ? 'PIN changed' : 'PIN removed'));
        }
      });
    } else if (id === 'p_add') {
      openKeyboard({
        mode: 'name',
        title: 'Add profile',
        placeholder: 'Profile name',
        doneLabel: 'Add',
        initialText: '',
        onSubmit: function (val) {
          var name = capitaliseFirst(val);
          if (!name) return;
          apiRequest('POST', '/api/profiles', { name: name }, 8000, function (err, data, status, code) {
            if (err || !data || data.id === undefined) {
              if (code === 'invalid_name') showToast('Names are 1 to 24 characters');
              else showToast('Could not add profile');
              return;
            }
            replaceProfile(data);
            selectProfile(data);
          });
        }
      });
    } else if (id === 'p_delete') {
      s.level = 'confirmDelete';
      s.idx = 0;
      renderSettings();
    } else if (id === 'p_delete_cancel') {
      s.level = 'profile';
      renderSettings();
      s.idx = Math.max(0, settingsRowIndex('p_delete'));
      updateFocus();
    } else if (id === 'p_delete_confirm') {
      var victim = ap;
      apiRequest('DELETE', '/api/profiles/' + encodeURIComponent(String(victim.id)), null, 8000, function (err, data, status, code) {
        if (err) {
          showToast(code === 'cannot_delete_default' ? 'This profile can\'t be deleted' : 'Could not delete profile');
          return;
        }
        var list = state.profiles.list;
        for (var i = list.length - 1; i >= 0; i--) {
          if (list[i].id === victim.id) list.splice(i, 1);
        }
        var home = findProfile(1) || list[0];
        if (home) selectProfile(home);
        showToast(victim.name + ' deleted');
      });
    }
  }

  /* ========================================================================
     9. VIDEO PLAYER & PLAYBACK OSD (osd/mod.rs 1:1)
     ======================================================================== */
  function teardownVideoElement() {
    clearSubtitleOverlay();
    try { elVideo.pause(); } catch (e) {}
    while (elVideo.firstChild) {
      elVideo.removeChild(elVideo.firstChild);
    }
    elVideo.removeAttribute('src');
    try { elVideo.load(); } catch (e) {}
  }

  /* finished: autoplay is moving on — the server records the position, then marks the
     episode finished (one request; spec §3). */
  function sendProgress(eventName, finished) {
    var p = state.player;
    if (!p.item || !p.play || p.play.live) return;
    var pos = (elVideo && isFinite(elVideo.currentTime)) ? elVideo.currentTime : 0;
    var dur = (elVideo && isFinite(elVideo.duration) && elVideo.duration > 0)
      ? elVideo.duration
      : (p.play.duration_secs || 0);
    var body = {
      source: p.item.source,
      kind: p.item.kind,
      id: p.item.id,
      position_secs: pos,
      duration_secs: dur,
      paused: !!elVideo.paused,
      event: eventName,
      play_session_id: p.play.play_session_id || ''
    };
    if (finished) body.finished = true;
    apiRequest('POST', '/api/progress', body, 5000, null);
  }

  /* stopReported: the caller already sent this item's 'stop' (Up-next advance). */
  function startPlayback(itemRaw, liveChannels, liveIdx, stopReported) {
    var item = normItem(itemRaw);
    if (!item) return;

    stopSpotTimer();
    var p = state.player;
    resetUpNext();
    if (p.active) {
      if (p.progressTimer) { clearInterval(p.progressTimer); p.progressTimer = null; }
      if (!stopReported) sendProgress('stop');
      teardownVideoElement();
    } else {
      p.returnLayer = state.layer === 'player' ? p.returnLayer : state.layer;
    }

    p.active = true;
    p.item = item;
    p.play = null;
    p.liveChannels = liveChannels || p.liveChannels || [];
    p.liveChanIdx = typeof liveIdx === 'number' ? liveIdx : -1;
    p.usedFallback = false;
    p.seekApplied = false;
    p.osdFocus = 'buttons';
    p.actionIdx = 0;
    p.drawer = null;
    p.seekOffset = 0;
    p.seekDir = 0;
    p.seekStreak = 0;
    p.seekLastAt = 0;
    if (p.seekTimer) { clearTimeout(p.seekTimer); p.seekTimer = null; }
    p.selectedSubIdx = -1;
    p.userChoseSubtitle = false;
    p.findingSubtitles = false;
    p.syncingSubtitles = false;
    p.subOffset = 0;
    p.errorState = false;
    p.errorBtnIdx = 0;
    state.layer = 'player';

    /* Collapse browse DOM during video playback to free TV GPU/RAM */
    elBrowseRoot.classList.add('is-hidden');
    elPlayerRoot.classList.remove('is-hidden');
    elPlayerError.classList.add('is-hidden');
    elPlayerSpinner.classList.remove('is-hidden');
    elOsd.classList.add('is-hidden');

    var path = '/api/play/' + encodeURIComponent(item.source) + '/' + encodeURIComponent(item.kind) + '/' + encodeURIComponent(item.id);
    /* Audio codecs the device can play: Jellyfin then transcodes only the audio it can't. */
    var codecs = '';
    if (window.EmberPlatform && typeof window.EmberPlatform.audioCodecs === 'function') {
      try { codecs = String(window.EmberPlatform.audioCodecs() || ''); } catch (e) { codecs = ''; }
    }
    if (codecs) path += '?audio=' + encodeURIComponent(codecs);
    apiRequest('GET', path, null, 15000, function (err, data) {
      if (!p.active || !p.item || p.item.id !== item.id) return;
      if (err || !data || !data.url) {
        showPlayerError('Playback failed', err || 'No stream URL returned.');
        return;
      }
      p.play = data;
      if (data.item) p.item = normItem(data.item) || p.item;
      beginVideoStream(resolveUrl(data.url));
    });
  }

  function beginVideoStream(streamUrl) {
    var p = state.player;
    var play = p.play;
    teardownVideoElement();
    p.seekApplied = false;
    resetUpNext();

    if (play.subtitles && play.subtitles.length > 0) {
      for (var i = 0; i < play.subtitles.length; i++) {
        var sub = play.subtitles[i];
        var tr = document.createElement('track');
        tr.kind = 'subtitles';
        tr.label = sub.label || sub.title || sub.lang || sub.language || ('Subtitle ' + (i + 1));
        tr.srclang = sub.lang || sub.language || 'en';
        tr.src = resolveUrl(sub.url);
        tr.addEventListener('load', renderActiveSubtitleCues);
        elVideo.appendChild(tr);
      }
    }

    elVideo.src = streamUrl;
    var playPromise;
    try {
      playPromise = elVideo.play();
    } catch (e) {}
    if (playPromise && typeof playPromise.catch === 'function') {
      playPromise.catch(function () {});
    }

    var sessionId = play.play_session_id;
    setTimeout(function () {
      var cur = state.player;
      if (!cur.active || !cur.play || cur.play.play_session_id !== sessionId) return;
      if (play.live) {
        if (elVideo.textTracks) {
          for (var ti = 0; ti < elVideo.textTracks.length; ti++) {
            elVideo.textTracks[ti].mode = 'disabled';
          }
        }
        return;
      }
      if (cur.userChoseSubtitle) return;
      var pref = preferredSubtitleLang(play);
      var matchIdx = findMatchingSubtitleTrackIndex(pref);
      if (matchIdx !== -1) {
        applyActiveSubtitleTrack(matchIdx);
      } else {
        applyActiveSubtitleTrack(-1);
        if (play.can_find_subtitles) {
          findSubtitlesViaBazarr(true);
        }
      }
    }, 100);

    buildOsdActions();
    updateOsdDom();
    showOsd(true, 'buttons');

    if (p.progressTimer) clearInterval(p.progressTimer);
    if (!play.live) {
      sendProgress('start');
      p.progressTimer = setInterval(function () {
        if (p.active && !elVideo.paused) {
          sendProgress('progress');
        }
      }, PROGRESS_INTERVAL_MS);
    }
  }

  /* quiet: drop playback without reporting progress or navigating (stale profile). */
  function stopPlayback(quiet) {
    var p = state.player;
    if (!p.active) return;
    resetUpNext();

    if (p.osdTimer) { clearTimeout(p.osdTimer); p.osdTimer = null; }
    if (p.seekTimer) { clearTimeout(p.seekTimer); p.seekTimer = null; }
    if (p.progressTimer) { clearInterval(p.progressTimer); p.progressTimer = null; }

    if (!quiet) sendProgress('stop');
    teardownVideoElement();

    p.active = false;
    p.play = null;
    p.drawer = null;
    p.userChoseSubtitle = false;
    p.findingSubtitles = false;
    p.osdVisible = false;
    p.errorState = false;
    state.dirtyHome = true;

    elOsd.classList.add('is-hidden');
    elOsdDrawer.classList.add('is-hidden');
    elPlayerSpinner.classList.add('is-hidden');
    elPlayerError.classList.add('is-hidden');
    elPlayerRoot.classList.add('is-hidden');
    elBrowseRoot.classList.remove('is-hidden');

    if (quiet) {
      state.layer = 'page';
      return;
    }
    state.layer = p.returnLayer || 'page';
    if (state.layer === 'info' && state.info.item) {
      openInfo(state.info.item);
    } else if (state.layer === 'page' && state.page === 'home') {
      loadHome(true);
    } else {
      updateFocus();
    }
  }

  function showPlayerError(title, msg) {
    var p = state.player;
    p.errorState = true;
    p.errorBtnIdx = 0;
    resetUpNext();
    elPlayerSpinner.classList.add('is-hidden');
    elOsd.classList.add('is-hidden');
    var html = '<div class="player-error-title">' + escapeHtml(title) + '</div>';
    html += '<div class="player-error-msg">' + escapeHtml(msg) + '</div>';
    html += '<div class="player-error-btns">';
    html += '<div class="info-btn" data-perr="0">Retry</div>';
    html += '<div class="info-btn" data-perr="1">Back</div>';
    html += '</div>';
    elPlayerError.innerHTML = html;
    elPlayerError.classList.remove('is-hidden');
    updateFocus();
  }

  function isPlayerSeekable() {
    var p = state.player;
    if (!p.play || p.play.live) return false;
    var dur = (isFinite(elVideo.duration) && elVideo.duration > 0) ? elVideo.duration : (p.play.duration_secs || 0);
    return dur > 0;
  }

  function buildOsdActions() {
    var p = state.player;
    var isLive = !!(p.play && p.play.live);
    var hasSubs = !!(p.play && p.play.subtitles && p.play.subtitles.length > 0);
    var acts = [
      { id: 'playpause', label: elVideo.paused ? 'Play' : 'Pause', w: 144, icon: elVideo.paused ? 'assets/icons/osd_play.png' : 'assets/icons/osd_pause.png' },
      { id: 'stop', label: 'Stop', w: 128, icon: 'assets/icons/osd_stop.png' },
      { id: 'audio', label: 'Audio', w: 140, icon: 'assets/icons/osd_audio.png' }
    ];
    if (!isLive || hasSubs) {
      acts.push({ id: 'subtitles', label: 'Subtitles', w: 172, icon: 'assets/icons/osd_subs.png' });
    }
    if (isLive && p.liveChannels && p.liveChannels.length > 0) {
      acts.push({ id: 'channels', label: 'Channels', w: 176, icon: 'assets/icons/osd_channels.png' });
    }

    var x = 96;
    for (var k = 0; k < acts.length; k++) {
      acts[k].x = x;
      x += acts[k].w + 14;
    }

    p.actions = acts;
    if (p.actionIdx >= acts.length) p.actionIdx = 0;

    var html = '';
    for (var i = 0; i < acts.length; i++) {
      var a = acts[i];
      var openerCls = (p.drawer && p.drawerOpenerIdx === i) ? ' is-opener' : '';
      html += '<div class="osd-pill' + openerCls + '" style="width:' + a.w + 'px" data-osd-act="' + i + '">';
      html += '<img src="' + a.icon + '" alt=""><span>' + escapeHtml(a.label) + '</span>';
      html += '</div>';
    }
    elOsdActions.innerHTML = html;
  }

  function updateOsdDom() {
    var p = state.player;
    var play = p.play;
    if (!play) return;

    var isLive = !!play.live;
    elOsdClock.textContent = formatClock();

    if (p.drawer) {
      elOsdInfo.classList.add('is-hidden');
    } else {
      elOsdInfo.classList.remove('is-hidden');
    }

    var ch = (isLive && p.liveChanIdx >= 0 && p.liveChannels[p.liveChanIdx]) ? p.liveChannels[p.liveChanIdx] : null;
    var titleText = play.title || '';
    var subtitleText = '';
    if (isLive && ch) {
      var nowTitle = ch.now && ch.now.title ? ch.now.title : (typeof ch.now === 'string' ? ch.now : '');
      if (nowTitle) titleText = nowTitle;
      else if (ch.name) titleText = ch.name;
      var subParts = [];
      if (ch.num) subParts.push(String(ch.num));
      if (ch.name) subParts.push(ch.name);
      if (ch.now && ch.now.span) subParts.push(ch.now.span);
      subtitleText = subParts.join(' · ');
    } else if (play.subtitle) {
      subtitleText = play.subtitle;
    }

    elOsdTitle.textContent = titleText;
    elOsdSubtitle.textContent = subtitleText;
    elOsdFileinfo.textContent = play.fileinfo || '';
    if (subtitleText && play.fileinfo) {
      elOsdFileinfo.classList.add('has-sub');
    } else {
      elOsdFileinfo.classList.remove('has-sub');
    }

    var stateLabel = '';
    var stateAccent = false;
    if (p.seekOffset !== 0) {
      var sign = p.seekOffset > 0 ? '+' : '−';
      stateLabel = sign + formatDuration(Math.abs(p.seekOffset), false);
      stateAccent = true;
    } else if (elVideo.paused) {
      stateLabel = 'Paused';
    }

    if (isLive) {
      elOsdBarWrap.classList.add('is-hidden');
      elOsdTimesLeft.innerHTML = '<span class="osd-live-badge"><span class="osd-live-dot"></span>LIVE</span>';
      var liveRightHtml = '';
      if (stateLabel) {
        liveRightHtml += '<span class="osd-time-stat' + (stateAccent ? ' is-accent' : '') + '">' + escapeHtml(stateLabel) + '</span>';
      }
      if (ch && ch.now && ch.now.stop) {
        var liveEnds = formatEndsAtUnix(ch.now.stop);
        if (liveEnds) {
          liveRightHtml += '<span class="osd-time-stat is-dim">' + escapeHtml(liveEnds) + '</span>';
        }
      }
      elOsdTimesRight.innerHTML = liveRightHtml;
    } else {
      elOsdBarWrap.classList.remove('is-hidden');
      var cur = isFinite(elVideo.currentTime) ? elVideo.currentTime : 0;
      var dur = (isFinite(elVideo.duration) && elVideo.duration > 0)
        ? elVideo.duration
        : (play.duration_secs || 0);
      var rem = Math.max(0, dur - cur);
      var pct = dur > 0 ? Math.max(0, Math.min(100, (cur / dur) * 100)) : 0;
      var bufPct = pct;
      try {
        if (dur > 0 && elVideo.buffered && elVideo.buffered.length > 0) {
          var bEnd = elVideo.buffered.end(elVideo.buffered.length - 1);
          bufPct = Math.max(pct, Math.min(100, (bEnd / dur) * 100));
        }
      } catch (e) {}

      elOsdBarFill.style.width = pct.toFixed(2) + '%';
      elOsdBarBuf.style.width = bufPct.toFixed(2) + '%';
      elOsdBarNib.style.left = pct.toFixed(2) + '%';
      if ((p.osdFocus === 'bar' || p.seekOffset !== 0) && !p.drawer) {
        elOsdBarNib.classList.add('is-visible');
      } else {
        elOsdBarNib.classList.remove('is-visible');
      }

      var longFmt = dur >= 3600;
      var leftHtml = '<span class="osd-elapsed">' + escapeHtml(formatDuration(cur, longFmt)) + '</span>';
      if (dur > 0) {
        leftHtml += '<span class="osd-total"> / ' + escapeHtml(formatDuration(dur, longFmt)) + '</span>';
      }
      elOsdTimesLeft.innerHTML = leftHtml;

      var rightHtml = '';
      if (stateLabel) {
        rightHtml += '<span class="osd-time-stat' + (stateAccent ? ' is-accent' : '') + '">' + escapeHtml(stateLabel) + '</span>';
      }
      if (dur > 0) {
        rightHtml += '<span class="osd-time-stat">−' + escapeHtml(formatDuration(rem, longFmt)) + '</span>';
        var endsStr = formatEndsAt(rem);
        if (endsStr) {
          rightHtml += '<span class="osd-time-stat is-dim">' + escapeHtml(endsStr) + '</span>';
        }
      }
      elOsdTimesRight.innerHTML = rightHtml;
    }

    /* Refresh Play/Pause pill icon and text */
    var ppBtn = elOsdActions.querySelector('[data-osd-act="0"]');
    if (ppBtn) {
      var ppImg = ppBtn.getElementsByTagName('img')[0];
      var ppSpan = ppBtn.getElementsByTagName('span')[0];
      if (ppImg) ppImg.src = elVideo.paused ? 'assets/icons/osd_play.png' : 'assets/icons/osd_pause.png';
      if (ppSpan) ppSpan.textContent = elVideo.paused ? 'Play' : 'Pause';
    }

    if (p.osdFocus === 'bar' && !p.drawer && !isLive) {
      elOsdSeekHint.classList.remove('is-hidden');
    } else {
      elOsdSeekHint.classList.add('is-hidden');
    }
  }

  function showOsd(autoHide, focusMode) {
    var p = state.player;
    if (!p.active || p.errorState) return;
    p.osdVisible = true;
    if (focusMode) p.osdFocus = focusMode;
    updateOsdDom();
    elOsd.classList.remove('is-hidden');
    updateFocus();

    if (p.osdTimer) clearTimeout(p.osdTimer);
    if (autoHide && !elVideo.paused && !p.drawer) {
      p.osdTimer = setTimeout(function () {
        if (p.active && !elVideo.paused && !p.drawer) {
          hideOsd();
        }
      }, OSD_HIDE_MS);
    }
  }

  function hideOsd() {
    var p = state.player;
    if (p.osdTimer) { clearTimeout(p.osdTimer); p.osdTimer = null; }
    var hadDrawer = !!p.drawer;
    p.osdVisible = false;
    p.drawer = null;
    elOsdDrawer.classList.add('is-hidden');
    elOsd.classList.add('is-hidden');
    if (hadDrawer) {
      elOsdDrawer.innerHTML = '';
      buildOsdActions(); /* drop the stale opener highlight */
    }
    /* The OSD hands the keys back to a visible Up-next card. */
    if (p.active && state.layer === 'player' && p.upnext.visible) updateFocus();
  }

  function togglePlayPause() {
    var p = state.player;
    if (!p.active || p.errorState) return;
    /* With the Up-next card up (and the OSD down) the card keeps the remote. */
    var cardOwnsKeys = p.upnext.visible && !p.osdVisible;
    if (elVideo.paused) {
      var pr = elVideo.play();
      if (pr && typeof pr.catch === 'function') pr.catch(function () {});
      if (!cardOwnsKeys) showOsd(true);
    } else {
      elVideo.pause();
      sendProgress('pause');
      if (!cardOwnsKeys) showOsd(false);
    }
    updateOsdDom();
    if (cardOwnsKeys) renderUpNextCount();
  }

  function seekWithEscalation(dir) {
    var p = state.player;
    if (!p.active || !p.play || p.play.live || p.errorState) return;
    var now = Date.now();
    if (p.seekDir === dir && (now - p.seekLastAt) < SEEK_REPEAT_MS) {
      p.seekStreak++;
    } else {
      p.seekDir = dir;
      p.seekStreak = 1;
    }
    p.seekLastAt = now;
    var step = p.seekStreak >= 3 ? 30 : 10;
    seekRelative(dir * step);
  }

  function seekRelative(deltaSecs) {
    var p = state.player;
    if (!p.active || !p.play || p.play.live || p.errorState) return;
    var dur = (isFinite(elVideo.duration) && elVideo.duration > 0) ? elVideo.duration : (p.play.duration_secs || 0);
    var cur = isFinite(elVideo.currentTime) ? elVideo.currentTime : 0;
    var target = Math.max(0, cur + deltaSecs);
    if (dur > 0) target = Math.min(dur - 1, target);
    try { elVideo.currentTime = target; } catch (e) {}
    checkUpNext();

    p.seekOffset += deltaSecs;
    if (p.seekTimer) clearTimeout(p.seekTimer);
    p.seekTimer = setTimeout(function () {
      p.seekOffset = 0;
      p.seekStreak = 0;
      if (p.active && p.osdVisible) updateOsdDom();
    }, SEEK_HOLD_MS);

    showOsd(true);
  }

  function openOsdDrawer(kind, openerIdx) {
    var p = state.player;
    var items = [];
    var activeIdx = 0;

    if (kind === 'audio') {
      var at = elVideo.audioTracks;
      if (at && at.length > 0) {
        for (var ai = 0; ai < at.length; ai++) {
          var lbl = at[ai].label || at[ai].language || ('Track ' + (ai + 1));
          if (at[ai].enabled) activeIdx = ai;
          items.push({ value: ai, label: lbl, active: !!at[ai].enabled });
        }
      } else {
        items.push({ value: 0, label: 'Default audio track', active: true });
      }
    } else if (kind === 'subtitles') {
      items.push({ value: -1, label: 'Off', active: p.selectedSubIdx === -1 });
      var tt = elVideo.textTracks;
      if (tt && tt.length > 0) {
        for (var ti = 0; ti < tt.length; ti++) {
          var sLbl = tt[ti].label || tt[ti].language || ('Subtitle ' + (ti + 1));
          var isAct = p.selectedSubIdx === ti;
          if (isAct) activeIdx = ti + 1;
          items.push({ value: ti, label: sLbl, active: isAct });
        }
      }
      if (p.selectedSubIdx >= 0 && p.play && !p.play.live) {
        items.push({ value: 'sync', action: 'sync', label: p.syncingSubtitles ? 'Syncing subtitle…' : 'Auto-sync subtitle', active: false });
        items.push({ value: 'offset', action: 'offset', label: 'Subtitle delay', val: formatSubOffset(p.subOffset), active: false });
      }
      if (p.play && p.play.can_find_subtitles) {
        items.push({ value: 'find', action: 'find', label: p.findingSubtitles ? 'Searching subtitles…' : 'Find subtitles', active: false });
      }
      if (!p.play || !p.play.live) {
        items.push({ value: 'style', action: 'style', label: 'Subtitle style', val: subStyleOptionLabel('size', subStyle.size) + ' · ' + subStyleOptionLabel('background', subStyle.background), active: false });
      }
    } else if (kind === 'substyle') {
      for (var si = 0; si < SUB_STYLE_DEFS.length; si++) {
        var sd = SUB_STYLE_DEFS[si];
        items.push({
          value: sd.key,
          action: 'substyle',
          label: sd.label,
          val: subStyleOptionLabel(sd.key, subStyle[sd.key]),
          active: false
        });
      }
    } else if (kind === 'channels') {
      for (var ci = 0; ci < p.liveChannels.length; ci++) {
        var ch = p.liveChannels[ci];
        var isCurr = ci === p.liveChanIdx;
        if (isCurr) activeIdx = ci;
        items.push({
          value: ci,
          num: (ch.num !== undefined && ch.num !== null && ch.num !== 0) ? String(ch.num) : String(ci + 1),
          logo: resolveUrl(ch.icon),
          label: ch.name || ('Channel ' + (ci + 1)),
          now: ch.now && ch.now.title ? ch.now.title : (typeof ch.now === 'string' ? ch.now : ''),
          active: isCurr
        });
      }
    }

    p.drawer = kind;
    p.drawerOpenerIdx = typeof openerIdx === 'number' ? openerIdx : p.actionIdx;
    p.drawerItems = items;
    p.drawerIdx = activeIdx;
    var maxRows = kind === 'channels' ? 7 : 8;
    p.drawerTop = activeIdx >= maxRows ? (activeIdx - maxRows + 1) : 0;
    if (p.osdTimer) { clearTimeout(p.osdTimer); p.osdTimer = null; }

    var openerAct = p.actions[p.drawerOpenerIdx];
    var panelW = kind === 'channels' ? 720 : 640;
    var leftX = openerAct ? openerAct.x : 96;
    if (leftX > 1920 - 96 - panelW) leftX = 1920 - 96 - panelW;

    var titleMap = { audio: 'Audio', subtitles: 'Subtitles', substyle: 'Subtitle Style', channels: 'Channels' };
    var html = '<div class="osd-picker-head">' + escapeHtml(titleMap[kind] || '') + '</div>';
    html += '<div class="osd-picker-clip"><div class="osd-picker-track" id="osd-drawer-track">';

    if (kind === 'channels') {
      for (var j = 0; j < items.length; j++) {
        var it = items[j];
        html += '<div class="osd-picker-ch' + (it.active ? ' is-selected' : '') + '" data-osd-didx="' + j + '">';
        html += '<div class="osd-ch-num">' + escapeHtml(it.num) + '</div>';
        html += '<div class="osd-ch-logo">';
        if (it.logo) {
          html += '<img src="' + escapeHtml(it.logo) + '" alt="" onerror="this.style.display=\'none\'">';
        }
        html += '</div>';
        html += '<div class="osd-ch-info">';
        html += '<div class="osd-ch-name">' + escapeHtml(it.label) + '</div>';
        if (it.now) {
          html += '<div class="osd-ch-now">' + escapeHtml(it.now) + '</div>';
        }
        html += '</div>';
        if (it.active) html += svgCheckHtml();
        html += '</div>';
      }
    } else {
      for (var k = 0; k < items.length; k++) {
        var row = items[k];
        html += '<div class="osd-picker-row' + (row.active ? ' is-selected' : '') + (row.action ? ' is-action' : '') + '" data-osd-didx="' + k + '">';
        html += '<span class="osd-picker-row-label">' + escapeHtml(row.label) + '</span>';
        if (row.val) html += '<span class="osd-picker-row-val">' + escapeHtml(row.val) + '</span>';
        if (row.active) html += svgCheckHtml();
        html += '</div>';
      }
    }
    html += '</div></div>';

    elOsdDrawer.className = 'osd-picker' + (kind === 'channels' ? ' is-channels' : '');
    elOsdDrawer.style.left = leftX + 'px';
    elOsdDrawer.innerHTML = html;
    elOsdDrawer.classList.remove('is-hidden');

    buildOsdActions();
    updateOsdDom();
    updateFocus();
  }

  function closeOsdDrawer() {
    state.player.drawer = null;
    elOsdDrawer.classList.add('is-hidden');
    elOsdDrawer.innerHTML = '';
    buildOsdActions();
    showOsd(true, 'buttons');
  }

  function selectOsdDrawerItem(idx) {
    var p = state.player;
    var it = p.drawerItems[idx];
    if (!it) return;

    if (p.drawer === 'audio') {
      var at = elVideo.audioTracks;
      if (at && at.length > 0) {
        for (var i = 0; i < at.length; i++) {
          at[i].enabled = (i === it.value);
        }
      }
      showToast('Audio: ' + it.label, true);
      closeOsdDrawer();
    } else if (p.drawer === 'subtitles') {
      if (it.action === 'sync') {
        syncCurrentSubtitle();
        return;
      }
      if (it.action === 'offset') {
        adjustSubtitleOffset(0.5);
        var keepOffIdx = idx;
        openOsdDrawer('subtitles', p.drawerOpenerIdx);
        state.player.drawerIdx = keepOffIdx;
        updateFocus();
        return;
      }
      if (it.action === 'find') {
        findSubtitlesViaBazarr(false);
        return;
      }
      if (it.action === 'style') {
        openOsdDrawer('substyle', p.drawerOpenerIdx);
        return;
      }
      p.userChoseSubtitle = true;
      applyActiveSubtitleTrack(it.value);
      showToast('Subtitles: ' + it.label, true);
      closeOsdDrawer();
    } else if (p.drawer === 'substyle') {
      cycleSubStyle(it.value, 1);
      var keepIdx = idx;
      openOsdDrawer('substyle', p.drawerOpenerIdx);
      state.player.drawerIdx = keepIdx;
      updateFocus();
    } else if (p.drawer === 'channels') {
      var chIdx = it.value;
      var ch = p.liveChannels[chIdx];
      closeOsdDrawer();
      if (ch) zapToLiveChannel(chIdx);
    }
  }

  function findSubtitlesViaBazarr(auto) {
    var p = state.player;
    if (!p.play || !p.play.item || !p.play.can_find_subtitles) {
      if (!auto) closeOsdDrawer();
      return;
    }
    if (p.findingSubtitles) {
      if (!auto) {
        showToast('Already searching for subtitles…', true);
        closeOsdDrawer();
      }
      return;
    }

    p.findingSubtitles = true;
    if (!auto) {
      closeOsdDrawer();
      showToast('Searching for subtitles…', true);
    }

    var sessionId = p.play.play_session_id;
    var source = p.play.item.source || 'jf';
    var kind = p.play.item.kind;
    var id = p.play.item.id;
    var path = '/api/subtitles/find/' + encodeURIComponent(source) + '/' + encodeURIComponent(kind) + '/' + encodeURIComponent(id);

    /* Bazarr search + Jellyfin refresh can take several seconds */
    apiRequest('POST', path, null, 35000, function (err, resp) {
      var cur = state.player;
      /* Ignore results if the user stopped or switched to another video */
      if (!cur.play || cur.play.play_session_id !== sessionId) return;
      cur.findingSubtitles = false;

      if (err) {
        if (!auto) showToast('Subtitle search failed', true);
        return;
      }

      var added = (resp && resp.added) ? resp.added : [];
      if (added.length === 0) {
        if (!auto) showToast((resp && resp.message) ? resp.message : 'No subtitles found', true);
        return;
      }

      if (!cur.play.subtitles) cur.play.subtitles = [];
      var subs = cur.play.subtitles;

      /* Existing <track> sources, so we never append the same subtitle twice */
      var existingSrc = {};
      var trs = elVideo.querySelectorAll('track');
      for (var ei = 0; ei < trs.length; ei++) {
        existingSrc[trs[ei].getAttribute('src') || ''] = true;
      }

      var pref = preferredSubtitleLang(cur.play);
      var newTrackIdx = -1;
      var matchedTrackIdx = -1;
      for (var a = 0; a < added.length; a++) {
        var sub = added[a];
        var dup = false;
        for (var s = 0; s < subs.length; s++) {
          if ((sub.index !== undefined && subs[s].index === sub.index) || (sub.url && subs[s].url === sub.url)) {
            dup = true;
            break;
          }
        }
        if (!dup) subs.push(sub);

        var src = resolveUrl(sub.url);
        if (existingSrc[src]) continue;
        existingSrc[src] = true;

        var idx = elVideo.textTracks ? elVideo.textTracks.length : 0;
        if (newTrackIdx === -1) {
          newTrackIdx = idx;
        }
        var subLabel = sub.label || sub.title || sub.lang || sub.language || ('Subtitle ' + (a + 1));
        var subLang = sub.lang || sub.language || 'en';
        if (matchedTrackIdx === -1 && subtitleMatchesLang(subLang, subLabel, pref)) {
          matchedTrackIdx = idx;
        }
        var tr = document.createElement('track');
        tr.kind = 'subtitles';
        tr.label = subLabel;
        tr.srclang = subLang;
        tr.src = src;
        tr.addEventListener('load', renderActiveSubtitleCues);
        elVideo.appendChild(tr);
      }

      if (elVideo.textTracks) {
        if (auto) {
          if (!cur.userChoseSubtitle) {
            var pick = matchedTrackIdx !== -1 ? matchedTrackIdx : findMatchingSubtitleTrackIndex(pref);
            if (pick !== -1) {
              applyActiveSubtitleTrack(pick);
              showToast('Subtitles: ' + subtitleLangLabel(pref), true);
            }
          }
        } else {
          var manualPick = matchedTrackIdx !== -1 ? matchedTrackIdx : newTrackIdx;
          if (manualPick !== -1) {
            applyActiveSubtitleTrack(manualPick);
          }
        }
      }

      buildOsdActions();
      if (!auto) showToast(resp.message || 'Subtitles added', true);
    });
  }

  function syncCurrentSubtitle() {
    var p = state.player;
    if (!p.play || !p.play.item || p.play.live || p.selectedSubIdx < 0) {
      closeOsdDrawer();
      return;
    }
    var subs = p.play.subtitles || [];
    var sub = subs[p.selectedSubIdx];
    if (!sub || !sub.url) {
      showToast('Cannot sync this subtitle track', true);
      closeOsdDrawer();
      return;
    }
    if (p.syncingSubtitles) {
      showToast('Already syncing subtitle…', true);
      closeOsdDrawer();
      return;
    }

    p.syncingSubtitles = true;
    closeOsdDrawer();
    showToast('Syncing subtitle…', true);

    var sessionId = p.play.play_session_id;
    var source = p.play.item.source || 'jf';
    var kind = p.play.item.kind;
    var id = p.play.item.id;
    var path = '/api/subtitles/sync/' + encodeURIComponent(source) + '/' + encodeURIComponent(kind) + '/' + encodeURIComponent(id);
    var body = {
      url: sub.url,
      position_secs: (elVideo && typeof elVideo.currentTime === 'number' && isFinite(elVideo.currentTime)) ? elVideo.currentTime : 0
    };

    apiRequest('POST', path, body, 45000, function (err, resp) {
      var cur = state.player;
      if (!cur.play || cur.play.play_session_id !== sessionId) return;
      cur.syncingSubtitles = false;

      if (err || !resp) {
        showToast('Subtitle sync failed', true);
        return;
      }

      if (resp.status !== 'synced' || !resp.url) {
        showToast(resp.message || 'Could not sync subtitle', true);
        return;
      }

      if (!cur.play.subtitles) cur.play.subtitles = [];
      var baseLabel = sub.label || sub.title || sub.lang || sub.language || 'Subtitle';
      baseLabel = baseLabel.replace(/\s*·\s*Synced$/, '');
      var syncedLabel = baseLabel + ' · Synced';
      var syncedSub = {
        index: -1000 - cur.play.subtitles.length,
        lang: sub.lang || sub.language || 'en',
        title: syncedLabel,
        url: resp.url
      };
      cur.play.subtitles.push(syncedSub);

      var newTrackIdx = elVideo.textTracks ? elVideo.textTracks.length : 0;
      var tr = document.createElement('track');
      tr.kind = 'subtitles';
      tr.label = syncedLabel;
      tr.srclang = syncedSub.lang;
      tr.src = resolveUrl(resp.url);
      tr.addEventListener('load', renderActiveSubtitleCues);
      elVideo.appendChild(tr);

      applyActiveSubtitleTrack(newTrackIdx);
      buildOsdActions();
      showToast(resp.message || 'Subtitle synced', true);
    });
  }

  function liveChanId(ch) {
    if (!ch) return '';
    if (ch.stream_id !== undefined && ch.stream_id !== null) return String(ch.stream_id);
    if (ch.id !== undefined && ch.id !== null) return String(ch.id);
    if (ch.item && ch.item.id !== undefined) return String(ch.item.id);
    return '';
  }

  function zapToLiveChannel(chIdx) {
    var p = state.player;
    if (!p.liveChannels || p.liveChannels.length === 0) return;
    var n = p.liveChannels.length;
    var nextIdx = ((chIdx % n) + n) % n;
    var ch = p.liveChannels[nextIdx];
    if (!ch) return;
    startPlayback({ source: 'live', kind: 'channel', id: liveChanId(ch) }, p.liveChannels, nextIdx);
  }

  /* ---- Up-next card (spec §3) ----
     Appears for an episode with next, profile autoplay on and a known duration of at
     least 120 s once 30 s or less remain. A 1 s timer (not timeupdate, so it ticks
     steadily) counts 10 → 0; the countdown holds while the video is paused. 0, Play now
     or a real EOF advance; Cancel hides it for the rest of this episode; seeking back out
     of the lead window hides and re-arms it. Works with the Android NativeVideo shim: it
     only reads currentTime / duration / paused and listens to timeupdate / ended. */
  function playerDuration() {
    var p = state.player;
    if (isFinite(elVideo.duration) && elVideo.duration > 0) return elVideo.duration;
    return (p.play && p.play.duration_secs) || 0;
  }

  function upNextEligible() {
    var p = state.player;
    return !!(p.active && !p.errorState && p.play && !p.play.live && p.play.autoplay &&
      p.play.next && p.play.next.item && playerDuration() >= UP_NEXT_MIN_DURATION_SECS);
  }

  function checkUpNext() {
    var p = state.player;
    var u = p.upnext;
    if (!upNextEligible()) {
      if (u.visible) hideUpNext();
      return;
    }
    var cur = isFinite(elVideo.currentTime) ? elVideo.currentTime : 0;
    var remaining = playerDuration() - cur;
    if (u.visible) {
      if (remaining > UP_NEXT_LEAD_SECS + 1) hideUpNext(); /* sought back: re-arm */
      return;
    }
    if (u.cancelled) return;
    if (remaining <= UP_NEXT_LEAD_SECS && remaining > -1) showUpNext();
  }

  function stopUpNextTimer() {
    var u = state.player.upnext;
    if (u.timer) { clearInterval(u.timer); u.timer = null; }
  }

  function renderUpNextCount() {
    var el = document.getElementById('upnext-count');
    if (!el) return;
    var u = state.player.upnext;
    el.textContent = 'Playing in ' + u.countdown;
    if (elVideo.paused) el.classList.add('is-paused');
    else el.classList.remove('is-paused');
  }

  function showUpNext() {
    var p = state.player;
    var u = p.upnext;
    var next = p.play.next;
    u.visible = true;
    u.countdown = UP_NEXT_COUNTDOWN_SECS;
    u.focus = 0;
    var thumb = next.thumb ? resolveUrl(next.thumb) : '';
    var thumbEl = document.getElementById('upnext-thumb');
    if (thumbEl) {
      thumbEl.innerHTML = thumb
        ? '<img src="' + escapeHtml(thumb) + '" alt="">'
        : '<div class="upnext-thumb-ph">' + escapeHtml(next.label || '') + '</div>';
      var thumbImg = thumbEl.getElementsByTagName('img')[0];
      if (thumbImg) {
        thumbImg.addEventListener('error', function () {
          thumbEl.innerHTML = '<div class="upnext-thumb-ph">' + escapeHtml(next.label || '') + '</div>';
        });
      }
    }
    var titleEl = document.getElementById('upnext-title');
    if (titleEl) {
      var parts = [];
      if (next.label) parts.push(next.label);
      if (next.title) parts.push(next.title);
      titleEl.textContent = parts.join(' · ');
    }
    var showEl = document.getElementById('upnext-show');
    if (showEl) showEl.textContent = next.show_title || '';
    renderUpNextCount();
    if (p.osdVisible) hideOsd(); /* also closes any open OSD drawer */
    stopUpNextTimer();
    u.timer = setInterval(function () {
      if (!u.visible || !p.active) { stopUpNextTimer(); return; }
      if (elVideo.paused) { renderUpNextCount(); return; }
      u.countdown--;
      if (u.countdown <= 0) {
        advanceToNext();
        return;
      }
      renderUpNextCount();
    }, 1000);
    updateFocus();
  }

  function hideUpNext() {
    var u = state.player.upnext;
    stopUpNextTimer();
    u.visible = false;
    syncUpNextDom();
    if (state.layer === 'player') updateFocus();
  }

  function cancelUpNext() {
    state.player.upnext.cancelled = true;
    hideUpNext();
  }

  function resetUpNext() {
    var u = state.player.upnext;
    stopUpNextTimer();
    u.visible = false;
    u.cancelled = false;
    u.focus = 0;
    syncUpNextDom();
  }

  /* Card placement: hidden behind an open OSD drawer, lifted above the OSD title block
     while the OSD is up, bottom-right otherwise. */
  function syncUpNextDom() {
    var p = state.player;
    var u = p.upnext;
    if (!u.visible || !p.active || p.errorState || p.drawer) {
      elUpNext.classList.add('is-hidden');
      return;
    }
    elUpNext.classList.remove('is-hidden');
    if (p.osdVisible) elUpNext.classList.add('is-over-osd');
    else elUpNext.classList.remove('is-over-osd');
  }

  /* Countdown 0, Play now, or EOF with the card up: one 'stop' carrying finished:true,
     then the next episode (startPlayback must not send a second 'stop'). */
  function advanceToNext() {
    var p = state.player;
    if (!p.active || !p.play || !p.play.next || !p.play.next.item) return;
    var nextItem = p.play.next.item;
    resetUpNext();
    if (p.progressTimer) { clearInterval(p.progressTimer); p.progressTimer = null; }
    sendProgress('stop', true);
    startPlayback(nextItem, null, undefined, true);
  }

  /* Video Element Event Hooks */
  elVideo.addEventListener('loadedmetadata', function () {
    var p = state.player;
    if (!p.active || !p.play || p.play.live || p.seekApplied) return;
    p.seekApplied = true;
    var resume = p.play.resume_secs || 0;
    var dur = isFinite(elVideo.duration) ? elVideo.duration : (p.play.duration_secs || 0);
    if (resume > 10 && (dur <= 0 || resume < dur - 10)) {
      try { elVideo.currentTime = resume; } catch (e) {}
    }
    updateOsdDom();
  });

  elVideo.addEventListener('playing', function () {
    elPlayerSpinner.classList.add('is-hidden');
    updateOsdDom();
  });

  elVideo.addEventListener('waiting', function () {
    if (state.player.active && !state.player.errorState) {
      elPlayerSpinner.classList.remove('is-hidden');
    }
  });

  elVideo.addEventListener('timeupdate', function () {
    if (!state.player.active) return;
    if (state.player.osdVisible) {
      updateOsdDom();
    }
    checkUpNext();
  });

  elVideo.addEventListener('ended', function () {
    var p = state.player;
    if (p.active && p.play && !p.play.live) {
      /* A real EOF advances only while the card is up and not cancelled; an EOF the
         card never saw (e.g. a dropped stream) stops exactly as before. */
      if (p.upnext.visible && !p.upnext.cancelled && p.play.next) {
        advanceToNext();
      } else {
        stopPlayback();
      }
    }
  });

  elVideo.addEventListener('error', function () {
    var p = state.player;
    if (!p.active || !p.play) return;
    if (!p.usedFallback && p.play.fallback_url) {
      p.usedFallback = true;
      elPlayerSpinner.classList.remove('is-hidden');
      beginVideoStream(resolveUrl(p.play.fallback_url));
      return;
    }
    showPlayerError('Unable to play stream', 'The TV could not decode this stream format.');
  });

  /* Strict No-Background-Playback on TV standby / app switch / page hide */
  document.addEventListener('visibilitychange', function () {
    if (document.hidden && state.player.active) {
      stopPlayback();
    }
  });
  window.addEventListener('pagehide', function () {
    if (state.player.active) stopPlayback();
  });

  /* ========================================================================
     SINGLE-FOCUS ENGINE & GPU SCROLL TRANSFORMS
     ======================================================================== */
  function clearAllFocus() {
    var focused = document.querySelectorAll('.is-focused');
    for (var i = 0; i < focused.length; i++) {
      focused[i].classList.remove('is-focused');
    }
  }

  function updateNavDom() {
    var pills = document.querySelectorAll('#top-nav [data-nav]');
    var pageIdx = NAV_PAGES.indexOf(state.page);
    for (var i = 0; i < pills.length; i++) {
      var idx = parseInt(pills[i].getAttribute('data-nav'), 10);
      if (idx === pageIdx) pills[i].classList.add('is-current');
      else pills[i].classList.remove('is-current');
    }
  }

  function updateFocus() {
    clearAllFocus();
    updateNavDom();

    /* 1. TOP NAV */
    if (state.layer === 'nav') {
      var navEl = document.querySelector('#top-nav [data-nav="' + state.navIndex + '"]');
      if (navEl) navEl.classList.add('is-focused');
      return;
    }

    /* 1b. PROFILE PICKER + PIN PAD */
    if (state.layer === 'profiles') {
      var pfEl = elProfilesOverlay.querySelector('[data-profile-idx="' + state.profiles.idx + '"]');
      if (pfEl) pfEl.classList.add('is-focused');
      return;
    }
    if (state.layer === 'pinpad') {
      var pkEl = elPinOverlay.querySelector('[data-pin-r="' + state.pin.row + '"][data-pin-c="' + state.pin.col + '"]');
      if (pkEl) pkEl.classList.add('is-focused');
      return;
    }

    /* 2. KEYBOARD */
    if (state.layer === 'keyboard') {
      var kEl = elKbOverlay.querySelector('[data-kb-r="' + state.kb.row + '"][data-kb-c="' + state.kb.col + '"]');
      if (kEl) kEl.classList.add('is-focused');
      return;
    }

    /* 3. DROPDOWN MODAL */
    if (state.layer === 'modal') {
      var m = state.modal;
      var mEl = elModalOverlay.querySelector('[data-modal-idx="' + m.idx + '"]');
      if (mEl) mEl.classList.add('is-focused');
      if (m.idx < m.topIdx) m.topIdx = m.idx;
      else if (m.idx >= m.topIdx + 10) m.topIdx = m.idx - 9;
      setTransform(document.getElementById('modal-list-track'), 'translate3d(0, ' + (-(m.topIdx * 56)) + 'px, 0)');
      return;
    }

    /* 4. SETTINGS */
    if (state.layer === 'settings') {
      if (state.settings.level !== 'info') {
        var sEl = elSettingsOverlay.querySelector('[data-set-idx="' + state.settings.idx + '"]');
        if (sEl) sEl.classList.add('is-focused');
      }
      return;
    }

    /* 5. PLAYER / OSD */
    if (state.layer === 'player') {
      var p = state.player;
      if (p.errorState) {
        var eBtn = elPlayerError.querySelector('[data-perr="' + p.errorBtnIdx + '"]');
        if (eBtn) eBtn.classList.add('is-focused');
        return;
      }
      syncUpNextDom();
      if (p.upnext.visible && !p.osdVisible) {
        var uBtn = elUpNext.querySelector('[data-upnext="' + p.upnext.focus + '"]');
        if (uBtn) uBtn.classList.add('is-focused');
        return;
      }
      if (!p.osdVisible) return;
      if (p.drawer) {
        var dEl = elOsdDrawer.querySelector('[data-osd-didx="' + p.drawerIdx + '"]');
        if (dEl) dEl.classList.add('is-focused');
        var maxVis = p.drawer === 'channels' ? 7 : 8;
        var rowStep = p.drawer === 'channels' ? 84 : 60;
        if (p.drawerIdx < p.drawerTop) p.drawerTop = p.drawerIdx;
        else if (p.drawerIdx >= p.drawerTop + maxVis) p.drawerTop = p.drawerIdx - maxVis + 1;
        setTransform(document.getElementById('osd-drawer-track'), 'translate3d(0, ' + (-(p.drawerTop * rowStep)) + 'px, 0)');
      } else if (p.osdFocus === 'buttons') {
        var aEl = elOsdActions.querySelector('[data-osd-act="' + p.actionIdx + '"]');
        if (aEl) aEl.classList.add('is-focused');
      }
      updateOsdDom();
      return;
    }

    /* 6. INFO OVERLAY */
    if (state.layer === 'info') {
      var inf = state.info;
      if (inf.zone === 'actions') {
        var actEl = elInfoOverlay.querySelector('[data-info-act="' + inf.actionIdx + '"]');
        if (actEl) actEl.classList.add('is-focused');
      } else if (inf.zone === 'seasons') {
        var seEl = elInfoOverlay.querySelector('[data-info-season="' + inf.seasonIdx + '"]');
        if (seEl) seEl.classList.add('is-focused');
      } else if (inf.zone === 'episodes') {
        var epEl = elInfoOverlay.querySelector('[data-info-ep="' + inf.episodeIdx + '"]');
        if (epEl) epEl.classList.add('is-focused');
        var maxEpOff = Math.max(0, inf.episodes.length - 5);
        var epOff = Math.min(maxEpOff, Math.max(0, inf.episodeIdx - 2));
        inf.epScroll = epOff * 368;
        setTransform(document.getElementById('info-ep-strip'), 'translate3d(' + (-inf.epScroll) + 'px, 0, 0)');
      }
      return;
    }

    /* 7. ACTIVE PAGE */
    if (state.page === 'home') {
      updateHomeFocus();
    } else if (state.page === 'jellyfin') {
      updateJellyfinFocus();
    } else if (state.page === 'trex') {
      updateTrexFocus();
    } else if (state.page === 'live') {
      updateLiveFocus();
    }
  }

  function updateHomeFocus() {
    var hs = document.getElementById('home-screen');
    var h = state.home;
    if (!hs || !h.data) return;

    var hasSpot = h.data.spotlight.length > 0;
    var isBrowsing = hasSpot && h.zone === 'rows' && h.rowIndex >= 1;

    if (isBrowsing) hs.classList.add('is-browsing');
    else hs.classList.remove('is-browsing');

    if (h.zone === 'spot' && hasSpot) {
      var sc = document.getElementById('spot-content');
      if (sc) sc.classList.add('is-focused');
    } else if (h.zone === 'rows' && h.data.rows.length > 0) {
      var ri = h.rowIndex;
      var ci = h.rowCols[ri] || 0;
      var cardEl = document.querySelector('[data-home-row="' + ri + '"][data-home-col="' + ci + '"]');
      if (cardEl) cardEl.classList.add('is-focused');
    }

    /* Vertical row stack scroll (exact app.rs set_focus math) */
    var track = document.getElementById('home-rows-track');
    var vScroll = 0;
    if (h.zone === 'rows' && (isBrowsing || !hasSpot)) {
      var avail = 1080 - 136 - 24;
      var bottom = homeRowTop(h.rowIndex) + homeRowHeight(h.rowIndex);
      var first = h.rowIndex;
      for (var k = 0; k <= h.rowIndex; k++) {
        if (bottom - homeRowTop(k) <= avail) {
          first = k;
          break;
        }
      }
      vScroll = homeRowTop(first);
    }
    setTransform(track, 'translate3d(0, ' + (-vScroll) + 'px, 0)');

    /* Per-row horizontal whole-card scroll + right-edge fade visibility */
    for (var r = 0; r < h.data.rows.length; r++) {
      var row = h.data.rows[r];
      var cw = row.kind === 'landscape' ? 340 : 191;
      var pitch = cw + 28;
      var sx = 0;
      if (h.zone === 'rows' && r === h.rowIndex) {
        var col = h.rowCols[r] || 0;
        sx = scrollToRange(h.rowScrolls[r] || 0, col, pitch, cw, 1728);
      }
      h.rowScrolls[r] = sx;
      setTransform(document.getElementById('home-strip-' + r), 'translate3d(' + (-sx) + 'px, 0, 0)');

      var fadeEl = document.getElementById('home-fade-' + r);
      if (fadeEl) {
        var contentW = row.items.length * pitch - 28;
        if (contentW - sx > 1729) fadeEl.classList.remove('is-hidden');
        else fadeEl.classList.add('is-hidden');
      }
    }
  }

  function updateJellyfinFocus() {
    var jf = state.jf;
    if (jf.zone === 'header') {
      var hEl = document.querySelector('[data-jf-hdr="' + jf.headerIdx + '"]');
      if (hEl) hEl.classList.add('is-focused');
    } else if (jf.items.length > 0) {
      var gEl = document.querySelector('[data-jf-idx="' + jf.gridIdx + '"]');
      if (gEl) gEl.classList.add('is-focused');
      var row = Math.floor(jf.gridIdx / WALL_COLS);
      if (row < jf.topRow) jf.topRow = row;
      else if (row >= jf.topRow + 2) jf.topRow = row - 1;
      setTransform(document.getElementById('jf-wall-track'), 'translate3d(0, ' + (-(jf.topRow * 359)) + 'px, 0)');

      var totalLoadedRows = Math.ceil(jf.items.length / WALL_COLS);
      if (row >= totalLoadedRows - 2 && jf.items.length < jf.total) {
        loadJellyfin(true);
      }
    }
    var totalRows = Math.ceil(Math.max(jf.total, jf.items.length) / WALL_COLS);
    var fade = document.getElementById('jf-bottom-fade');
    if (fade) {
      if (totalRows > jf.topRow + 2) fade.classList.remove('is-hidden');
      else fade.classList.add('is-hidden');
    }
  }

  function updateTrexFocus() {
    var t = state.trex;
    if (t.zone === 'header') {
      var hEl = document.querySelector('[data-trex-hdr="' + t.headerIdx + '"]');
      if (hEl) hEl.classList.add('is-focused');
    } else if (isTrexFiltered()) {
      if (t.searchItems.length > 0) {
        var gEl = document.querySelector('[data-trex-idx="' + t.gridIdx + '"]');
        if (gEl) gEl.classList.add('is-focused');
        var row = Math.floor(t.gridIdx / WALL_COLS);
        if (row < t.topRow) t.topRow = row;
        else if (row >= t.topRow + 2) t.topRow = row - 1;
        setTransform(document.getElementById('trex-wall-track'), 'translate3d(0, ' + (-(t.topRow * 359)) + 'px, 0)');
        var totalLoadedRows = Math.ceil(t.searchItems.length / WALL_COLS);
        if (row >= totalLoadedRows - 2 && t.searchItems.length < t.searchTotal) {
          loadTrexSearch(true);
        }
      }
    } else {
      var ri = t.browseRow;
      var ci = t.browseCols[ri] || 0;
      var cEl = document.querySelector('[data-trex-brow="' + ri + '"][data-trex-bcol="' + ci + '"]');
      if (cEl) cEl.classList.add('is-focused');
    }

    if (isTrexFiltered()) {
      var totalRows = Math.ceil(Math.max(t.searchTotal, t.searchItems.length) / WALL_COLS);
      var fade = document.getElementById('trex-bottom-fade');
      if (fade) {
        if (totalRows > t.topRow + 2) fade.classList.remove('is-hidden');
        else fade.classList.add('is-hidden');
      }
    } else {
      var bRows = getTrexBrowseRows();
      for (var r = 0; r < bRows.length; r++) {
        var sx = 0;
        if (t.zone === 'browse' && r === t.browseRow) {
          sx = scrollToRange(t.browseScrolls[r] || 0, t.browseCols[r] || 0, 219, 191, 1728);
        }
        t.browseScrolls[r] = sx;
        setTransform(document.getElementById('trex-strip-' + r), 'translate3d(' + (-sx) + 'px, 0, 0)');
        var rFade = document.getElementById('trex-fade-' + r);
        if (rFade) {
          var contentW = bRows[r].length * 219 - 28;
          if (contentW - sx > 1729) rFade.classList.remove('is-hidden');
          else rFade.classList.add('is-hidden');
        }
      }
    }
  }

  function updateLiveFocus() {
    var lv = state.live;
    if (lv.groupView) {
      var chEl = document.querySelector('[data-live-ch="' + lv.chanIdx + '"]');
      if (chEl) chEl.classList.add('is-focused');
      var cRow = Math.floor(lv.chanIdx / LIVE_GROUP_COLS);
      if (cRow < lv.chanTopRow) lv.chanTopRow = cRow;
      else if (cRow >= lv.chanTopRow + 3) lv.chanTopRow = cRow - 2;
      setTransform(document.getElementById('live-group-track'), 'translate3d(0, ' + (-(lv.chanTopRow * 230)) + 'px, 0)');
      return;
    }

    var d = lv.data;
    if (!d) return;

    if (lv.zone === 'fav') {
      var fEl = document.querySelector('[data-live-fav="' + lv.favIdx + '"]');
      if (fEl) fEl.classList.add('is-focused');
      lv.favScroll = scrollToRange(lv.favScroll || 0, lv.favIdx, 284, 256, 1728);
    } else if (lv.zone === 'groups') {
      var gEl = document.querySelector('[data-live-grp="' + lv.groupIdx + '"]');
      if (gEl) gEl.classList.add('is-focused');
      var gRow = Math.floor(lv.groupIdx / LIVE_CAT_COLS);
      var visRows = d.favourites.length > 0 ? 2 : 3;
      if (gRow < lv.groupTopRow) lv.groupTopRow = gRow;
      else if (gRow >= lv.groupTopRow + visRows) lv.groupTopRow = gRow - visRows + 1;
    }

    setTransform(document.getElementById('live-fav-strip'), 'translate3d(' + (-(lv.favScroll || 0)) + 'px, 0, 0)');
    setTransform(document.getElementById('live-cat-track'), 'translate3d(0, ' + (-(lv.groupTopRow * 224)) + 'px, 0)');

    var favFade = document.getElementById('live-fav-fade');
    if (favFade) {
      var favW = d.favourites.length * 284 - 28;
      if (favW - (lv.favScroll || 0) > 1729) favFade.classList.remove('is-hidden');
      else favFade.classList.add('is-hidden');
    }
  }

  /* ========================================================================
     REMOTE KEY HANDLERS BY LAYER
     ======================================================================== */
  function enterNav() {
    stopSpotTimer();
    state.layer = 'nav';
    var idx = NAV_PAGES.indexOf(state.page);
    state.navIndex = idx >= 0 ? idx : 0;
    updateFocus();
  }

  function handleNavKey(action) {
    if (action === 'left') {
      state.navIndex = Math.max(0, state.navIndex - 1);
      updateFocus();
    } else if (action === 'right') {
      state.navIndex = Math.min(4, state.navIndex + 1);
      updateFocus();
    } else if (action === 'back' && state.page === 'home') {
      /* Top of Home: Back leaves Ember (TV convention). */
      exitApp();
    } else if (action === 'back') {
      /* Top of another section: Back goes Home. */
      switchPage('home', false);
    } else if (action === 'down') {
      state.layer = 'page';
      updateFocus();
      if (state.page === 'home') resetSpotTimer();
    } else if (action === 'ok') {
      if (state.navIndex === 4) {
        openSettings();
      } else {
        switchPage(NAV_PAGES[state.navIndex], false);
      }
    }
  }

  function handleHomeKey(action) {
    var h = state.home;
    var d = h.data;
    if (!d) {
      if (action === 'up') enterNav();
      else if (action === 'back') exitApp();
      return;
    }

    if (h.zone === 'spot') {
      var nSpot = d.spotlight.length;
      if (action === 'left' && nSpot > 1) {
        h.spotIndex = (h.spotIndex - 1 + nSpot) % nSpot;
        updateSpotlightDom();
        resetSpotTimer();
      } else if (action === 'right' && nSpot > 1) {
        h.spotIndex = (h.spotIndex + 1) % nSpot;
        updateSpotlightDom();
        resetSpotTimer();
      } else if (action === 'up') {
        enterNav();
      } else if (action === 'back') {
        exitApp();
      } else if (action === 'down') {
        if (d.rows.length > 0) {
          stopSpotTimer();
          h.zone = 'rows';
          h.rowIndex = 0;
          h.rowCols[0] = 0;
          updateFocus();
        }
      } else if (action === 'ok') {
        if (d.spotlight[h.spotIndex]) openInfo(d.spotlight[h.spotIndex]);
      } else if (action === 'red') {
        if (d.spotlight[h.spotIndex]) toggleMyList(d.spotlight[h.spotIndex]);
      }
      return;
    }

    var row = d.rows[h.rowIndex];
    if (!row) { enterNav(); return; }
    var col = h.rowCols[h.rowIndex] || 0;

    if (action === 'left') {
      if (col > 0) {
        h.rowCols[h.rowIndex] = col - 1;
        updateFocus();
      }
    } else if (action === 'right') {
      if (col < row.items.length - 1) {
        h.rowCols[h.rowIndex] = col + 1;
        updateFocus();
      }
    } else if (action === 'up') {
      if (h.rowIndex > 0) {
        h.rowIndex--;
        h.rowCols[h.rowIndex] = 0;
        updateFocus();
      } else if (d.spotlight.length > 0) {
        h.zone = 'spot';
        updateFocus();
        resetSpotTimer();
      } else {
        enterNav();
      }
    } else if (action === 'down') {
      if (h.rowIndex < d.rows.length - 1) {
        h.rowIndex++;
        h.rowCols[h.rowIndex] = 0;
        updateFocus();
      }
    } else if (action === 'back') {
      if (d.spotlight.length > 0) {
        h.zone = 'spot';
        h.rowIndex = 0;
        updateFocus();
        resetSpotTimer();
      } else {
        enterNav();
      }
    } else if (action === 'ok') {
      if (row.items[col]) openInfo(row.items[col]);
    } else if (action === 'red') {
      if (row.items[col]) toggleMyList(row.items[col]);
    }
  }

  function handleJellyfinKey(action) {
    var jf = state.jf;
    if (jf.zone === 'header') {
      if (action === 'left') {
        jf.headerIdx = Math.max(0, jf.headerIdx - 1);
        updateFocus();
      } else if (action === 'right') {
        jf.headerIdx = Math.min(1, jf.headerIdx + 1);
        updateFocus();
      } else if (action === 'up') {
        enterNav();
      } else if (action === 'down') {
        if (jf.items.length > 0) {
          jf.zone = 'grid';
          updateFocus();
        }
      } else if (action === 'ok') {
        if (jf.headerIdx === 0 && jf.kind !== 'movie') {
          jf.kind = 'movie';
          loadJellyfin(false);
        } else if (jf.headerIdx === 1 && jf.kind !== 'show') {
          jf.kind = 'show';
          loadJellyfin(false);
        }
      } else if (action === 'back') {
        switchPage('home', false);
      }
      return;
    }

    var len = jf.items.length;
    if (len === 0) { jf.zone = 'header'; updateFocus(); return; }
    var col = jf.gridIdx % WALL_COLS;

    if (action === 'left') {
      if (col > 0) { jf.gridIdx--; updateFocus(); }
    } else if (action === 'right') {
      if (col < WALL_COLS - 1 && jf.gridIdx + 1 < len) { jf.gridIdx++; updateFocus(); }
    } else if (action === 'up') {
      if (jf.gridIdx >= WALL_COLS) {
        jf.gridIdx -= WALL_COLS;
        updateFocus();
      } else {
        jf.zone = 'header';
        jf.headerIdx = jf.kind === 'movie' ? 0 : 1;
        updateFocus();
      }
    } else if (action === 'down') {
      if (jf.gridIdx + WALL_COLS < len) {
        jf.gridIdx += WALL_COLS;
        updateFocus();
      } else if (Math.floor(jf.gridIdx / WALL_COLS) < Math.floor((len - 1) / WALL_COLS)) {
        jf.gridIdx = len - 1;
        updateFocus();
      }
    } else if (action === 'back') {
      jf.zone = 'header';
      jf.headerIdx = jf.kind === 'movie' ? 0 : 1;
      updateFocus();
    } else if (action === 'ok') {
      if (jf.items[jf.gridIdx]) openInfo(jf.items[jf.gridIdx]);
    } else if (action === 'red') {
      if (jf.items[jf.gridIdx]) toggleMyList(jf.items[jf.gridIdx]);
    }
  }

  function clearTrexFilters() {
    var t = state.trex;
    t.text = '';
    t.categoryId = '';
    t.categoryName = '';
    t.year = '';
    t.zone = 'browse';
    loadTrexBrowse();
  }

  function openTrexCategoryModal() {
    var t = state.trex;
    var cats = (t.browse && t.browse.categories) ? t.browse.categories : [];
    var items = [{ value: '', label: 'All categories', active: !t.categoryId }];
    for (var i = 0; i < cats.length; i++) {
      var id = String(cats[i].id);
      items.push({ value: id, label: cats[i].name || id, active: t.categoryId === id });
    }
    openDropdownModal('category', items, function (picked) {
      t.categoryId = picked.value;
      t.categoryName = picked.value ? picked.label : '';
      loadTrex(false);
    });
  }

  function openTrexYearModal() {
    var t = state.trex;
    var years = (t.browse && t.browse.years) ? t.browse.years : [];
    var items = [{ value: '', label: 'All years', active: !t.year }];
    for (var i = 0; i < years.length; i++) {
      var y = String(years[i]);
      items.push({ value: y, label: y, active: t.year === y });
    }
    openDropdownModal('year', items, function (picked) {
      t.year = picked.value;
      loadTrex(false);
    });
  }

  function handleTrexKey(action) {
    var t = state.trex;
    if (t.zone === 'header') {
      if (action === 'left') {
        t.headerIdx = Math.max(0, t.headerIdx - 1);
        updateFocus();
      } else if (action === 'right') {
        t.headerIdx = Math.min(4, t.headerIdx + 1);
        updateFocus();
      } else if (action === 'up') {
        enterNav();
      } else if (action === 'down') {
        if (isTrexFiltered()) {
          if (t.searchItems.length > 0) { t.zone = 'grid'; updateFocus(); }
        } else {
          if (getTrexBrowseRows().length > 0) { t.zone = 'browse'; updateFocus(); }
        }
      } else if (action === 'ok') {
        if (t.headerIdx === 0 && t.kind !== 'movie') {
          t.kind = 'movie';
          t.categoryId = ''; t.categoryName = '';
          loadTrex(false);
        } else if (t.headerIdx === 1 && t.kind !== 'show') {
          t.kind = 'show';
          t.categoryId = ''; t.categoryName = '';
          loadTrex(false);
        } else if (t.headerIdx === 2) {
          openKeyboard({
            mode: 'search',
            title: t.kind === 'movie' ? 'Search movies' : 'Search shows',
            placeholder: 'Movies and shows',
            doneLabel: 'Done',
            initialText: t.text,
            onSubmit: function (query) {
              t.text = query;
              loadTrex(false);
            }
          });
        } else if (t.headerIdx === 3) {
          openTrexCategoryModal();
        } else if (t.headerIdx === 4) {
          openTrexYearModal();
        }
      } else if (action === 'back') {
        if (isTrexFiltered()) {
          clearTrexFilters();
        } else {
          switchPage('home', false);
        }
      }
      return;
    }

    if (isTrexFiltered()) {
      var len = t.searchItems.length;
      if (len === 0) { t.zone = 'header'; updateFocus(); return; }
      var col = t.gridIdx % WALL_COLS;
      if (action === 'left') {
        if (col > 0) { t.gridIdx--; updateFocus(); }
      } else if (action === 'right') {
        if (col < WALL_COLS - 1 && t.gridIdx + 1 < len) { t.gridIdx++; updateFocus(); }
      } else if (action === 'up') {
        if (t.gridIdx >= WALL_COLS) { t.gridIdx -= WALL_COLS; updateFocus(); }
        else { t.zone = 'header'; updateFocus(); }
      } else if (action === 'down') {
        if (t.gridIdx + WALL_COLS < len) { t.gridIdx += WALL_COLS; updateFocus(); }
        else if (Math.floor(t.gridIdx / WALL_COLS) < Math.floor((len - 1) / WALL_COLS)) { t.gridIdx = len - 1; updateFocus(); }
      } else if (action === 'back') {
        clearTrexFilters();
      } else if (action === 'ok') {
        if (t.searchItems[t.gridIdx]) openInfo(t.searchItems[t.gridIdx]);
      } else if (action === 'red') {
        if (t.searchItems[t.gridIdx]) toggleMyList(t.searchItems[t.gridIdx]);
      }
      return;
    }

    var rows = getTrexBrowseRows();
    if (rows.length === 0) { t.zone = 'header'; updateFocus(); return; }
    var rItems = rows[t.browseRow] || [];
    var bCol = t.browseCols[t.browseRow] || 0;

    if (action === 'left') {
      if (bCol > 0) { t.browseCols[t.browseRow] = bCol - 1; updateFocus(); }
    } else if (action === 'right') {
      if (bCol < rItems.length - 1) { t.browseCols[t.browseRow] = bCol + 1; updateFocus(); }
    } else if (action === 'up') {
      if (t.browseRow > 0) { t.browseRow--; updateFocus(); }
      else { t.zone = 'header'; updateFocus(); }
    } else if (action === 'down') {
      if (t.browseRow < rows.length - 1) { t.browseRow++; updateFocus(); }
    } else if (action === 'back') {
      t.zone = 'header';
      updateFocus();
    } else if (action === 'ok') {
      if (rItems[bCol]) openInfo(rItems[bCol]);
    } else if (action === 'red') {
      if (rItems[bCol]) toggleMyList(rItems[bCol]);
    }
  }

  function handleLiveKey(action) {
    var lv = state.live;
    if (lv.groupView) {
      var chs = lv.groupView.channels;
      var len = chs.length;
      if (action === 'back') {
        lv.groupView = null;
        lv.zone = 'groups';
        renderLiveMain();
        return;
      }
      if (len === 0) { if (action === 'up') enterNav(); return; }
      var col = lv.chanIdx % LIVE_GROUP_COLS;
      if (action === 'left') {
        if (col > 0) { lv.chanIdx--; updateFocus(); }
      } else if (action === 'right') {
        if (col < LIVE_GROUP_COLS - 1 && lv.chanIdx + 1 < len) { lv.chanIdx++; updateFocus(); }
      } else if (action === 'up') {
        if (lv.chanIdx >= LIVE_GROUP_COLS) { lv.chanIdx -= LIVE_GROUP_COLS; updateFocus(); }
        else enterNav();
      } else if (action === 'down') {
        if (lv.chanIdx + LIVE_GROUP_COLS < len) { lv.chanIdx += LIVE_GROUP_COLS; updateFocus(); }
        else if (Math.floor(lv.chanIdx / LIVE_GROUP_COLS) < Math.floor((len - 1) / LIVE_GROUP_COLS)) { lv.chanIdx = len - 1; updateFocus(); }
      } else if (action === 'ok') {
        var ch = chs[lv.chanIdx];
        if (ch) startPlayback({ source: 'live', kind: 'channel', id: liveChanId(ch) }, chs, lv.chanIdx);
      }
      return;
    }

    var d = lv.data;
    if (!d) { if (action === 'up') enterNav(); return; }

    if (lv.zone === 'fav') {
      if (action === 'left') {
        if (lv.favIdx > 0) { lv.favIdx--; updateFocus(); }
      } else if (action === 'right') {
        if (lv.favIdx < d.favourites.length - 1) { lv.favIdx++; updateFocus(); }
      } else if (action === 'up') {
        enterNav();
      } else if (action === 'down') {
        if (d.groups.length > 0) { lv.zone = 'groups'; updateFocus(); }
      } else if (action === 'ok') {
        var fav = d.favourites[lv.favIdx];
        if (fav) startPlayback({ source: 'live', kind: 'channel', id: liveChanId(fav) }, d.favourites, lv.favIdx);
      } else if (action === 'back') {
        switchPage('home', false);
      }
      return;
    }

    var gLen = d.groups.length;
    if (gLen === 0) { enterNav(); return; }
    var gCol = lv.groupIdx % LIVE_CAT_COLS;

    if (action === 'left') {
      if (gCol > 0) { lv.groupIdx--; updateFocus(); }
    } else if (action === 'right') {
      if (gCol < LIVE_CAT_COLS - 1 && lv.groupIdx + 1 < gLen) { lv.groupIdx++; updateFocus(); }
    } else if (action === 'up') {
      if (lv.groupIdx >= LIVE_CAT_COLS) { lv.groupIdx -= LIVE_CAT_COLS; updateFocus(); }
      else if (d.favourites.length > 0) { lv.zone = 'fav'; updateFocus(); }
      else enterNav();
    } else if (action === 'down') {
      if (lv.groupIdx + LIVE_CAT_COLS < gLen) { lv.groupIdx += LIVE_CAT_COLS; updateFocus(); }
      else if (Math.floor(lv.groupIdx / LIVE_CAT_COLS) < Math.floor((gLen - 1) / LIVE_CAT_COLS)) { lv.groupIdx = gLen - 1; updateFocus(); }
    } else if (action === 'ok') {
      if (d.groups[lv.groupIdx]) openLiveGroup(d.groups[lv.groupIdx]);
    } else if (action === 'back') {
      if (d.favourites.length > 0) { lv.zone = 'fav'; updateFocus(); }
      else switchPage('home', false);
    }
  }

  function handleInfoKey(action) {
    var inf = state.info;
    if (action === 'back') {
      if (inf.zone !== 'actions') {
        inf.zone = 'actions';
        inf.actionIdx = inf.lastActionIdx;
        syncInfoCastCrossfade();
      } else {
        closeInfo();
      }
      return;
    }
    var d = inf.data;
    if (!d) return;

    if (action === 'red') {
      toggleMyList(inf.item, function (inList) {
        if (state.info.data === d) {
          d.in_my_list = inList;
          rebuildInfoActions();
          renderInfo();
        }
      });
      return;
    }

    if (inf.zone === 'actions') {
      var curAct = inf.actions[inf.actionIdx];
      if (action === 'left') {
        if (inf.actionIdx > 0) {
          inf.actionIdx--;
          inf.lastActionIdx = inf.actionIdx;
          syncInfoCastCrossfade();
        }
      } else if (action === 'right') {
        if (inf.actionIdx < inf.actions.length - 1) {
          inf.actionIdx++;
          inf.lastActionIdx = inf.actionIdx;
          syncInfoCastCrossfade();
        }
      } else if (action === 'down') {
        if (curAct && curAct.id === 'cast') {
          return; /* Cast stays on Cast while previewing cast row */
        }
        if (isInfoShow(d) && d.seasons && d.seasons.length > 0) {
          inf.zone = 'seasons';
          updateFocus();
        } else if (inf.episodes && inf.episodes.length > 0) {
          inf.zone = 'episodes';
          updateFocus();
        }
      } else if (action === 'ok' || (action === 'playpause' && curAct && curAct.id === 'play')) {
        executeInfoAction(curAct);
      }
      return;
    }

    if (inf.zone === 'seasons') {
      var sLen = (d.seasons && d.seasons.length) || 0;
      if (action === 'left') {
        if (inf.seasonIdx > 0) loadSeasonEpisodes(inf.seasonIdx - 1);
      } else if (action === 'right') {
        if (inf.seasonIdx < sLen - 1) loadSeasonEpisodes(inf.seasonIdx + 1);
      } else if (action === 'up') {
        inf.zone = 'actions';
        inf.actionIdx = inf.lastActionIdx;
        syncInfoCastCrossfade();
      } else if (action === 'down' || action === 'ok') {
        if (inf.episodes && inf.episodes.length > 0) {
          inf.zone = 'episodes';
          updateFocus();
        }
      }
      return;
    }

    if (inf.zone === 'episodes') {
      var eLen = inf.episodes.length;
      if (action === 'left') {
        if (inf.episodeIdx > 0) { inf.episodeIdx--; updateFocus(); }
      } else if (action === 'right') {
        if (inf.episodeIdx < eLen - 1) { inf.episodeIdx++; updateFocus(); }
      } else if (action === 'up') {
        inf.zone = (d.seasons && d.seasons.length > 0) ? 'seasons' : 'actions';
        updateFocus();
      } else if (action === 'ok' || action === 'playpause') {
        var ep = inf.episodes[inf.episodeIdx];
        if (ep) startPlayback(ep, null, -1);
      }
    }
  }

  function handleModalKey(action) {
    var m = state.modal;
    if (action === 'back') {
      closeModal();
    } else if (action === 'up') {
      if (m.idx > 0) { m.idx--; updateFocus(); }
    } else if (action === 'down') {
      if (m.idx < m.items.length - 1) { m.idx++; updateFocus(); }
    } else if (action === 'ok') {
      var picked = m.items[m.idx];
      var cb = m.onSelect;
      closeModal();
      if (picked && cb) cb(picked);
    }
  }

  function handleKeyboardKey(action, rawEvent) {
    var kb = state.kb;
    if (action === 'back') {
      if (rawEvent && rawEvent.keyCode === 8) {
        kb.text = kb.text.slice(0, -1);
        updateKbTextDom();
      } else {
        closeKeyboard();
      }
      return;
    }
    var rowLen = kb.row === 4 ? 4 : 10;
    if (action === 'left') {
      kb.col = (kb.col - 1 + rowLen) % rowLen;
      updateFocus();
    } else if (action === 'right') {
      kb.col = (kb.col + 1) % rowLen;
      updateFocus();
    } else if (action === 'up') {
      if (kb.row === 4) {
        var upMap = [1, 4, 6, 8];
        kb.row = 3;
        kb.col = upMap[kb.col] || 0;
        updateFocus();
      } else if (kb.row > 0) {
        kb.row--;
        updateFocus();
      }
    } else if (action === 'down') {
      if (kb.row < 3) {
        kb.row++;
        updateFocus();
      } else if (kb.row === 3) {
        kb.row = 4;
        if (kb.col <= 3) kb.col = 0;
        else if (kb.col <= 5) kb.col = 1;
        else if (kb.col <= 7) kb.col = 2;
        else kb.col = 3;
        updateFocus();
      }
    } else if (action === 'ok') {
      pressKbKey(kb.row, kb.col);
    } else if (rawEvent && rawEvent.key && rawEvent.key.length === 1 && !rawEvent.ctrlKey && !rawEvent.metaKey && !rawEvent.altKey) {
      kb.text += rawEvent.key;
      updateKbTextDom();
    }
  }

  function handleSettingsKey(action) {
    var s = state.settings;
    if (action === 'back') {
      if (s.level === 'confirmDelete') {
        executeProfileSetting('p_delete_cancel');
      } else if (s.level !== 'root') {
        s.level = 'root';
        renderSettings();
        s.idx = Math.min(s.parentIdx, Math.max(0, s.rows.length - 1));
        updateFocus();
      } else {
        closeSettings();
      }
      return;
    }
    if (s.level === 'info') return;
    if (action === 'up') {
      if (s.idx > 0) { s.idx--; updateFocus(); }
    } else if (action === 'down') {
      if (s.idx < s.rows.length - 1) { s.idx++; updateFocus(); }
    } else if (action === 'left') {
      executeSettingsItem(s.idx, -1);
    } else if (action === 'right') {
      executeSettingsItem(s.idx, 1);
    } else if (action === 'ok') {
      executeSettingsItem(s.idx);
    }
  }

  function handlePlayerKey(action) {
    var p = state.player;
    if (p.errorState) {
      if (action === 'left' || action === 'right') {
        p.errorBtnIdx = p.errorBtnIdx === 0 ? 1 : 0;
        updateFocus();
      } else if (action === 'back') {
        stopPlayback();
      } else if (action === 'ok') {
        if (p.errorBtnIdx === 0 && p.item) {
          startPlayback(p.item, p.liveChannels, p.liveChanIdx);
        } else {
          stopPlayback();
        }
      }
      return;
    }

    if (action === 'stop') {
      stopPlayback();
      return;
    }
    if (action === 'playpause') {
      togglePlayPause();
      return;
    }
    if (action === 'rw') {
      seekRelative(-30);
      return;
    }
    if (action === 'ff') {
      seekRelative(30);
      return;
    }
    if (action === 'ch_up' && p.play && p.play.live) {
      zapToLiveChannel(p.liveChanIdx + 1);
      return;
    }
    if (action === 'ch_down' && p.play && p.play.live) {
      zapToLiveChannel(p.liveChanIdx - 1);
      return;
    }

    /* Up-next card up and OSD down: the card owns Left/Right/OK/Back (Back = Cancel).
       Up/Down/Info fall through and raise the OSD, which then owns the keys. */
    if (p.upnext.visible && !p.osdVisible) {
      if (action === 'left' || action === 'right') {
        p.upnext.focus = action === 'left' ? 0 : 1;
        updateFocus();
        return;
      }
      if (action === 'ok') {
        if (p.upnext.focus === 0) advanceToNext();
        else cancelUpNext();
        return;
      }
      if (action === 'back') {
        cancelUpNext();
        return;
      }
    }

    /* Picker open */
    if (p.drawer) {
      if (p.drawer === 'substyle') {
        if (action === 'back') {
          openOsdDrawer('subtitles', p.drawerOpenerIdx);
        } else if (action === 'up') {
          if (p.drawerIdx > 0) { p.drawerIdx--; updateFocus(); }
        } else if (action === 'down') {
          if (p.drawerIdx < p.drawerItems.length - 1) { p.drawerIdx++; updateFocus(); }
        } else if (action === 'left' || action === 'right' || action === 'ok') {
          var stItem = p.drawerItems[p.drawerIdx];
          if (stItem) {
            cycleSubStyle(stItem.value, action === 'left' ? -1 : 1);
            var keep = p.drawerIdx;
            openOsdDrawer('substyle', p.drawerOpenerIdx);
            state.player.drawerIdx = keep;
            updateFocus();
          }
        }
        return;
      }
      if (p.drawer === 'subtitles') {
        var curSubItem = p.drawerItems[p.drawerIdx];
        if (curSubItem && curSubItem.action === 'offset' && (action === 'left' || action === 'right')) {
          adjustSubtitleOffset(action === 'left' ? -0.5 : 0.5);
          var keepSubIdx = p.drawerIdx;
          openOsdDrawer('subtitles', p.drawerOpenerIdx);
          state.player.drawerIdx = keepSubIdx;
          updateFocus();
          return;
        }
      }
      if (action === 'back' || action === 'left') {
        closeOsdDrawer();
      } else if (action === 'up') {
        if (p.drawerIdx > 0) { p.drawerIdx--; updateFocus(); }
      } else if (action === 'down') {
        if (p.drawerIdx < p.drawerItems.length - 1) { p.drawerIdx++; updateFocus(); }
      } else if (action === 'ok') {
        selectOsdDrawerItem(p.drawerIdx);
      }
      return;
    }

    /* OSD hidden */
    if (!p.osdVisible) {
      if (action === 'back') {
        stopPlayback();
      } else if ((action === 'left' || action === 'right' || action === 'up') && isPlayerSeekable()) {
        showOsd(true, 'bar');
      } else if (action === 'ok' || action === 'up' || action === 'down' || action === 'left' || action === 'right' || action === 'info') {
        showOsd(true, 'buttons');
      }
      return;
    }

    /* OSD visible */
    if (action === 'back' || action === 'info') {
      hideOsd();
      return;
    }

    if (p.osdFocus === 'bar') {
      if (action === 'left') {
        seekWithEscalation(-1);
      } else if (action === 'right') {
        seekWithEscalation(1);
      } else if (action === 'up' || action === 'down') {
        showOsd(true, 'buttons');
      } else if (action === 'ok') {
        togglePlayPause();
      }
      return;
    }

    /* Buttons focused */
    if (action === 'left') {
      if (p.actionIdx > 0) { p.actionIdx--; showOsd(true, 'buttons'); }
    } else if (action === 'right') {
      if (p.actionIdx < p.actions.length - 1) { p.actionIdx++; showOsd(true, 'buttons'); }
    } else if (action === 'up' && isPlayerSeekable()) {
      showOsd(true, 'bar');
    } else if (action === 'ok') {
      var act = p.actions[p.actionIdx];
      if (!act) return;
      if (act.id === 'playpause') togglePlayPause();
      else if (act.id === 'stop') stopPlayback();
      else if (act.id === 'audio') openOsdDrawer('audio', p.actionIdx);
      else if (act.id === 'subtitles') openOsdDrawer('subtitles', p.actionIdx);
      else if (act.id === 'channels') openOsdDrawer('channels', p.actionIdx);
    }
  }

  /* ========================================================================
     GLOBAL KEY MAPPER (LG WEBOS REMOTE + DESKTOP)
     ======================================================================== */
  function mapKeyAction(e) {
    var k = e.keyCode;
    if (k === 37) return 'left';
    if (k === 38) return 'up';
    if (k === 39) return 'right';
    if (k === 40) return 'down';
    if (k === 13) return 'ok';
    if (k === 461 || k === 27 || k === 8) return 'back';
    if (k === 415 || k === 19) return 'playpause';
    if (k === 32 && state.layer === 'player') return 'playpause';
    if (k === 413) return 'stop';
    if (k === 83 && state.layer === 'player') return 'stop';
    if (k === 412) return 'rw';
    if (k === 417) return 'ff';
    if (k === 457) return 'info';
    if (k === 73 && state.layer === 'player') return 'info';
    if (k === 33) return 'ch_up';
    if (k === 34) return 'ch_down';
    if (k === 403) return 'red';
    if (k === 72 && state.layer !== 'keyboard' && state.layer !== 'player') return 'home_shortcut';
    if (k === 77 && state.layer !== 'keyboard' && state.layer !== 'player') return 'menu_shortcut';
    return null;
  }

  /* What is focused, for the cursor sound: layer, page and the focused elements'
     id / data-* attributes (not node identity: re-renders replace nodes). */
  function focusSignature() {
    var sig = state.layer + '|' + state.page;
    if (state.page === 'home' && state.home.zone === 'spot') sig += '|spot' + state.home.spotIndex;
    var els = document.querySelectorAll('.is-focused');
    for (var i = 0; i < els.length; i++) {
      var el = els[i];
      sig += '|' + (el.id || el.tagName);
      var attrs = el.attributes;
      for (var j = 0; attrs && j < attrs.length; j++) {
        if (attrs[j].name.indexOf('data-') === 0) sig += ' ' + attrs[j].name + '=' + attrs[j].value;
      }
    }
    return sig;
  }

  var SOUND_OVERLAYS = { info: true, modal: true, settings: true };

  /* UI sounds live here, around the dispatcher: OK → click and Back → back before the
     key runs (it may start or leave playback); a direction key → cursor only when the
     focus actually moved; any other key that closes an overlay → out. Silent while the
     player owns the keys. */
  document.addEventListener('keydown', function (e) {
    var action = mapKeyAction(e);
    var layerBefore = state.layer;
    if (layerBefore === 'player' || !action) {
      handleKeyAction(e, action);
      return;
    }
    var isMove = action === 'up' || action === 'down' || action === 'left' || action === 'right' ||
      action === 'ch_up' || action === 'ch_down';
    var before = isMove ? focusSignature() : null;
    if (action === 'ok') uiSound('click');
    else if (action === 'back') uiSound('back');
    handleKeyAction(e, action);
    if (isMove) {
      if (focusSignature() !== before) uiSound('cursor');
    } else if (action !== 'ok' && action !== 'back' && SOUND_OVERLAYS[layerBefore] &&
               state.layer !== layerBefore) {
      uiSound('out');
    }
  });

  function handleKeyAction(e, action) {
    if (action) {
      e.preventDefault();
      e.stopPropagation();
    }

    if (state.layer === 'keyboard') {
      handleKeyboardKey(action, e);
      return;
    }

    /* PIN pad first: digit keys have no action. Gate layers swallow Home / Menu so
       nothing routes around the picker. */
    if (state.layer === 'pinpad') {
      handlePinKey(action, e);
      return;
    }

    if (!action) return;

    if (state.layer === 'profiles') {
      handleProfilesKey(action);
      return;
    }

    if (action === 'home_shortcut') {
      if (state.layer === 'info') closeInfo();
      else if (state.layer === 'modal') closeModal();
      else if (state.layer === 'settings') closeSettings();
      switchPage('home', false);
      return;
    }
    if (action === 'menu_shortcut') {
      if (state.layer === 'settings') closeSettings();
      else openSettings();
      return;
    }

    if (state.layer === 'player') {
      handlePlayerKey(action);
    } else if (state.layer === 'modal') {
      handleModalKey(action);
    } else if (state.layer === 'settings') {
      handleSettingsKey(action);
    } else if (state.layer === 'info') {
      handleInfoKey(action);
    } else if (state.layer === 'nav') {
      handleNavKey(action);
    } else if (state.page === 'home') {
      handleHomeKey(action);
    } else if (state.page === 'jellyfin') {
      handleJellyfinKey(action);
    } else if (state.page === 'trex') {
      handleTrexKey(action);
    } else if (state.page === 'live') {
      handleLiveKey(action);
    }
  }

  /* ========================================================================
     MAGIC REMOTE POINTER SUPPORT (SINGLE-FOCUS SAFE)
     ======================================================================== */
  function findAttrAncestor(el, attr) {
    while (el && el !== elStage) {
      if (el.hasAttribute && el.hasAttribute(attr)) return el;
      el = el.parentNode;
    }
    return null;
  }

  function handlePointer(e, isClick) {
    var t = e.target;
    var node;

    if (state.layer === 'pinpad') {
      node = findAttrAncestor(t, 'data-pin-r');
      if (node) {
        state.pin.row = parseInt(node.getAttribute('data-pin-r'), 10);
        state.pin.col = parseInt(node.getAttribute('data-pin-c'), 10);
        updateFocus();
        if (isClick) pressPinKey(state.pin.row, state.pin.col);
      }
      return;
    }

    if (state.layer === 'profiles') {
      node = findAttrAncestor(t, 'data-profile-idx');
      if (node) {
        state.profiles.idx = parseInt(node.getAttribute('data-profile-idx'), 10);
        updateFocus();
        if (isClick) chooseProfile(state.profiles.idx);
      }
      return;
    }

    if (state.layer === 'player') {
      if (state.player.errorState) {
        node = findAttrAncestor(t, 'data-perr');
        if (node) {
          state.player.errorBtnIdx = parseInt(node.getAttribute('data-perr'), 10);
          updateFocus();
          if (isClick) handlePlayerKey('ok');
        }
        return;
      }
      node = findAttrAncestor(t, 'data-upnext');
      if (node && state.player.upnext.visible) {
        state.player.upnext.focus = parseInt(node.getAttribute('data-upnext'), 10);
        if (state.player.osdVisible) hideOsd();
        updateFocus();
        if (isClick) handlePlayerKey('ok');
        return;
      }
      if (!state.player.osdVisible) {
        if (isClick) showOsd(true, 'buttons');
        return;
      }
      node = findAttrAncestor(t, 'data-osd-didx');
      if (node && state.player.drawer) {
        state.player.drawerIdx = parseInt(node.getAttribute('data-osd-didx'), 10);
        updateFocus();
        if (isClick) selectOsdDrawerItem(state.player.drawerIdx);
        return;
      }
      node = findAttrAncestor(t, 'data-osd-act');
      if (node) {
        state.player.osdFocus = 'buttons';
        state.player.actionIdx = parseInt(node.getAttribute('data-osd-act'), 10);
        if (state.player.drawer) closeOsdDrawer();
        updateFocus();
        if (isClick) handlePlayerKey('ok');
      }
      return;
    }

    if (state.layer === 'keyboard') {
      node = findAttrAncestor(t, 'data-kb-r');
      if (node) {
        state.kb.row = parseInt(node.getAttribute('data-kb-r'), 10);
        state.kb.col = parseInt(node.getAttribute('data-kb-c'), 10);
        updateFocus();
        if (isClick) pressKbKey(state.kb.row, state.kb.col);
      }
      return;
    }

    if (state.layer === 'modal') {
      node = findAttrAncestor(t, 'data-modal-idx');
      if (node) {
        state.modal.idx = parseInt(node.getAttribute('data-modal-idx'), 10);
        updateFocus();
        if (isClick) handleModalKey('ok');
      } else if (isClick && t === elModalOverlay) {
        uiSound('out');
        closeModal();
      }
      return;
    }

    if (state.layer === 'settings') {
      node = findAttrAncestor(t, 'data-set-idx');
      if (node) {
        state.settings.idx = parseInt(node.getAttribute('data-set-idx'), 10);
        updateFocus();
        if (isClick) executeSettingsItem(state.settings.idx);
      } else if (isClick && t === elSettingsOverlay) {
        uiSound('out');
        closeSettings();
      }
      return;
    }

    if (state.layer === 'info') {
      node = findAttrAncestor(t, 'data-info-act');
      if (node) {
        state.info.zone = 'actions';
        state.info.actionIdx = parseInt(node.getAttribute('data-info-act'), 10);
        state.info.lastActionIdx = state.info.actionIdx;
        syncInfoCastCrossfade();
        if (isClick) handleInfoKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-info-season');
      if (node) {
        state.info.zone = 'seasons';
        var sIdx = parseInt(node.getAttribute('data-info-season'), 10);
        if (isClick) loadSeasonEpisodes(sIdx);
        else { state.info.seasonIdx = sIdx; updateFocus(); }
        return;
      }
      node = findAttrAncestor(t, 'data-info-ep');
      if (node) {
        state.info.zone = 'episodes';
        state.info.episodeIdx = parseInt(node.getAttribute('data-info-ep'), 10);
        updateFocus();
        if (isClick) handleInfoKey('ok');
      }
      return;
    }

    /* Top Nav */
    node = findAttrAncestor(t, 'data-nav');
    if (node) {
      state.layer = 'nav';
      state.navIndex = parseInt(node.getAttribute('data-nav'), 10);
      updateFocus();
      if (isClick) handleNavKey('ok');
      return;
    }

    /* Active Page */
    if (state.page === 'home') {
      node = findAttrAncestor(t, 'data-spot-dot');
      if (node && isClick) {
        state.layer = 'page';
        state.home.zone = 'spot';
        state.home.spotIndex = parseInt(node.getAttribute('data-spot-dot'), 10);
        updateSpotlightDom();
        updateFocus();
        resetSpotTimer();
        return;
      }
      node = findAttrAncestor(t, 'data-click');
      if (node && node.getAttribute('data-click') === 'spot') {
        state.layer = 'page';
        state.home.zone = 'spot';
        updateFocus();
        if (isClick) handleHomeKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-home-row');
      if (node) {
        state.layer = 'page';
        state.home.zone = 'rows';
        var ri = parseInt(node.getAttribute('data-home-row'), 10);
        var ci = parseInt(node.getAttribute('data-home-col'), 10);
        state.home.rowIndex = ri;
        state.home.rowCols[ri] = ci;
        updateFocus();
        if (isClick) handleHomeKey('ok');
      }
    } else if (state.page === 'jellyfin') {
      node = findAttrAncestor(t, 'data-jf-hdr');
      if (node) {
        state.layer = 'page';
        state.jf.zone = 'header';
        state.jf.headerIdx = parseInt(node.getAttribute('data-jf-hdr'), 10);
        updateFocus();
        if (isClick) handleJellyfinKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-jf-idx');
      if (node) {
        state.layer = 'page';
        state.jf.zone = 'grid';
        state.jf.gridIdx = parseInt(node.getAttribute('data-jf-idx'), 10);
        updateFocus();
        if (isClick) handleJellyfinKey('ok');
      }
    } else if (state.page === 'trex') {
      node = findAttrAncestor(t, 'data-trex-hdr');
      if (node) {
        state.layer = 'page';
        state.trex.zone = 'header';
        state.trex.headerIdx = parseInt(node.getAttribute('data-trex-hdr'), 10);
        updateFocus();
        if (isClick) handleTrexKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-trex-brow');
      if (node) {
        state.layer = 'page';
        state.trex.zone = 'browse';
        var bri = parseInt(node.getAttribute('data-trex-brow'), 10);
        var bci = parseInt(node.getAttribute('data-trex-bcol'), 10);
        state.trex.browseRow = bri;
        state.trex.browseCols[bri] = bci;
        updateFocus();
        if (isClick) handleTrexKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-trex-idx');
      if (node) {
        state.layer = 'page';
        state.trex.zone = 'grid';
        state.trex.gridIdx = parseInt(node.getAttribute('data-trex-idx'), 10);
        updateFocus();
        if (isClick) handleTrexKey('ok');
      }
    } else if (state.page === 'live') {
      node = findAttrAncestor(t, 'data-live-fav');
      if (node) {
        state.layer = 'page';
        state.live.zone = 'fav';
        state.live.favIdx = parseInt(node.getAttribute('data-live-fav'), 10);
        updateFocus();
        if (isClick) handleLiveKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-live-grp');
      if (node) {
        state.layer = 'page';
        state.live.zone = 'groups';
        state.live.groupIdx = parseInt(node.getAttribute('data-live-grp'), 10);
        updateFocus();
        if (isClick) handleLiveKey('ok');
        return;
      }
      node = findAttrAncestor(t, 'data-live-ch');
      if (node) {
        state.layer = 'page';
        state.live.zone = 'channels';
        state.live.chanIdx = parseInt(node.getAttribute('data-live-ch'), 10);
        updateFocus();
        if (isClick) handleLiveKey('ok');
      }
    }
  }

  var lastPointerX = -1;
  var lastPointerY = -1;

  elStage.addEventListener('click', function (e) {
    handlePointer(e, true);
  });

  elStage.addEventListener('mousemove', function (e) {
    if (Math.abs(e.clientX - lastPointerX) < 5 && Math.abs(e.clientY - lastPointerY) < 5) {
      return;
    }
    lastPointerX = e.clientX;
    lastPointerY = e.clientY;
    handlePointer(e, false);
  });

  /* ========================================================================
     BOOTSTRAP
     ======================================================================== */
  function init() {
    state.apiBase = resolveInitialApiBase();
    scaleStage();
    window.addEventListener('resize', scaleStage);
    document.addEventListener('webOSRelaunch', function () {
      if (state.player.active || state.profiles.booting) return;
      if (state.layer === 'profiles' || state.layer === 'pinpad') return;
      if (state.profiles.bootFailed) bootProfiles(false);
      else switchPage('home', true);
    });

    updateClock();
    setInterval(updateClock, 15000);

    if (window.EmberEntry && typeof window.EmberEntry.start === 'function') {
      window.EmberEntry.start(uiSound);
    }

    bootProfiles(false);
  }

  init();
})();
