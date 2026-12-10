// OpenLab emulator page. All state of the instrument lives in the wasm module; this file
// draws the panel, turns pointer/keyboard input into calls on the board-level API
// (ml3_key, ml3_pad_hit, ml3_knob, ...) and shows what comes back: screen, LEDs, MIDI.

import { Synth, VOICES } from './synth.js';

const $ = (s) => document.querySelector(s);
const el = (cls, parent, style) => {
  const e = document.createElement('div');
  e.className = cls;
  if (style) e.style.cssText = style;
  parent.appendChild(e);
  return e;
};

let x = null;            // wasm exports
let booted = false;
let paused = false;
let speed = 1;
let stopped = false;
const synth = new Synth();

// ------------------------------------------------------------------ build the panel

const panel = $('#panel');
// Legends as printed on the unit, and what Shift + pad does in OpenLab (app.c)
const PAD_LEGEND = ['Arp', 'Pad', 'Prog', 'Loop', 'Stop', 'Play', 'Rec', 'Tap'];
const PAD_OPENLAB = ['arpeggiator on/off', 'scale lock on/off', 'all notes off', 'loop', 'stop', 'play', 'record', 'tap tempo'];

const knobs = [];
for (let i = 0; i < 8; i++) {
  const cx = 129 + (i % 4) * 29, cy = 16 + Math.floor(i / 4) * 32;
  const k = el('knob abs', panel, `--x:${cx};--y:${cy}`);
  k.innerHTML = '<span class="cap"><span class="tick"></span></span>';
  k.title = `Knob ${i + 1}: drag or wheel`;
  el('num abs', panel, `--x:${cx - 3};--y:${cy + 17};--w:20`).textContent = i + 1;
  knobs.push(k);
}

const faders = [];
for (let i = 0; i < 4; i++) {
  const f = el('fader abs', panel, `--x:${243.5 + i * 21};--y:19`);
  f.innerHTML = '<span class="thumb"></span>';
  f.title = `Fader ${i + 1}`;
  el('num abs', panel, `--x:${243.5 + i * 21 - .5};--y:61;--w:16`).textContent = i + 1;
  faders.push(f);
}

const pads = [];
for (let i = 0; i < 8; i++) {
  const px = 71 + i * 32;
  const p = el('pad abs', panel, `--x:${px};--y:79`);
  p.innerHTML = `<span class="press"></span><span class="fn">${PAD_LEGEND[i]}</span>`;
  p.title = `Pad ${i + 1}. In OpenLab, Shift + pad ${i + 1}: ${PAD_OPENLAB[i]}`;
  pads.push(p);
}

const keysEl = $('#keys');
const keyEls = [];
{
  const BLACK = [1, 3, 6, 8, 10];
  let white = 0;
  for (let k = 0; k < 25; k++) {
    const isBlack = BLACK.includes(k % 12);
    const e = el('key ' + (isBlack ? 'black' : 'white'), keysEl, `--i:${white}`);
    e.dataset.key = k;
    if (!isBlack) white++;
    keyEls.push(e);
  }
}

const buttons = [...document.querySelectorAll('.btn')];
const strips = [...document.querySelectorAll('.strip')];
const encoder = $('#encoder');
const pedal = $('#pedal');

// ------------------------------------------------------------------ helpers

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const call = (name, ...args) => { if (booted) x[name](...args); };

/** Fraction 0..1 of the pointer's height inside an element, 0 = bottom. */
function relY(e, target) {
  const r = target.getBoundingClientRect();
  return clamp(1 - (e.clientY - r.top) / r.height, 0, 1);
}

/** Things to do once emulated time has advanced (e.g. let go of a tapped button). */
const timers = [];
function afterEmulated(ms, fn) {
  timers.push({ at: (booted ? x.ml3_time_ms() : 0) + ms, fn });
}

const emuNow = () => (booted ? x.ml3_time_ms() : 0);

/**
 * Makes sure a press lasts at least `minMs` of emulated time. Pointer down and up can arrive
 * within the same animation frame (a quick tap, a trackpad click); pressed and released at the
 * same emulated instant, the firmware's scan would never see the contact close.
 */
function holder(minMs) {
  let downAt = -1e9, pending = null;
  return {
    down(press) {
      if (pending) {
        // released on screen but not yet in the emulator: let go now, press again a moment later
        const p = pending;
        pending = null;
        p.cancelled = true;
        p.release();
        const mine = pending = { cancelled: false, release: () => {} };
        afterEmulated(8, () => { if (!mine.cancelled) { pending = null; downAt = emuNow(); press(); } });
        return;
      }
      downAt = emuNow();
      press();
    },
    up(release) {
      if (pending) { pending.cancelled = true; pending = null; return; }   // never got pressed
      const wait = minMs - (emuNow() - downAt);
      if (wait <= 0) { release(); return; }
      const mine = pending = { cancelled: false, release };
      afterEmulated(wait, () => { if (!mine.cancelled) { pending = null; release(); } });
    },
  };
}

function capture(target, e) {
  try { target.setPointerCapture(e.pointerId); } catch { /* pointer already gone */ }
}

// ------------------------------------------------------------------ keys

const keyOfPointer = new Map();   // pointerId -> key index
const keyHolders = new Array(25).fill(0);
// long enough for the second contact to close at the softest velocity the page produces
const keyHold = keyEls.map(() => holder(60));

function keyDown(k, velocity) {
  if (keyHolders[k]++ === 0) {
    keyHold[k].down(() => call('ml3_key', k, 1, velocity));
    keyEls[k].classList.add('down');
  }
}
function keyUp(k) {
  if (keyHolders[k] > 0 && --keyHolders[k] === 0) {
    keyHold[k].up(() => call('ml3_key', k, 0, 0));
    keyEls[k].classList.remove('down');
  }
}
function keyAt(e) {
  const t = document.elementFromPoint(e.clientX, e.clientY);
  return t && t.classList.contains('key') ? t : null;
}
/** Where on the key it was hit decides the velocity: near the front edge is loudest. */
function keyVelocity(e, keyEl) {
  return Math.round(40 + 87 * (1 - relY(e, keyEl)));
}
keysEl.addEventListener('pointerdown', (e) => {
  const t = keyAt(e);
  if (!t || e.button > 0) return;
  e.preventDefault();
  capture(keysEl, e);
  const k = +t.dataset.key;
  keyOfPointer.set(e.pointerId, k);
  keyDown(k, keyVelocity(e, t));
});
keysEl.addEventListener('pointermove', (e) => {
  if (!keyOfPointer.has(e.pointerId)) return;
  const t = keyAt(e);
  const k = t ? +t.dataset.key : -1;
  const old = keyOfPointer.get(e.pointerId);
  if (k === old) return;
  if (old >= 0) keyUp(old);
  keyOfPointer.set(e.pointerId, k);
  if (k >= 0) keyDown(k, keyVelocity(e, t));
});
function keyPointerEnd(e) {
  if (!keyOfPointer.has(e.pointerId)) return;
  const k = keyOfPointer.get(e.pointerId);
  keyOfPointer.delete(e.pointerId);
  if (k >= 0) keyUp(k);
}
keysEl.addEventListener('pointerup', keyPointerEnd);
keysEl.addEventListener('pointercancel', keyPointerEnd);

// ------------------------------------------------------------------ pads

const PAD_REST = 0.08;   // pressure of a finger resting on a pad after the strike
const padHold = [0, 1, 2, 3, 4, 5, 6, 7].map(() => holder(40));
pads.forEach((p, i) => {
  let active = null;     // {id, y0}
  const set = (pressure) => p.style.setProperty('--press', pressure);
  p.addEventListener('pointerdown', (e) => {
    if (active || e.button > 0) return;
    e.preventDefault();
    capture(p, e);
    active = { id: e.pointerId, y0: e.clientY };
    // the higher on the pad, the harder the strike
    const velocity = Math.round(12 + 115 * relY(e, p));
    padHold[i].down(() => call('ml3_pad_hit', i, velocity, PAD_REST));
    p.classList.add('down');
    set(PAD_REST);
  });
  p.addEventListener('pointermove', (e) => {
    if (!active || e.pointerId !== active.id) return;
    // leaning in: drag upwards by one pad height for full pressure
    const h = p.getBoundingClientRect().height;
    const pressure = clamp(PAD_REST + (active.y0 - e.clientY) / h * (1 - PAD_REST), PAD_REST, 1);
    // a still finger sends nothing, so that it does not cut the strike short
    if (pressure > PAD_REST) active.leaned = true;
    if (active.leaned) call('ml3_pad_pressure', i, pressure);
    set(pressure);
  });
  const end = (e) => {
    if (!active || e.pointerId !== active.id) return;
    active = null;
    padHold[i].up(() => call('ml3_pad_pressure', i, 0));
    p.classList.remove('down');
  };
  p.addEventListener('pointerup', end);
  p.addEventListener('pointercancel', end);
});

/** Pad hit from the computer keyboard. */
function padTap(i, down) {
  if (down) {
    padHold[i].down(() => call('ml3_pad_hit', i, 100, PAD_REST));
    pads[i].classList.add('down');
  } else {
    padHold[i].up(() => call('ml3_pad_pressure', i, 0));
    pads[i].classList.remove('down');
  }
}

// ------------------------------------------------------------------ knobs and main encoder

/** Endless rotary control: `send(n)` gets whole steps, positive = clockwise. */
function rotary(target, pxPerStep, wheelPerStep, degPerStep, send, onTap) {
  let acc = 0, angle = 0, drag = null;
  const turn = (amount) => {
    acc += amount;
    const n = Math.trunc(acc);
    if (n !== 0) {
      acc -= n;
      angle += n * degPerStep;
      target.style.setProperty('--angle', angle);
      send(n);
    }
  };
  target.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    capture(target, e);
    drag = { id: e.pointerId, x: e.clientX, y: e.clientY, moved: 0 };
  });
  target.addEventListener('pointermove', (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    const d = (e.clientX - drag.x) - (e.clientY - drag.y);   // right or up = clockwise
    drag.moved += Math.abs(e.clientX - drag.x) + Math.abs(e.clientY - drag.y);
    drag.x = e.clientX; drag.y = e.clientY;
    if (drag.moved > 4) turn(d / pxPerStep);
  });
  const end = (e) => {
    if (!drag || e.pointerId !== drag.id) return;
    const tapped = drag.moved <= 4 && e.type === 'pointerup';
    drag = null;
    acc = 0;
    if (tapped && onTap) onTap();
  };
  target.addEventListener('pointerup', end);
  target.addEventListener('pointercancel', end);
  target.addEventListener('wheel', (e) => {
    e.preventDefault();
    const dy = e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
    turn(-dy / wheelPerStep);
  }, { passive: false });
  return turn;
}

knobs.forEach((k, i) => rotary(k, 5, 40, 7.5, (n) => call('ml3_knob', i, n)));

function encoderClick() {
  call('ml3_button', 4, 1);
  encoder.classList.add('down');
  afterEmulated(60, () => { call('ml3_button', 4, 0); encoder.classList.remove('down'); });
}
const turnEncoder = rotary(encoder, 16, 100, 18, (n) => call('ml3_encoder', n), encoderClick);

// ------------------------------------------------------------------ faders and strips

faders.forEach((f, i) => {
  let id = null;
  const move = (e) => {
    const pos = relY(e, f);
    f.style.setProperty('--pos', pos);
    call('ml3_fader', i, pos);
  };
  f.addEventListener('pointerdown', (e) => { e.preventDefault(); capture(f, e); id = e.pointerId; move(e); });
  f.addEventListener('pointermove', (e) => { if (e.pointerId === id) move(e); });
  const end = (e) => { if (e.pointerId === id) id = null; };
  f.addEventListener('pointerup', end);
  f.addEventListener('pointercancel', end);
});

strips.forEach((s, i) => {
  let id = null;
  const hold = holder(30);   // the touch controller reports every 10 ms
  const move = (e) => {
    const pos = relY(e, s);
    s.style.setProperty('--pos', pos);
    call('ml3_strip', i, pos);
  };
  s.addEventListener('pointerdown', (e) => {
    if (id !== null || e.button > 0) return;
    e.preventDefault(); capture(s, e); id = e.pointerId; s.classList.add('touch');
    const pos = relY(e, s);
    s.style.setProperty('--pos', pos);
    hold.down(() => call('ml3_strip', i, pos));
  });
  s.addEventListener('pointermove', (e) => { if (e.pointerId === id) move(e); });
  const end = (e) => {
    if (e.pointerId !== id) return;
    id = null;
    s.classList.remove('touch');
    hold.up(() => call('ml3_strip', i, -1));
    if (i === 0) s.style.setProperty('--pos', 0.5);   // pitch springs back, mod stays
  };
  s.addEventListener('pointerup', end);
  s.addEventListener('pointercancel', end);
});
strips[1].style.setProperty('--pos', 0);
strips[0].style.setProperty('--pos', 0.5);

// ------------------------------------------------------------------ buttons and pedal

/** A control that is either held by a pointer/key or latched down. */
function holdable(target, apply) {
  const st = { pointers: new Set(), keys: 0, latched: false, down: false };
  const hold = holder(40);   // longer than the firmware's debounce
  const update = () => {
    const down = st.latched || st.pointers.size > 0 || st.keys > 0;
    target.classList.toggle('latched', st.latched);
    if (down !== st.down) {
      st.down = down;
      target.classList.toggle('down', down);
      if (down) hold.down(() => apply(true)); else hold.up(() => apply(false));
    }
  };
  let longPress = null;
  target.addEventListener('pointerdown', (e) => {
    if (e.button === 2) return;
    e.preventDefault();
    capture(target, e);
    if (st.latched || e.altKey || e.ctrlKey) {
      st.latched = !st.latched;
    } else {
      st.pointers.add(e.pointerId);
      if (e.pointerType === 'touch') {
        clearTimeout(longPress);
        longPress = setTimeout(() => { st.latched = true; update(); }, 600);
      }
    }
    update();
  });
  const end = (e) => { clearTimeout(longPress); st.pointers.delete(e.pointerId); update(); };
  target.addEventListener('pointerup', end);
  target.addEventListener('pointercancel', end);
  target.addEventListener('contextmenu', (e) => { e.preventDefault(); st.latched = !st.latched; update(); });
  return {
    key(down) { st.keys = down ? 1 : 0; update(); },
    latch(on) { st.latched = on; update(); },
    get latched() { return st.latched; },
  };
}

const buttonCtl = buttons.map((b) => holdable(b, (down) => call('ml3_button', +b.dataset.button, down ? 1 : 0)));
new MutationObserver(() => { $('#latchShift').checked = buttons[0].classList.contains('latched'); })
  .observe(buttons[0], { attributes: true, attributeFilter: ['class'] });
const pedalCtl = holdable(pedal, (down) => call('ml3_pedal', down ? 1 : 0));
$('#latchShift').addEventListener('change', (e) => buttonCtl[0].latch(e.target.checked));

// ------------------------------------------------------------------ computer keyboard

const NOTE_KEYS = ['KeyA', 'KeyW', 'KeyS', 'KeyE', 'KeyD', 'KeyF', 'KeyT', 'KeyG', 'KeyY', 'KeyH', 'KeyU', 'KeyJ', 'KeyK', 'KeyO', 'KeyL', 'KeyP', 'Semicolon'];
function onKey(e, down) {
  if (e.target instanceof HTMLSelectElement || e.target instanceof HTMLInputElement) return;
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  if (down && e.repeat) { if (e.code !== 'ArrowLeft' && e.code !== 'ArrowRight') { e.preventDefault(); return; } }
  const note = NOTE_KEYS.indexOf(e.code);
  if (note >= 0) { down ? keyDown(note, 100) : keyUp(note); }
  else if (/^Digit[1-8]$/.test(e.code)) padTap(+e.code[5] - 1, down);
  else if (e.code === 'ShiftLeft' || e.code === 'ShiftRight') buttonCtl[0].key(down);
  else if (e.code === 'KeyZ') buttonCtl[1].key(down);
  else if (e.code === 'KeyX') buttonCtl[2].key(down);
  else if (e.code === 'KeyC') buttonCtl[3].key(down);
  else if (e.code === 'Space') pedalCtl.key(down);
  else if (e.code === 'Enter') { if (down) encoderClick(); }
  else if (e.code === 'ArrowRight') { if (down) turnEncoder(1); }
  else if (e.code === 'ArrowLeft') { if (down) turnEncoder(-1); }
  else return;
  e.preventDefault();
}
window.addEventListener('keydown', (e) => onKey(e, true));
window.addEventListener('keyup', (e) => onKey(e, false));
window.addEventListener('blur', () => {
  // keys released while the window was not looking would stay down forever
  for (let k = 0; k < 25; k++) while (keyHolders[k] > 0) keyUp(k);
  buttonCtl.forEach((b) => b.key(false));
  pedalCtl.key(false);
});

// ------------------------------------------------------------------ outputs

const oled = $('#oled').getContext('2d');
const zoom = $('#oledZoom').getContext('2d');
const frame = oled.createImageData(128, 32);
let lastFrames = -1;

function drawScreen() {
  const frames = x.ml3_screen_frames();
  if (frames === lastFrames) return;
  lastFrames = frames;
  const ptr = x.ml3_screen();
  const px = new Uint8Array(x.memory.buffer, ptr, 128 * 32);
  const d = frame.data;
  for (let i = 0; i < px.length; i++) {
    const v = px[i] ? 255 : 0;
    d[4 * i] = v; d[4 * i + 1] = v; d[4 * i + 2] = v; d[4 * i + 3] = 255;
  }
  oled.putImageData(frame, 0, 0);
  zoom.putImageData(frame, 0, 0);
}

/** LED code (0..255, as sent to the LED) to what the eye sees through the cap. */
const ledGamma = (v) => Math.round(255 * Math.pow(v / 255, 0.45));
const ledTargets = [...buttons, ...pads];
const lastLed = new Array(12).fill('');
function drawLeds() {
  const ptr = x.ml3_leds();
  const c = new Uint8Array(x.memory.buffer, ptr, 36);
  for (let i = 0; i < 12; i++) {
    const [r, g, b] = [c[3 * i], c[3 * i + 1], c[3 * i + 2]];
    const key = `${r},${g},${b}`;
    if (key === lastLed[i]) continue;
    lastLed[i] = key;
    const peak = Math.max(r, g, b);
    const t = ledTargets[i];
    if (peak === 0) { t.style.setProperty('--glow', 0); continue; }
    // hue at full saturation, brightness as glow strength
    const k = 255 / peak;
    t.style.setProperty('--led', `${ledGamma(r * k)} ${ledGamma(g * k)} ${ledGamma(b * k)}`);
    t.style.setProperty('--glow', (0.12 + 0.88 * ledGamma(peak) / 255).toFixed(3));
  }
}

const dec = new TextDecoder();
function text(kind) {
  const ptr = x.ml3_text(kind);
  const len = x.ml3_text_len();
  return len ? dec.decode(new Uint8Array(x.memory.buffer, ptr, len)) : '';
}

const midiEl = $('#midi');
function drawMidi() {
  const t = text(0);
  if (!t) return;
  const stick = midiEl.scrollTop + midiEl.clientHeight >= midiEl.scrollHeight - 8;
  for (const line of t.trimEnd().split('\n')) {
    const [time, raw, msg] = line.split('\t');
    const row = document.createElement('div');
    const cls = msg.startsWith('Note On') ? 'on' : msg.startsWith('Note Off') ? 'off' : msg.startsWith('CC') ? 'cc'
      : msg.startsWith('Pitch') ? 'bend' : msg.includes('Pressure') ? 'press' : '';
    row.innerHTML = `<span class="t"></span><span class="raw"></span><span class="${cls}"></span>`;
    row.children[0].textContent = (time / 1000).toFixed(3);
    row.children[1].textContent = raw;
    row.children[2].textContent = msg;
    midiEl.appendChild(row);
    $('#embedMidi').textContent = msg;
    synth.midi(raw.split(' ').map((h) => parseInt(h, 16)));
  }
  while (midiEl.childElementCount > 400) midiEl.firstChild.remove();
  if (stick) midiEl.scrollTop = midiEl.scrollHeight;
}
$('#clearMidi').addEventListener('click', () => { midiEl.textContent = ''; });

// ------------------------------------------------------------------ run loop

const banner = $('#banner');
function showBanner(msg, info) {
  banner.hidden = !msg;
  banner.className = 'banner' + (info ? ' info' : '');
  banner.textContent = msg || '';
}

let lastTs = 0, emaSpeed = 1, emaCost = 0, statAt = 0;
function tick(ts) {
  requestAnimationFrame(tick);
  if (!booted) return;
  const wall = Math.min(ts - lastTs, 100);   // a hidden tab does not make us catch up
  lastTs = ts;
  if (!paused && !stopped && wall > 0) {
    const before = x.ml3_time_ms();
    const t0 = performance.now();
    // in slices, so that timers (button taps) and pacing stay accurate at any speed
    let budget = wall * speed;
    while (budget > 0.01) {
      const slice = Math.min(budget, 5);
      stopped = x.ml3_run(Math.round(slice * 1000)) !== 0;
      budget -= slice;
      const now = x.ml3_time_ms();
      for (let i = timers.length - 1; i >= 0; i--) {
        if (timers[i].at <= now) timers.splice(i, 1)[0].fn();
      }
      if (stopped || performance.now() - t0 > 80) break;   // too slow to keep up: fall behind instead of freezing
    }
    const cost = performance.now() - t0;
    emaCost += (cost - emaCost) * 0.1;
    emaSpeed += ((x.ml3_time_ms() - before) / wall - emaSpeed) * 0.1;
    if (stopped) {
      showBanner(text(1) + '  —  the emulator has stopped; power cycle to start again.');
    }
  }
  drawScreen();
  drawLeds();
  drawMidi();
  if (ts - statAt > 250) {
    statAt = ts;
    $('#sTime').textContent = (x.ml3_time_ms() / 1000).toFixed(1) + ' s';
    const head = emaCost > 0.05 ? ` (${(emaCost).toFixed(1)} ms of CPU per frame, could do ${(wall * speed / emaCost).toFixed(1)}×)` : '';
    $('#sSpeed').textContent = paused ? 'paused' : stopped ? 'stopped' : emaSpeed.toFixed(2) + '× real time' + head;
    $('#sClock').textContent = (x.ml3_hclk_hz() / 1e6).toFixed(0) + ' MHz';
    $('#sFrames').textContent = x.ml3_screen_frames();
    const log = text(2).trimEnd();
    const n = log ? log.split('\n').length : 0;
    $('#sLog').textContent = n ? `${n} (see below)` : 'none';
    $('#sLog').classList.toggle('bad', n > 0);
    $('#log').hidden = n === 0;
    $('#log').textContent = log;
  }
}

function boot(bytes, name) {
  const ptr = x.ml3_image_buffer(bytes.length);
  new Uint8Array(x.memory.buffer, ptr, bytes.length).set(bytes);
  if (x.ml3_boot() !== 0) {
    showBanner(`${name} does not look like an OpenLab image (raw .bin linked at 0x08008800, at most 221 KB).`);
    return;
  }
  booted = true;
  stopped = false;
  lastFrames = -1;
  lastLed.fill('');
  timers.length = 0;
  midiEl.textContent = '';
  showBanner('');
  $('#sImage').textContent = `${name} (${bytes.length.toLocaleString('en')} bytes)`;
  syncInputs();
}

/** After a (re)start the board model is fresh: tell it where the page's controls are. */
function syncInputs() {
  faders.forEach((f, i) => call('ml3_fader', i, parseFloat(f.style.getPropertyValue('--pos')) || 0));
  buttons.forEach((b) => call('ml3_button', +b.dataset.button, b.classList.contains('down') ? 1 : 0));
  call('ml3_pedal', pedal.classList.contains('down') ? 1 : 0);
}

$('#reset').addEventListener('click', () => {
  if (!booted) return;
  synth.silence();
  x.ml3_power_cycle();
  stopped = false;
  lastFrames = -1;
  timers.length = 0;
  showBanner('');
  syncInputs();
});
$('#pause').addEventListener('click', (e) => {
  paused = !paused;
  if (paused) synth.silence();
  e.target.textContent = paused ? 'Resume' : 'Pause';
  e.target.classList.toggle('on', paused);
});
// sound: browsers want a user gesture before any audio
for (const type of ['pointerdown', 'keydown']) window.addEventListener(type, () => synth.unlock(), { capture: true });
function setSound(on) {
  synth.setEnabled(on);
  for (const b of document.querySelectorAll('.sound')) {
    b.textContent = on ? 'Sound on' : 'Sound off';
    b.classList.toggle('on', on);
  }
}
for (const b of document.querySelectorAll('.sound')) b.addEventListener('click', () => setSound(!synth.enabled));
setSound(true);
{
  const sel = $('#voice');
  for (const [id, name] of VOICES) sel.add(new Option(name, id));
  let saved = null;
  try { saved = localStorage.getItem('voice'); } catch { /* private mode */ }
  sel.value = VOICES.some((v) => v[0] === saved) ? saved : 'piano';
  synth.voice = sel.value;
  synth.onstatus = (text) => { $('#voiceStatus').textContent = text; };
  sel.addEventListener('change', () => {
    synth.setVoice(sel.value);
    try { localStorage.setItem('voice', sel.value); } catch { /* private mode */ }
  });
}

$('#speed').addEventListener('change', (e) => { speed = parseFloat(e.target.value); });
$('#file').addEventListener('change', async (e) => {
  const f = e.target.files[0];
  if (f) boot(new Uint8Array(await f.arrayBuffer()), f.name);
  e.target.value = '';
});
window.addEventListener('dragover', (e) => e.preventDefault());
window.addEventListener('drop', async (e) => {
  e.preventDefault();
  const f = e.dataTransfer.files[0];
  if (f) boot(new Uint8Array(await f.arrayBuffer()), f.name);
});

// ------------------------------------------------------------------ finish
// The colour editions the unit has been sold in (approximate colours). ?skin=<id> picks one.

const SKINS = [
  ['white', 'White', '#f1efea'], ['black', 'Black', '#26282c'], ['alpine', 'Alpine White', '#ffffff'],
  ['mint', 'Mint', '#a8d9c6'], ['orange', 'Orange', '#f26b1d'], ['champagne', 'Champagne', '#dccaa8'],
  ['rose', 'Rose Quartz', '#f1cbd4'], ['aqua', 'Aquamarine', '#bfdded'],
];
function setSkin(id, remember) {
  const skin = SKINS.find((s) => s[0] === id) ?? SKINS[0];
  $('#unit').dataset.skin = skin[0];
  $('#skinName').textContent = skin[1];
  for (const b of $('#skins').querySelectorAll('button')) b.classList.toggle('on', b.dataset.skin === skin[0]);
  if (remember) { try { localStorage.setItem('skin', skin[0]); } catch { /* private mode */ } }
}
for (const [id, name, colour] of SKINS) {
  const b = document.createElement('button');
  b.type = 'button';
  b.dataset.skin = id;
  b.title = name;
  b.setAttribute('aria-label', name);
  b.style.setProperty('--c', colour);
  b.addEventListener('click', () => setSkin(id, true));
  $('#skins').appendChild(b);
}
{
  let saved = null;
  try { saved = localStorage.getItem('skin'); } catch { /* private mode */ }
  setSkin(new URLSearchParams(location.search).get('skin') ?? saved ?? 'white', false);
}

// ------------------------------------------------------------------ which firmware
//
//   ?fw=<id>[&v=<version>]   an entry of the hub's catalog (../catalog.json)
//   ?image=<url>             any raw image (the server must allow cross-origin reads)
//   &embed=1                 only the instrument, for an iframe on another page
//
// Without the hub around it (local development) the page looks for firmware/openlab.bin.

const params = new URLSearchParams(location.search);
let catalog = null;

async function fetchBytes(url) {
  const res = await fetch(url);
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  return new Uint8Array(await res.arrayBuffer());
}

function catalogEntries() {
  const out = [];
  for (const fw of catalog?.firmwares ?? []) {
    for (const v of fw.versions) if (v.image) out.push({ fw, v, key: `${fw.id}@${v.version}` });
  }
  return out;
}

async function loadFromCatalog(key) {
  const e = catalogEntries().find((c) => c.key === key);
  if (!e) return false;
  $('#fwTitle').textContent = e.fw.name;
  document.title = `${e.fw.name} ${e.v.version} \u2013 MiniLab 3 emulator`;
  try {
    boot(await fetchBytes(new URL(e.v.image, new URL('../catalog.json', location.href))), `${e.fw.name} ${e.v.version}`);
  } catch (err) {
    showBanner(`Could not download ${e.fw.name} ${e.v.version} (${err.message}).`);
  }
  $('#fwSelect').value = key;
  return true;
}

async function chooseFirmware() {
  try {
    const res = await fetch('../catalog.json');
    if (res.ok && (res.headers.get('content-type') || '').includes('json')) catalog = await res.json();
  } catch { /* no hub around this page */ }

  const entries = catalogEntries();
  if (entries.length) {
    $('#hubLink').hidden = false;
    $('#fwPick').hidden = false;
    const sel = $('#fwSelect');
    for (const e of entries) sel.add(new Option(`${e.fw.name} ${e.v.version}`, e.key));
    sel.addEventListener('change', () => {
      const [id, v] = sel.value.split('@');
      const p = new URLSearchParams(location.search);
      p.set('fw', id); p.set('v', v); p.delete('image');
      history.replaceState(null, '', '?' + p);
      loadFromCatalog(sel.value);
    });
  }

  if (params.get('image')) {
    try {
      const url = params.get('image');
      boot(await fetchBytes(url), url.split('/').pop());
    } catch (err) {
      showBanner(`Could not download the image (${err.message}).`);
    }
    return;
  }
  if (entries.length) {
    const id = params.get('fw');
    const wanted = entries.find((e) => e.fw.id === id && (!params.get('v') || e.v.version === params.get('v')));
    if (id && !wanted) showBanner(`The hub has no firmware "${id}"${params.get('v') ? ' ' + params.get('v') : ''} for the emulator.`, true);
    await loadFromCatalog((wanted ?? entries[0]).key);
    return;
  }
  try {
    boot(await fetchBytes('firmware/openlab.bin'), 'openlab.bin');
  } catch {
    showBanner('No firmware image next to the page. Use "Load image\u2026" (or drop a file here) to pick firmware/build/openlab.bin.', true);
  }
}

async function main() {
  if (params.get('embed')) {
    document.body.classList.add('embed');
    $('#embedBar').hidden = false;
    const p = new URLSearchParams(location.search);
    p.delete('embed');
    $('#embedOpen').href = './?' + p;
  }
  try {
    const res = await fetch('pkg/ml3_web.wasm');
    if (!res.ok) throw new Error(`pkg/ml3_web.wasm: HTTP ${res.status}`);
    const { instance } = await WebAssembly.instantiate(await res.arrayBuffer(), {});
    x = instance.exports;
  } catch (err) {
    showBanner(`Could not load the emulator (${err.message}). Build it with emu/build-web.sh and serve this folder over HTTP.`);
    return;
  }
  requestAnimationFrame((ts) => { lastTs = ts; requestAnimationFrame(tick); });
  await chooseFirmware();
}
main();

// for poking at it from the console and from automated checks
window.ml3 = { get exports() { return x; }, text, boot, synth };
