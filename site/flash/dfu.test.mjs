// node --test site/flash/   Runs the package reader and the DFU download against a simulated
// bootloader that behaves as docs/update-protocol.md of OpenLab describes the real one.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { Dfu, DfuError, PID_REV_A, PID_REV_B, VID, describeDevice, parseImage, pickImage, readPackage } from './dfu.js';

const here = path.dirname(fileURLToPath(import.meta.url));
const mnl3 = new Uint8Array(fs.readFileSync(path.join(here, '../catalog/openlab/0.3.0/OpenLab_0.3.0.mnl3')));
const raw = new Uint8Array(fs.readFileSync(path.join(here, '../catalog/openlab/0.3.0/openlab.bin')));

/** Build an image the way the firmware's own tooling does, for any product id. */
function wrap(body, pid) {
  const img = new Uint8Array(64 + body.length);
  const dv = new DataView(img.buffer);
  dv.setUint16(0, VID, true); dv.setUint16(2, pid, true); dv.setUint32(6, body.length, true);
  img[0x0a] = (256 - body.reduce((s, b) => (s + b) & 0xff, 0)) & 0xff; img[0x0b] = 1;
  dv.setUint32(0x0c, 0x08008800, true); dv.setUint32(0x10, 0x0803fff7, true);
  img[0x3f] = (256 - img.subarray(0, 0x3f).reduce((s, b) => (s + b) & 0xff, 0)) & 0xff;
  img.set(body, 64);
  return img;
}

/** Simulated bootloader for a unit with product id `pid`. */
class FakeBootloader {
  constructor(pid = PID_REV_A) { this.pid = pid; this.state = 2; this.status = 0; this.rx = []; this.flash = null; this.log = []; }
  io() {
    return {
      out: async (req, value, data = new Uint8Array()) => {
        this.log.push([req, value, data.length]);
        if (req === 4) { if (this.state === 10) { this.state = 2; this.status = 0; } return; }
        if (req === 6) { this.state = 2; this.rx = []; return; }
        if (req === 0 || req === 0xf2) throw new Error('stall');           // the bootloader stalls detach
        if (req !== 1) throw new Error('stall');
        if (this.state !== 2 && this.state !== 5) throw new Error('stall');
        if (data.length === 0) { this.state = 6; return; }
        if (value !== this.rx.length) return this.fail(8);
        if (value === 0) {
          // the real bootloader checks the header before accepting anything
          const h = parseImage(new Uint8Array([...data, ...new Uint8Array(16)]));
          const dv = new DataView(data.buffer, data.byteOffset, data.byteLength);
          if (data.length < 64 || dv.getUint16(0, true) !== VID || dv.getUint16(2, true) !== this.pid || h.format !== 1
            || ((256 - data.subarray(0, 0x3f).reduce((s, b) => (s + b) & 0xff, 0)) & 0xff) !== data[0x3f]) return this.fail(2);
        }
        this.rx.push(data.slice());
        this.state = 3;
      },
      in: async (req, value, length) => {
        assert.equal(req, 3);
        const answer = new Uint8Array([this.status, 1, 0, 0, this.state, 0]);
        if (this.state === 3) this.state = 5;                // block written
        else if (this.state === 6) this.state = 7;           // verifying
        else if (this.state === 7) {
          const all = new Uint8Array(this.rx.reduce((n, b) => n + b.length, 0));
          let o = 0; for (const b of this.rx) { all.set(b, o); o += b.length; }
          if (parseImage(all).errors.length) { this.state = 10; this.status = 2; } else { this.flash = all.subarray(64); this.state = 2; }
        }
        return answer.subarray(0, length);
      },
    };
  }
  fail(status) { this.state = 10; this.status = status; }
}
const noSleep = async () => {};
const unit = (pid, bcd = 0x0200) => ({
  vendorId: VID, productId: pid, deviceVersionMajor: bcd >> 8, deviceVersionMinor: (bcd >> 4) & 15, deviceVersionSubminor: bcd & 15,
  configurations: [{ interfaces: [{ interfaceNumber: 0, alternates: [{ interfaceClass: 0xfe, interfaceSubclass: 1 }] }, { interfaceNumber: 1, alternates: [{ interfaceClass: 1, interfaceSubclass: 1 }] }] }],
});

test('reads the OpenLab package and finds the revision A image', async () => {
  const pkg = await readPackage(mnl3);
  assert.equal(pkg.info.method, 'dfu');
  const im = pickImage(pkg, PID_REV_A);
  assert.deepEqual(im.header.errors, []);
  assert.equal(im.header.pid, PID_REV_A);
  assert.deepEqual(im.bytes.subarray(64), raw, 'package body is the raw image the emulator runs');
});

test('a package without firmware for the connected hardware is refused', async () => {
  const pkg = await readPackage(mnl3);
  assert.throws(() => pickImage(pkg, PID_REV_B), /no firmware for hardware 0x220B/);
});

test('damaged images are refused', () => {
  const good = wrap(raw, PID_REV_A);
  assert.deepEqual(parseImage(good).errors, []);
  const flipped = good.slice(); flipped[5000] ^= 1;
  assert.match(parseImage(flipped).errors.join(), /firmware checksum/);
  const header = good.slice(); header[0x0d] ^= 1;
  assert.match(parseImage(header).errors.join(), /header checksum/);
  assert.match(parseImage(good.subarray(0, good.length - 10)).errors.join(), /header says/);
  assert.match(parseImage(wrap(new Uint8Array(4096), PID_REV_A)).errors.join(), /vector table/);
});

test('hardware revision is decided from the USB ids', () => {
  const a = describeDevice(unit(PID_REV_A, 0x0030));
  assert.deepEqual([a.ok, a.revision, a.bootloader, a.dfuInterface], [true, 'A', false, 0]);
  assert.equal(describeDevice(unit(PID_REV_A)).bootloader, true);
  const b = describeDevice(unit(PID_REV_B));
  assert.deepEqual([b.ok, b.revision], [false, 'B']);
  assert.match(b.problems[0], /revision B/);
  assert.equal(describeDevice({ ...unit(PID_REV_A), vendorId: 0x1234 }).ok, false);
  assert.equal(describeDevice(unit(0x0204)).ok, false);
});

test('a full download ends with the firmware in flash, block by block', async () => {
  const boot = new FakeBootloader();
  const image = pickImage(await readPackage(mnl3), PID_REV_A).bytes;
  const seen = [];
  await new Dfu(boot.io(), noSleep).download(image, (done, total, phase) => seen.push([done, total, phase]));
  assert.deepEqual(boot.flash, raw);
  assert.equal(boot.state, 2);
  const blocks = Math.ceil(image.length / 64);
  assert.deepEqual(seen[0], [1, blocks, 'writing']);
  assert.equal(seen.filter((s) => s[2] === 'writing').length, blocks);
  assert.ok(!boot.log.some(([req]) => req === 0 || req === 0xf2), 'no detach or reset is sent after the download');
});

test('a bootloader left in dfuERROR is cleared first', async () => {
  const boot = new FakeBootloader();
  boot.fail(2);
  await new Dfu(boot.io(), noSleep).download(wrap(raw, PID_REV_A));
  assert.deepEqual(boot.flash, raw);
});

test('the bootloader rejecting the header stops the download at block 0', async () => {
  const boot = new FakeBootloader(PID_REV_B);     // a unit that wants a different image
  await assert.rejects(new Dfu(boot.io(), noSleep).download(wrap(raw, PID_REV_A)), (e) => e instanceof DfuError && /block 0 .*errFILE/.test(e.message));
  assert.equal(boot.flash, null);
  assert.equal(boot.rx.length, 0);
});

test('a body without its header is rejected', async () => {
  const boot = new FakeBootloader();
  await assert.rejects(new Dfu(boot.io(), noSleep).download(raw), /errFILE/);
  assert.equal(boot.flash, null);
});
