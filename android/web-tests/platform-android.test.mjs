// Unit tests for webos/platform-android.js (the Android TV video shim).
// Run: node --test android/web-tests/
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const SHIM_PATH = path.resolve(here, '../../webos/platform-android.js');
const SHIM_SRC = fs.readFileSync(SHIM_PATH, 'utf8');

// ---------------------------------------------------------------------------
// Minimal fake DOM
// ---------------------------------------------------------------------------
function makeTarget(obj) {
  const listeners = {};
  obj.addEventListener = (type, fn) => {
    (listeners[type] = listeners[type] || []).push(fn);
  };
  obj.removeEventListener = (type, fn) => {
    const l = listeners[type] || [];
    const i = l.indexOf(fn);
    if (i >= 0) l.splice(i, 1);
  };
  obj.dispatchEvent = (ev) => {
    (listeners[ev.type] || []).slice().forEach((fn) => fn.call(obj, ev));
    return true;
  };
  return obj;
}

function makeEnv({ bridge = true, noEventCtor = false, noPromise = false } = {}) {
  const calls = [];
  const xhrs = [];
  const classes = new Set();

  const documentElement = {
    classList: {
      add: (c) => classes.add(c),
      remove: (c) => classes.delete(c),
      contains: (c) => classes.has(c),
    },
  };

  class FakeEvent {
    constructor(type, init) {
      this.type = type;
      this.bubbles = !!(init && init.bubbles);
      this.cancelable = !!(init && init.cancelable);
    }
    initEvent(type, bubbles, cancelable) {
      this.type = type;
      this.bubbles = bubbles;
      this.cancelable = cancelable;
    }
  }

  const document = makeTarget({
    documentElement,
    createEvent: () => new FakeEvent(''),
    createElement: (tag) => {
      const attrs = {};
      const el = makeTarget({
        tagName: tag.toUpperCase(),
        nodeName: tag.toUpperCase(),
        kind: '',
        label: '',
        srclang: '',
        getAttribute: (n) => (n in attrs ? attrs[n] : null),
      });
      Object.defineProperty(el, 'src', {
        get: () => attrs.src || '',
        set: (v) => { attrs.src = String(v); },
      });
      return el;
    },
  });

  class FakeXHR {
    constructor() {
      this.readyState = 0;
      this.status = 0;
      this.responseText = '';
      xhrs.push(this);
    }
    open(method, url) { this.method = method; this.url = url; this.readyState = 1; }
    send() { this.sent = true; }
    respond(status, text) {
      this.status = status;
      this.responseText = text;
      this.readyState = 4;
      if (this.onreadystatechange) this.onreadystatechange();
    }
  }

  const sandbox = {
    document,
    XMLHttpRequest: FakeXHR,
    console,
  };
  if (!noEventCtor) {
    sandbox.Event = FakeEvent;
  } else {
    sandbox.Event = function () { throw new TypeError('Illegal constructor'); };
  }
  if (noPromise) sandbox.Promise = undefined;

  const ctx = vm.createContext(sandbox);
  vm.runInContext('this.window = this;', ctx);
  makeTarget(ctx); // window.addEventListener / dispatchEvent

  if (bridge) {
    ctx.EmberAndroid = {};
    for (const name of ['load', 'play', 'pause', 'seekTo', 'stop', 'selectAudioTrack', 'exit']) {
      ctx.EmberAndroid[name] = (...args) => { calls.push([name, ...args]); };
    }
    ctx.EmberAndroid.info = () => '{"platform":"android-tv","version":"test"}';
  }

  vm.runInContext(SHIM_SRC, ctx, { filename: 'platform-android.js' });

  const P = ctx.EmberPlatform;
  const emit = (evt) => P._onNative(evt);
  const callNames = () => calls.map((c) => c[0]);
  return { ctx, P, calls, callNames, xhrs, classes, document, emit, FakeEvent };
}

function makeVideo(env) {
  const v = env.P.createVideo({ id: 'video-el' });
  const log = [];
  for (const t of ['loadedmetadata', 'playing', 'pause', 'waiting', 'timeupdate', 'ended', 'error']) {
    v.addEventListener(t, (e) => log.push(e.type));
  }
  return { v, log };
}

function makeTrack(env, src, label = 'English', lang = 'en') {
  const tr = env.document.createElement('track');
  tr.kind = 'subtitles';
  tr.label = label;
  tr.srclang = lang;
  tr.src = src;
  return tr;
}

const SAMPLE_VTT = [
  '﻿WEBVTT - sample',
  '',
  'NOTE this is a comment',
  'spanning two lines',
  '',
  'STYLE',
  '::cue { color: red }',
  '',
  'REGION',
  'id:fred width:40%',
  '',
  'cue-1',
  '00:00:01.000 --> 00:00:03.500 align:start position:10%',
  'Hello',
  'world',
  '',
  '00:04.250 --> 00:06.000',
  'Short form',
  '',
  '01:00:00,500 --> 01:00:02,000',
  'Comma decimal',
  '',
].join('\r\n');

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
test('no bridge: EmberPlatform stays undefined and html untouched', () => {
  const env = makeEnv({ bridge: false });
  assert.equal(typeof env.ctx.EmberPlatform, 'undefined');
  assert.equal(env.classes.size, 0);
});

test('bridge present: EmberPlatform defined and platform-android class added', () => {
  const env = makeEnv();
  assert.equal(env.P.isAndroid, true);
  assert.equal(typeof env.P.createVideo, 'function');
  assert.equal(typeof env.P.dispatchKey, 'function');
  assert.ok(env.classes.has('platform-android'));
});

test('exit() calls the bridge', () => {
  const env = makeEnv();
  env.P.exit();
  assert.deepEqual(env.callNames(), ['exit']);
});

test('VTT parsing: BOM, CRLF, NOTE/STYLE/REGION, ids, settings, short and comma timestamps, multi-line', () => {
  const env = makeEnv();
  const cues = JSON.parse(JSON.stringify(env.P._parseVtt(SAMPLE_VTT)));
  assert.equal(cues.length, 3);
  assert.deepEqual(cues[0], { id: 'cue-1', startTime: 1, endTime: 3.5, text: 'Hello\nworld' });
  assert.deepEqual(cues[1], { id: '', startTime: 4.25, endTime: 6, text: 'Short form' });
  assert.deepEqual(cues[2], { id: '', startTime: 3600.5, endTime: 3602, text: 'Comma decimal' });
});

test('VTT parsing: garbage and empty input yield no cues', () => {
  const env = makeEnv();
  assert.equal(env.P._parseVtt('').length, 0);
  assert.equal(env.P._parseVtt('WEBVTT\n\nnot a cue\n\nxx --> yy\ntext').length, 0);
  const lf = env.P._parseVtt('WEBVTT\n\n00:00.000 --> 00:01.000\na\n\n\n\n00:02.000 --> 00:03.000\nb\n');
  assert.equal(lf.length, 2);
  assert.equal(lf[1].text, 'b');
});

test('src set → bridge.load, paused false, ember-native-playing class', () => {
  const env = makeEnv();
  const { v } = makeVideo(env);
  assert.equal(v.paused, true);
  v.src = 'http://pi:8097/stream/x';
  assert.deepEqual(JSON.parse(JSON.stringify(env.calls)), [['load', 'http://pi:8097/stream/x', 0]]);
  assert.equal(v.src, 'http://pi:8097/stream/x');
  assert.equal(v.paused, false);
  assert.ok(Number.isNaN(v.duration));
  assert.ok(env.classes.has('ember-native-playing'));
});

test('play() returns a thenable without Promise; play/pause hit the bridge', () => {
  const env = makeEnv({ noPromise: true });
  assert.equal(vm.runInContext('typeof Promise', env.ctx), 'undefined');
  const { v } = makeVideo(env);
  v.src = 'http://x/a';
  v.pause();
  assert.equal(v.paused, true);
  const pr = v.play();
  assert.equal(v.paused, false);
  assert.equal(typeof pr.then, 'function');
  assert.equal(typeof pr.catch, 'function');
  pr.catch(() => {});
  assert.deepEqual(env.callNames(), ['load', 'pause', 'play']);
});

test('play() returns a real Promise when available', () => {
  const env = makeEnv();
  const { v } = makeVideo(env);
  v.src = 'http://x/a';
  const pr = v.play();
  assert.equal(typeof pr.then, 'function');
  assert.equal(typeof pr.catch, 'function');
});

test('currentTime set → seekTo, including inside loadedmetadata listener (resume)', () => {
  const env = makeEnv();
  const { v } = makeVideo(env);
  v.src = 'http://x/a';
  v.addEventListener('loadedmetadata', () => {
    assert.equal(v.duration, 5400);
    v.currentTime = 1234;
  });
  env.emit({ type: 'loadedmetadata', duration: 5400 });
  assert.deepEqual(JSON.parse(JSON.stringify(env.calls.at(-1))), ['seekTo', 1234]);
  assert.equal(v.currentTime, 1234);
  // A stale state report from before the seek must not snap the cache back.
  env.emit({ type: 'state', currentTime: 0.2, duration: 5400, paused: false, bufferedEnd: 3 });
  assert.equal(v.currentTime, 1234);
  env.emit({ type: 'state', currentTime: 1234.3, duration: 5400, paused: false, bufferedEnd: 1240 });
  assert.equal(v.currentTime, 1234.3);
});

test('state events update currentTime/duration/paused/buffered and fire timeupdate while playing', () => {
  const env = makeEnv();
  const { v, log } = makeVideo(env);
  v.src = 'http://x/a';
  assert.equal(v.buffered.length, 0);
  env.emit({ type: 'state', currentTime: 12.5, duration: 100, paused: false, bufferedEnd: 30 });
  assert.equal(v.currentTime, 12.5);
  assert.equal(v.duration, 100);
  assert.equal(v.paused, false);
  assert.equal(v.buffered.length, 1);
  assert.equal(v.buffered.start(0), 0);
  assert.equal(v.buffered.end(0), 30);
  assert.deepEqual(log, ['timeupdate']);
  env.emit({ type: 'state', currentTime: 12.5, duration: -1, paused: true, bufferedEnd: 30 });
  assert.equal(v.paused, true);
  assert.ok(Number.isNaN(v.duration));
  assert.deepEqual(log, ['timeupdate']); // no timeupdate while paused
});

test('event dispatch order: loadedmetadata, playing, timeupdate, waiting, pause, ended', () => {
  const env = makeEnv();
  const { v, log } = makeVideo(env);
  v.src = 'http://x/a';
  env.emit({ type: 'loadedmetadata', duration: 60 });
  env.emit({ type: 'playing' });
  env.emit({ type: 'state', currentTime: 1, duration: 60, paused: false, bufferedEnd: 5 });
  env.emit({ type: 'waiting' });
  env.emit({ type: 'pause' });
  assert.equal(v.paused, true);
  env.emit({ type: 'playing' });
  assert.equal(v.paused, false);
  env.emit({ type: 'ended' });
  assert.equal(v.paused, true);
  assert.deepEqual(log, ['loadedmetadata', 'playing', 'timeupdate', 'waiting', 'pause', 'playing', 'ended']);
});

test('listeners receive {type, target}; removeEventListener works', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  let got = null;
  const fn = (e) => { got = e; };
  v.addEventListener('playing', fn);
  v.src = 'http://x/a';
  env.emit({ type: 'playing' });
  assert.equal(got.type, 'playing');
  assert.equal(got.target, v);
  got = null;
  v.removeEventListener('playing', fn);
  env.emit({ type: 'playing' });
  assert.equal(got, null);
});

test('error dispatch; error listener can reload (fallback) without state corruption', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  const log = [];
  v.addEventListener('error', () => {
    log.push('error');
    // app.js: teardownVideoElement() + src = fallback
    v.pause();
    v.removeAttribute('src');
    v.load();
    v.src = 'http://x/fallback';
  });
  v.src = 'http://x/a';
  env.emit({ type: 'error', message: 'decoder' });
  assert.deepEqual(log, ['error']);
  assert.equal(v.src, 'http://x/fallback');
  assert.equal(v.paused, false);
  assert.ok(env.classes.has('ember-native-playing'));
  assert.deepEqual(env.callNames(), ['load', 'pause', 'stop', 'stop', 'load']);
});

test('stale events: ignored while no src; ended before new metadata ignored', () => {
  const env = makeEnv();
  const { v, log } = makeVideo(env);
  env.emit({ type: 'ended' });
  env.emit({ type: 'error', message: 'x' });
  env.emit({ type: 'state', currentTime: 50, duration: 100, paused: false, bufferedEnd: 60 });
  env.emit({ type: 'playing' });
  assert.deepEqual(log, []);
  assert.equal(v.currentTime, 0);
  v.src = 'http://x/new';
  env.emit({ type: 'ended' }); // late ended from previous media
  assert.deepEqual(log, []);
  env.emit({ type: 'loadedmetadata', duration: 10 });
  env.emit({ type: 'ended' });
  assert.deepEqual(log, ['loadedmetadata', 'ended']);
});

test('teardown sequence (pause, remove children, removeAttribute, load) stops native and clears class', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  const t1 = makeTrack(env, 'http://x/1.vtt');
  const t2 = makeTrack(env, 'http://x/2.vtt');
  v.appendChild(t1);
  v.appendChild(t2);
  v.src = 'http://x/a';
  env.emit({ type: 'state', currentTime: 5, duration: 100, paused: false, bufferedEnd: 9 });
  assert.equal(v.textTracks.length, 2);
  assert.equal(v.querySelectorAll('track').length, 2);
  assert.equal(v.querySelectorAll('track')[0].getAttribute('src'), 'http://x/1.vtt');

  try { v.pause(); } catch (e) {}
  let guard = 0;
  while (v.firstChild) {
    v.removeChild(v.firstChild);
    if (++guard > 10) throw new Error('teardown loop did not terminate');
  }
  v.removeAttribute('src');
  try { v.load(); } catch (e) {}

  assert.equal(v.textTracks.length, 0);
  assert.equal(v.firstChild, null);
  assert.equal(v.src, '');
  assert.equal(v.paused, true);
  assert.equal(v.currentTime, 0);
  assert.ok(Number.isNaN(v.duration));
  assert.equal(v.buffered.length, 0);
  assert.ok(!env.classes.has('ember-native-playing'));
  assert.ok(env.callNames().includes('stop'));
  assert.equal(env.callNames().at(-1), 'stop');
});

test('text tracks: created on append (before src), XHR fetch, load event fired, survive src set', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  const tr = makeTrack(env, 'http://x/en.vtt', 'English', 'en');
  let loads = 0;
  tr.addEventListener('load', () => { loads++; });
  v.appendChild(tr);
  v.src = 'http://x/a';
  assert.equal(v.textTracks.length, 1);
  const tt = v.textTracks[0];
  assert.equal(tt.label, 'English');
  assert.equal(tt.language, 'en');
  assert.equal(tt.kind, 'subtitles');
  assert.equal(tt.mode, 'disabled');
  assert.equal(env.xhrs.length, 1);
  assert.equal(env.xhrs[0].url, 'http://x/en.vtt');
  assert.equal(loads, 0);
  env.xhrs[0].respond(200, SAMPLE_VTT);
  assert.equal(loads, 1);
  assert.equal(tt.cues.length, 3);
});

test('text tracks: removed track ignores late XHR completion', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  const tr = makeTrack(env, 'http://x/en.vtt');
  let loads = 0;
  tr.addEventListener('load', () => { loads++; });
  v.appendChild(tr);
  v.removeChild(tr);
  env.xhrs[0].respond(200, SAMPLE_VTT);
  assert.equal(loads, 0);
});

test('activeCues: recomputed on state, oncuechange fires only on change, disabled tracks stay empty', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  v.appendChild(makeTrack(env, 'http://x/en.vtt'));
  v.appendChild(makeTrack(env, 'http://x/de.vtt', 'Deutsch', 'de'));
  v.src = 'http://x/a';
  env.xhrs[0].respond(200, SAMPLE_VTT);
  env.xhrs[1].respond(200, SAMPLE_VTT);
  const [en, de] = [v.textTracks[0], v.textTracks[1]];

  let changes = 0;
  // app.js applyActiveSubtitleTrack: mode first, then handler, then render.
  en.mode = 'hidden';
  en.oncuechange = () => { changes++; };

  const st = (t) => env.emit({ type: 'state', currentTime: t, duration: 7200, paused: false, bufferedEnd: t + 10 });
  st(0.5);
  assert.equal(en.activeCues.length, 0);
  assert.equal(changes, 0);
  st(1.2);
  assert.equal(en.activeCues.length, 1);
  assert.equal(en.activeCues[0].text, 'Hello\nworld');
  assert.equal(changes, 1);
  st(2.0); // same cue still active → no change
  assert.equal(changes, 1);
  st(3.6); // gap
  assert.equal(en.activeCues.length, 0);
  assert.equal(changes, 2);
  st(5);
  assert.equal(en.activeCues[0].text, 'Short form');
  assert.equal(changes, 3);
  assert.equal(de.activeCues.length, 0); // disabled

  // Mode change recomputes immediately (app.js then renders synchronously).
  de.mode = 'hidden';
  assert.equal(de.activeCues.length, 1);
  en.mode = 'disabled';
  assert.equal(en.activeCues.length, 0);
});

test('Find subtitles flow: mode set before cues load, activeCues ready when load fires', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  v.src = 'http://x/a';
  env.emit({ type: 'state', currentTime: 1.5, duration: 7200, paused: false, bufferedEnd: 10 });
  const tr = makeTrack(env, 'http://x/new.vtt');
  let seen = -1;
  const idx = v.textTracks.length;
  tr.addEventListener('load', () => { seen = v.textTracks[idx].activeCues.length; });
  v.appendChild(tr);
  v.textTracks[idx].mode = 'hidden';
  env.xhrs[0].respond(200, SAMPLE_VTT);
  assert.equal(seen, 1);
});

test('audio tracks from tracks event; enabled setter selects via bridge and is exclusive', () => {
  const env = makeEnv();
  const v = env.P.createVideo({});
  assert.equal(v.audioTracks.length, 0);
  v.src = 'http://x/a';
  env.emit({
    type: 'tracks',
    audio: [
      { label: 'English 5.1', language: 'en', enabled: true },
      { label: 'Commentary', language: 'en', enabled: false },
      { label: '', language: 'de', enabled: false },
    ],
  });
  const at = v.audioTracks;
  assert.equal(at.length, 3);
  assert.equal(at[0].label, 'English 5.1');
  assert.equal(at[2].language, 'de');
  assert.equal(at[0].enabled, true);
  // app.js selectOsdDrawerItem: at[i].enabled = (i === value)
  for (let i = 0; i < at.length; i++) at[i].enabled = (i === 2);
  assert.deepEqual(JSON.parse(JSON.stringify(env.calls.at(-1))), ['selectAudioTrack', 2]);
  assert.equal(env.callNames().filter((n) => n === 'selectAudioTrack').length, 1);
  assert.deepEqual([at[0].enabled, at[1].enabled, at[2].enabled], [false, false, true]);
  // Selecting the already-enabled track does not re-hit the bridge.
  at[2].enabled = true;
  assert.equal(env.callNames().filter((n) => n === 'selectAudioTrack').length, 1);
  // Reset on new src.
  v.src = 'http://x/b';
  assert.equal(v.audioTracks.length, 0);
});

test('key event → synthetic keydown on document with keyCode/which', () => {
  const env = makeEnv();
  const got = [];
  env.document.addEventListener('keydown', (e) => got.push(e));
  env.emit({ type: 'key', keyCode: 461 });
  assert.equal(got.length, 1);
  assert.equal(got[0].type, 'keydown');
  assert.equal(got[0].keyCode, 461);
  assert.equal(got[0].which, 461);
  assert.equal(got[0].bubbles, true);
  assert.equal(got[0].cancelable, true);
});

test('key dispatch falls back to createEvent/initEvent when Event constructor throws', () => {
  const env = makeEnv({ noEventCtor: true });
  const got = [];
  env.document.addEventListener('keydown', (e) => got.push(e.keyCode));
  env.P.dispatchKey(415);
  assert.deepEqual(got, [415]);
});

test('hoststop → window pagehide', () => {
  const env = makeEnv();
  let hits = 0;
  env.ctx.addEventListener('pagehide', () => { hits++; });
  env.emit({ type: 'hoststop' });
  assert.equal(hits, 1);
});

test('audioCodecs(): JSON array from the bridge → comma-separated tokens', () => {
  const env = makeEnv();
  env.ctx.EmberAndroid.audioCodecs = () => '["aac","ac3","eac3"]';
  assert.equal(env.P.audioCodecs(), 'aac,ac3,eac3');
});

test('audioCodecs(): empty array, garbage, non-array, non-string tokens', () => {
  const env = makeEnv();
  env.ctx.EmberAndroid.audioCodecs = () => '[]';
  assert.equal(env.P.audioCodecs(), '');
  env.ctx.EmberAndroid.audioCodecs = () => 'not json';
  assert.equal(env.P.audioCodecs(), '');
  env.ctx.EmberAndroid.audioCodecs = () => '{"aac":true}';
  assert.equal(env.P.audioCodecs(), '');
  env.ctx.EmberAndroid.audioCodecs = () => '["aac",3,null,"Bad Token","mp3"]';
  assert.equal(env.P.audioCodecs(), 'aac,mp3');
  env.ctx.EmberAndroid.audioCodecs = () => { throw new Error('bridge gone'); };
  assert.equal(env.P.audioCodecs(), '');
});

test('audioCodecs(): missing bridge method → empty string', () => {
  const env = makeEnv();
  assert.equal(typeof env.ctx.EmberAndroid.audioCodecs, 'undefined');
  assert.equal(env.P.audioCodecs(), '');
});

test('sound(name) forwards to the bridge; missing method is a no-op', () => {
  const env = makeEnv();
  env.P.sound('click'); // no bridge.sound yet: must not throw
  env.ctx.EmberAndroid.sound = (...args) => { env.calls.push(['sound', ...args]); };
  env.P.sound('cursor');
  env.P.sound('back');
  assert.deepEqual(JSON.parse(JSON.stringify(env.calls.filter((c) => c[0] === 'sound'))),
    [['sound', 'cursor'], ['sound', 'back']]);
});
