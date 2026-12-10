// Firmware packages (.mnl3) and the USB DFU download, as documented in OpenLab's
// docs/update-protocol.md. No browser APIs in here except DecompressionStream, so the same
// code runs under `node --test` against a simulated bootloader.
//
// Safety rules this module enforces before a single byte is written:
//   * the unit must report USB 1C75:020B (hardware revision A); 1C75:220B (revision B) and
//     anything else is refused;
//   * the image must carry the same product id in its header, have valid header and body
//     checksums, and load at 0x08008800 without reaching past 0x0803FFF7;
//   * the unit must be in update mode (bootloader) and in dfuIDLE.

export const VID = 0x1c75;
export const PID_REV_A = 0x020b;
export const PID_REV_B = 0x220b;
export const BOOTLOADER_BCD = 0x0200;
export const LOAD_ADDR = 0x08008800;
export const LAST_ADDR = 0x0803fff7;
export const HEADER_SIZE = 64;
export const BLOCK_SIZE = 64;

const hex = (v, n = 4) => '0x' + v.toString(16).toUpperCase().padStart(n, '0');
const sum8 = (bytes) => { let s = 0; for (const b of bytes) s = (s + b) & 0xff; return s; };

// ------------------------------------------------------------------ images and packages

/** Parse and check one image (64-byte header + flash contents). */
export function parseImage(bytes) {
  const errors = [];
  if (bytes.length < HEADER_SIZE + 8) return { errors: ['file is shorter than an image header'] };
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const h = {
    vid: dv.getUint16(0, true), pid: dv.getUint16(2, true), size: dv.getUint32(6, true),
    bodyChecksum: bytes[0x0a], format: bytes[0x0b], load: dv.getUint32(0x0c, true), last: dv.getUint32(0x10, true),
    headerChecksum: bytes[0x3f],
  };
  const body = bytes.subarray(HEADER_SIZE);
  if (h.vid !== VID) errors.push(`vendor id ${hex(h.vid)} is not ${hex(VID)}`);
  if (h.format !== 1) errors.push(`unknown header format ${h.format}`);
  if (((256 - sum8(bytes.subarray(0, 0x3f))) & 0xff) !== h.headerChecksum) errors.push('header checksum does not match');
  if (h.size !== body.length) errors.push(`header says ${h.size} bytes of firmware, file has ${body.length}`);
  else if (((256 - sum8(body)) & 0xff) !== h.bodyChecksum) errors.push('firmware checksum does not match');
  if (h.load !== LOAD_ADDR) errors.push(`load address ${hex(h.load, 8)} is not ${hex(LOAD_ADDR, 8)}`);
  if (h.last !== LAST_ADDR) errors.push(`last address ${hex(h.last, 8)} is not ${hex(LAST_ADDR, 8)}`);
  if (h.load + body.length - 1 > LAST_ADDR) errors.push('firmware does not fit in the application area');
  if (body.length >= 8) {
    // a firmware starts with its vector table: stack pointer in RAM, reset vector in the application area
    const sp = dv.getUint32(HEADER_SIZE, true), pc = dv.getUint32(HEADER_SIZE + 4, true);
    if (sp >>> 20 !== 0x200 || pc < LOAD_ADDR || pc > LAST_ADDR || (pc & 1) === 0) errors.push('firmware does not start with a valid vector table');
  }
  return { ...h, bodyLength: body.length, errors };
}

async function inflateRaw(bytes) {
  const stream = new Blob([bytes]).stream().pipeThrough(new DecompressionStream('deflate-raw'));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/** Read a .mnl3 package (a ZIP with info.json and one image per hardware revision). */
export async function readPackage(bytes) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let eocd = -1;
  for (let i = bytes.length - 22; i >= Math.max(0, bytes.length - 65557); i--) {
    if (dv.getUint32(i, true) === 0x06054b50) { eocd = i; break; }
  }
  if (eocd < 0) {
    // not a ZIP: maybe a bare image with its header
    const header = parseImage(bytes);
    if (!header.errors.length) return { info: null, images: [{ name: 'image', bytes, header }] };
    throw new Error('this is not a .mnl3 package (no ZIP directory found)');
  }
  const count = dv.getUint16(eocd + 10, true);
  let p = dv.getUint32(eocd + 16, true);
  const files = new Map();
  for (let n = 0; n < count; n++) {
    if (dv.getUint32(p, true) !== 0x02014b50) throw new Error('damaged ZIP directory');
    const method = dv.getUint16(p + 10, true), csize = dv.getUint32(p + 20, true);
    const nlen = dv.getUint16(p + 28, true), xlen = dv.getUint16(p + 30, true), clen = dv.getUint16(p + 32, true);
    const local = dv.getUint32(p + 42, true);
    const name = new TextDecoder().decode(bytes.subarray(p + 46, p + 46 + nlen));
    const start = local + 30 + dv.getUint16(local + 26, true) + dv.getUint16(local + 28, true);
    const raw = bytes.subarray(start, start + csize);
    if (method === 0) files.set(name, raw.slice());
    else if (method === 8) files.set(name, await inflateRaw(raw));
    else throw new Error(`${name}: unsupported ZIP compression ${method}`);
    p += 46 + nlen + xlen + clen;
  }
  if (!files.has('info.json')) throw new Error('package has no info.json');
  const info = JSON.parse(new TextDecoder().decode(files.get('info.json')));
  const images = (info.images ?? []).map((ent) => {
    const data = files.get(ent.file_name);
    if (!data) throw new Error(`package lists ${ent.file_name} but does not contain it`);
    return { name: ent.file_name, productId: Number(ent.productid), bytes: data, header: parseImage(data) };
  });
  return { info, images };
}

/** The one image of a package that is for hardware with USB product id `pid`. Throws if there is none or it is damaged. */
export function pickImage(pkg, pid) {
  const match = pkg.images.filter((im) => im.header.pid === pid);
  if (match.length !== 1) {
    const have = pkg.images.map((im) => hex(im.header.pid ?? 0)).join(', ') || 'none';
    throw new Error(`this package has no firmware for hardware ${hex(pid)} (it contains: ${have})`);
  }
  const im = match[0];
  if (im.productId !== undefined && im.productId !== pid) throw new Error('package index and image header disagree about the hardware');
  if (im.header.errors.length) throw new Error(`${im.name} is damaged: ${im.header.errors.join('; ')}`);
  return im;
}

// ------------------------------------------------------------------ the unit

/**
 * Look at a USB device (WebUSB's USBDevice, or anything shaped like it) and decide whether it
 * is a revision A unit we may talk to. Never throws; `ok` is false with `problems` filled in.
 */
export function describeDevice(dev) {
  const problems = [];
  const out = { ok: false, revision: null, bootloader: false, dfuInterface: null, problems, id: `${hex(dev.vendorId)}:${hex(dev.productId)}` };
  if (dev.vendorId !== VID) {
    problems.push(`not this manufacturer's device (${out.id})`);
    return out;
  }
  if (dev.productId === PID_REV_B) {
    out.revision = 'B';
    problems.push('this is hardware revision B (USB product id 0x220B). The firmware here is for revision A only and must not be installed on it.');
    return out;
  }
  if (dev.productId !== PID_REV_A) {
    problems.push(`unknown product id ${hex(dev.productId)}: not a MiniLab 3 revision A`);
    return out;
  }
  out.revision = 'A';
  const bcd = (dev.deviceVersionMajor << 8) | (dev.deviceVersionMinor << 4) | dev.deviceVersionSubminor;
  out.bcdDevice = bcd;
  out.bootloader = bcd === BOOTLOADER_BCD;
  for (const cfg of dev.configurations ?? []) {
    for (const itf of cfg.interfaces ?? []) {
      const alt = itf.alternates?.[0] ?? itf.alternate;
      if (alt && alt.interfaceClass === 0xfe && alt.interfaceSubclass === 0x01) out.dfuInterface = itf.interfaceNumber;
    }
  }
  if (out.dfuInterface === null) problems.push('the unit shows no firmware-update (DFU) interface');
  out.ok = problems.length === 0;
  return out;
}

// ------------------------------------------------------------------ DFU

export const DFU_STATE = ['appIDLE', 'appDETACH', 'dfuIDLE', 'dfuDNLOAD-SYNC', 'dfuDNBUSY', 'dfuDNLOAD-IDLE',
  'dfuMANIFEST-SYNC', 'dfuMANIFEST', 'dfuMANIFEST-WAIT-RESET', 'dfuUPLOAD-IDLE', 'dfuERROR'];
export const DFU_STATUS = ['OK', 'errTARGET', 'errFILE', 'errWRITE', 'errERASE', 'errCHECK_ERASED', 'errPROG', 'errVERIFY',
  'errADDRESS', 'errNOTDONE', 'errFIRMWARE', 'errVENDOR', 'errUSBR', 'errPOR', 'errUNKNOWN', 'errSTALLEDPKT'];
const REQ = { DETACH: 0, DNLOAD: 1, GETSTATUS: 3, CLRSTATUS: 4, ABORT: 6, VENDOR_DETACH: 0xf2 };

export class DfuError extends Error {}

/**
 * `io` carries class requests to the DFU interface:
 *   io.out(request, value, data?)  -> Promise<void>
 *   io.in(request, value, length)  -> Promise<Uint8Array>
 * `sleep(ms)` is injectable so tests do not wait.
 */
export class Dfu {
  constructor(io, sleep = (ms) => new Promise((r) => setTimeout(r, ms))) {
    this.io = io;
    this.sleep = sleep;
  }

  async getStatus() {
    const d = await this.io.in(REQ.GETSTATUS, 0, 6);
    if (d.length < 6) throw new DfuError('the unit did not answer the status request (is it in update mode?)');
    return {
      status: d[0], poll: d[1] | (d[2] << 8) | (d[3] << 16), state: d[4],
      statusName: DFU_STATUS[d[0]] ?? `status ${d[0]}`, stateName: DFU_STATE[d[4]] ?? `state ${d[4]}`,
    };
  }

  /** Ask the running firmware to restart into update mode. The unit drops off the bus. */
  async detach() {
    try {
      await this.io.out(REQ.VENDOR_DETACH, 0);     // what the manufacturer's driver sends
    } catch {
      await this.io.out(REQ.DETACH, 1000);         // standard DFU_DETACH
    }
  }

  /** Bring a bootloader that was left in an error or half-way state back to dfuIDLE. */
  async toIdle() {
    let st = await this.getStatus();
    if (st.state === 10) {
      await this.io.out(REQ.CLRSTATUS, 0);
      st = await this.getStatus();
    }
    if (st.state !== 2 && st.state !== 10) {
      await this.io.out(REQ.ABORT, 0);
      st = await this.getStatus();
    }
    if (st.state !== 2) throw new DfuError(`the unit is not ready for an update (${st.stateName}, ${st.statusName})`);
    return st;
  }

  /**
   * Send a whole image (header included) and let the bootloader verify it.
   * Resolves once the bootloader reports the image valid. The unit is NOT reset: resetting
   * during verification would leave the image marked invalid.
   */
  async download(image, onProgress = () => {}) {
    await this.toIdle();
    const blocks = Math.ceil(image.length / BLOCK_SIZE);
    for (let n = 0; n < blocks; n++) {
      await this.io.out(REQ.DNLOAD, n, image.subarray(n * BLOCK_SIZE, (n + 1) * BLOCK_SIZE));
      for (let tries = 0; ; tries++) {
        const st = await this.getStatus();
        if (st.status !== 0) throw new DfuError(`the unit rejected block ${n} of ${blocks}: ${st.statusName} (${st.stateName})`);
        if (st.state === 5) break;
        if ((st.state !== 3 && st.state !== 4) || tries > 2000) throw new DfuError(`unexpected state after block ${n}: ${st.stateName}`);
        await this.sleep(Math.min(st.poll || 1, 2000));
      }
      onProgress(n + 1, blocks, 'writing');
    }
    await this.io.out(REQ.DNLOAD, blocks);          // zero length: "that was all", starts verification
    for (let waited = 0; waited < 60000;) {
      const st = await this.getStatus();
      if (st.status !== 0) throw new DfuError(`the unit did not accept the firmware: ${st.statusName} (${st.stateName})`);
      if (st.state === 2 || st.state === 8) return st;      // dfuIDLE, or waiting for a replug
      if (st.state !== 6 && st.state !== 7 && st.state !== 5) throw new DfuError(`unexpected state while verifying: ${st.stateName}`);
      onProgress(blocks, blocks, 'verifying');
      const wait = Math.min(Math.max(st.poll, 20), 2000);
      await this.sleep(wait);
      waited += wait;
    }
    throw new DfuError('the unit did not finish verifying the firmware within a minute');
  }
}
