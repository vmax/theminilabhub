// A very small synth so the page is not silent. It is fed the bytes the firmware sends on
// its MIDI output and nothing else, so what you hear is what a synth on the DIN socket
// would be told to play: notes, chords, the arpeggiator, pitch bend, mod wheel, sustain,
// and the pads (channel 10) as a drum kit.

const DRUMS = {
  36: 'kick', 37: 'rim', 38: 'snare', 39: 'clap', 40: 'tomLow', 41: 'tomHigh', 42: 'hat', 43: 'openHat',
};

export class Synth {
  constructor() {
    this.ctx = null;
    this.enabled = true;
    this.voices = new Map();     // channel << 8 | note -> voice
    this.sustain = new Array(16).fill(false);
    this.bend = new Array(16).fill(0);      // cents
    this.played = 0;
  }

  /** Browsers only allow sound after a user gesture; call this from one. */
  unlock() {
    if (!this.enabled) return;
    if (!this.ctx) {
      const Ctx = window.AudioContext || window.webkitAudioContext;
      if (!Ctx) { this.enabled = false; return; }
      const ctx = this.ctx = new Ctx();
      this.out = ctx.createDynamicsCompressor();
      this.master = ctx.createGain();
      this.master.gain.value = 0.55;
      this.master.connect(this.out).connect(ctx.destination);
      // mod wheel: vibrato shared by all voices
      this.lfo = ctx.createOscillator();
      this.lfo.frequency.value = 5.5;
      this.vibrato = ctx.createGain();
      this.vibrato.gain.value = 0;
      this.lfo.connect(this.vibrato);
      this.lfo.start();
      const len = ctx.sampleRate;
      this.noise = ctx.createBuffer(1, len, ctx.sampleRate);
      const d = this.noise.getChannelData(0);
      for (let i = 0; i < len; i++) d[i] = Math.random() * 2 - 1;
    }
    if (this.ctx.state === 'suspended') this.ctx.resume();
  }

  setEnabled(on) {
    this.enabled = on;
    if (!on) this.silence();
    else this.unlock();
  }

  silence() {
    for (const key of [...this.voices.keys()]) this.release(key, 0.03);
    this.sustain.fill(false);
  }

  /** One complete channel message, as bytes. */
  midi(b) {
    if (!this.enabled || !this.ctx || this.ctx.state !== 'running') return;
    const type = b[0] & 0xF0, ch = b[0] & 0x0F, key = ch << 8 | b[1];
    if (type === 0x90 && b[2] > 0) {
      this.played++;
      if (ch === 9) this.drum(b[1], b[2] / 127);
      else this.noteOn(key, ch, b[1], b[2] / 127);
    } else if (type === 0x80 || type === 0x90) {
      const v = this.voices.get(key);
      if (v) { if (this.sustain[ch]) v.held = true; else this.release(key, 0.22); }
    } else if (type === 0xE0) {
      this.bend[ch] = ((b[2] << 7 | b[1]) - 8192) / 8192 * 200;      // +-2 semitones
      for (const [k, v] of this.voices) if (k >> 8 === ch) for (const o of v.osc) o.detune.setTargetAtTime(this.bend[ch] + o.offset, this.ctx.currentTime, 0.01);
    } else if (type === 0xB0) {
      if (b[1] === 1) this.vibrato.gain.setTargetAtTime(b[2] / 127 * 35, this.ctx.currentTime, 0.03);
      else if (b[1] === 64) {
        this.sustain[ch] = b[2] >= 64;
        if (!this.sustain[ch]) for (const [k, v] of this.voices) if (k >> 8 === ch && v.held) this.release(k, 0.22);
      } else if (b[1] === 123 || b[1] === 120) {
        for (const k of [...this.voices.keys()]) if (k >> 8 === ch) this.release(k, 0.05);
      }
    }
  }

  noteOn(key, ch, note, vel) {
    if (this.voices.has(key)) this.release(key, 0.02);
    const ctx = this.ctx, t = ctx.currentTime;
    const f = 440 * Math.pow(2, (note - 69) / 12);
    const amp = ctx.createGain();
    const filter = ctx.createBiquadFilter();
    filter.type = 'lowpass';
    filter.Q.value = 0.7;
    // struck-string shape: bright and loud at the hammer, then mellowing and dying away
    const bright = 700 + 5200 * vel * vel;
    filter.frequency.setValueAtTime(bright, t);
    filter.frequency.exponentialRampToValueAtTime(Math.max(350, bright * 0.18), t + 1.6);
    const peak = 0.05 + 0.3 * vel;
    const decay = 2.6 * Math.pow(2, (60 - note) / 24);      // low notes ring longer
    amp.gain.setValueAtTime(0, t);
    amp.gain.linearRampToValueAtTime(peak, t + 0.004);
    amp.gain.exponentialRampToValueAtTime(peak * 0.45, t + 0.25);
    amp.gain.exponentialRampToValueAtTime(0.0008, t + 0.25 + decay);
    const osc = [['triangle', 1, 0, 1], ['sawtooth', 1, 4, 0.22], ['sine', 2, -3, 0.3]].map(([type, mult, cents, level]) => {
      const o = ctx.createOscillator();
      o.type = type;
      o.frequency.value = f * mult;
      o.offset = cents;
      o.detune.value = this.bend[ch] + cents;
      this.vibrato.connect(o.detune);
      const g = ctx.createGain();
      g.gain.value = level;
      o.connect(g).connect(filter);
      o.start(t);
      return o;
    });
    filter.connect(amp).connect(this.master);
    this.voices.set(key, { osc, amp, held: false });
    if (this.voices.size > 24) this.release(this.voices.keys().next().value, 0.03);
  }

  release(key, time) {
    const v = this.voices.get(key);
    if (!v) return;
    this.voices.delete(key);
    const t = this.ctx.currentTime;
    v.amp.gain.cancelScheduledValues(t);
    v.amp.gain.setTargetAtTime(0, t, time / 4);
    for (const o of v.osc) o.stop(t + time + 0.05);
  }

  drum(note, vel) {
    const ctx = this.ctx, t = ctx.currentTime, kind = DRUMS[note] ?? 'tomHigh';
    const env = (node, peak, dur) => {
      const g = ctx.createGain();
      g.gain.setValueAtTime(peak * (0.25 + 0.75 * vel), t);
      g.gain.exponentialRampToValueAtTime(0.0008, t + dur);
      node.connect(g).connect(this.master);
    };
    const tone = (f0, f1, dur, peak, type = 'sine') => {
      const o = ctx.createOscillator();
      o.type = type;
      o.frequency.setValueAtTime(f0, t);
      o.frequency.exponentialRampToValueAtTime(f1, t + dur * 0.7);
      env(o, peak, dur);
      o.start(t);
      o.stop(t + dur + 0.02);
    };
    const hiss = (type, freq, dur, peak) => {
      const n = ctx.createBufferSource();
      n.buffer = this.noise;
      const f = ctx.createBiquadFilter();
      f.type = type;
      f.frequency.value = freq;
      n.connect(f);
      env(f, peak, dur);
      n.start(t, Math.random() * 0.5);
      n.stop(t + dur + 0.02);
    };
    switch (kind) {
      case 'kick': tone(150, 42, 0.3, 0.9); break;
      case 'rim': tone(820, 600, 0.05, 0.4, 'square'); break;
      case 'snare': tone(210, 150, 0.12, 0.4, 'triangle'); hiss('bandpass', 2600, 0.2, 0.5); break;
      case 'clap': hiss('bandpass', 1400, 0.16, 0.6); break;
      case 'tomLow': tone(130, 85, 0.3, 0.6); break;
      case 'tomHigh': tone(220, 150, 0.25, 0.6); break;
      case 'hat': hiss('highpass', 7500, 0.05, 0.35); break;
      case 'openHat': hiss('highpass', 6500, 0.32, 0.3); break;
    }
  }
}
