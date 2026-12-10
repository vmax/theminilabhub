// The flasher page: WebUSB transport and the three steps (firmware, unit, install).
// All checks and the download itself are in dfu.js.
import { BOOTLOADER_BCD, Dfu, PID_REV_A, VID, describeDevice, pickImage, readPackage } from './dfu.js';

const $ = (s) => document.querySelector(s);
const hex = (v, n = 4) => '0x' + v.toString(16).toUpperCase().padStart(n, '0');
const state = { image: null, imageName: '', device: null, info: null, busy: false };

function log(text, cls = '') {
  const row = document.createElement('div');
  if (cls) row.className = cls;
  row.textContent = `${new Date().toLocaleTimeString()}  ${text}`;
  $('#log').appendChild(row);
  $('#log').scrollTop = $('#log').scrollHeight;
}
function set(id, text, cls = '') {
  const e = $(id);
  e.textContent = text;
  e.className = 'verdict ' + cls;
}

// ------------------------------------------------------------------ step 1: firmware

async function useBytes(bytes, name, expectSha) {
  state.image = null;
  refresh();
  try {
    if (expectSha) {
      const digest = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map((b) => b.toString(16).padStart(2, '0')).join('');
      if (digest !== expectSha) throw new Error('the download does not match the checksum in the catalog');
    }
    const pkg = await readPackage(bytes);
    const im = pickImage(pkg, PID_REV_A);
    state.image = im.bytes;
    state.imageName = name;
    const version = pkg.info?.version_number ? `version ${pkg.info.version_number}, ` : '';
    set('#fwVerdict', `${name}: ${version}${im.header.bodyLength.toLocaleString('en')} bytes for hardware ${hex(PID_REV_A)}. Header and firmware checksums are correct${expectSha ? ', file matches the catalog' : ''}.`, 'ok');
    log(`firmware ready: ${name} (${im.name})`);
  } catch (err) {
    set('#fwVerdict', `${name}: ${err.message}`, 'bad');
    log(`firmware refused: ${err.message}`, 'bad');
  }
  refresh();
}

async function loadCatalog() {
  const sel = $('#fwSelect');
  try {
    const base = new URL('../catalog.json', location.href);
    const catalog = await (await fetch(base)).json();
    for (const fw of catalog.firmwares) {
      for (const v of fw.versions) {
        if (!v.package) continue;
        const o = new Option(`${fw.name} ${v.version}`, new URL(v.package, base).href);
        o.dataset.sha = v.packageSha256;
        sel.add(o);
      }
    }
  } catch { /* the page still works with a local file */ }
  sel.addEventListener('change', async () => {
    const o = sel.selectedOptions[0];
    if (!o.value) return;
    set('#fwVerdict', 'downloading…');
    try {
      const res = await fetch(o.value);
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      await useBytes(new Uint8Array(await res.arrayBuffer()), o.textContent, o.dataset.sha);
    } catch (err) {
      set('#fwVerdict', `could not download ${o.textContent}: ${err.message}`, 'bad');
    }
  });
  $('#fwFile').addEventListener('change', async (e) => {
    const f = e.target.files[0];
    if (!f) return;
    sel.value = '';
    await useBytes(new Uint8Array(await f.arrayBuffer()), f.name, null);
  });
}

// ------------------------------------------------------------------ step 2: the unit

function ioFor(device, iface) {
  const setup = (request, value) => ({ requestType: 'class', recipient: 'interface', request, value, index: iface });
  return {
    async out(request, value, data) {
      const r = await device.controlTransferOut(setup(request, value), data);
      if (r.status !== 'ok') throw new Error(`request ${hex(request, 2)} ${r.status}`);
    },
    async in(request, value, length) {
      const r = await device.controlTransferIn(setup(request, value), length);
      if (r.status !== 'ok') throw new Error(`request ${hex(request, 2)} ${r.status}`);
      return new Uint8Array(r.data.buffer, r.data.byteOffset, r.data.byteLength);
    },
  };
}

async function adopt(device) {
  const info = describeDevice(device);
  if (!info.ok) {
    state.device = null;
    state.info = null;
    set('#unitVerdict', `Refused: ${info.problems.join(' ')}`, 'bad');
    log(`unit refused (${info.id}): ${info.problems.join(' ')}`, 'bad');
    refresh();
    return false;
  }
  await device.open();
  if (device.configuration === null) await device.selectConfiguration(1);
  await device.claimInterface(info.dfuInterface);
  state.device = device;
  state.info = info;
  let extra = '';
  if (info.bootloader) {
    try {
      const st = await new Dfu(ioFor(device, info.dfuInterface)).getStatus();
      extra = ` Updater state: ${st.stateName}, ${st.statusName}.`;
    } catch (err) {
      extra = ` The updater did not answer a status request (${err.message}).`;
    }
  }
  set('#unitVerdict', `Hardware revision A confirmed (USB ${info.id}). ${info.bootloader ? 'The unit is in update mode.' : `It is running its firmware (device version ${hex(info.bcdDevice)}).`}${extra}`, 'ok');
  log(`unit accepted: ${info.id}, bcdDevice ${hex(info.bcdDevice)}, ${info.bootloader ? 'update mode' : 'firmware running'}`);
  refresh();
  return true;
}

async function connect() {
  // only revision A is offered by the browser's chooser; everything is checked again afterwards
  const device = await navigator.usb.requestDevice({ filters: [{ vendorId: VID, productId: PID_REV_A }] });
  return adopt(device);
}

// ------------------------------------------------------------------ step 3: install

async function waitForUpdater() {
  // after the restart the browser may see the updater as a device it already knows, or as a new one
  for (let i = 0; i < 40; i++) {
    await new Promise((r) => setTimeout(r, 250));
    for (const d of await navigator.usb.getDevices()) {
      const info = describeDevice(d);
      if (info.ok && info.bootloader) return d;
    }
  }
  return null;
}

async function install() {
  if (state.busy || !state.image || !state.device) return;
  state.busy = true;
  refresh();
  const bar = $('#progress');
  try {
    let { device, info } = state;
    if (!info.bootloader) {
      log('asking the firmware to restart into update mode…');
      try { await new Dfu(ioFor(device, info.dfuInterface)).detach(); } catch { /* the unit leaves mid-request */ }
      try { await device.close(); } catch { /* already gone */ }
      state.device = null;
      const found = await waitForUpdater();
      if (!found) {
        set('#unitVerdict', 'The unit restarted. Press “Connect unit” once more and pick it again; it is now in update mode.', 'warn');
        log('update mode: the browser needs you to pick the unit again');
        return;
      }
      if (!(await adopt(found))) return;
      ({ device, info } = state);
    }
    // last look before writing: still revision A, still the updater
    const again = describeDevice(device);
    if (!again.ok || !again.bootloader || device.productId !== PID_REV_A || again.bcdDevice !== BOOTLOADER_BCD) {
      throw new Error('the connected unit is not a revision A unit in update mode');
    }
    log(`writing ${state.imageName}: ${state.image.length.toLocaleString('en')} bytes in 64-byte blocks`);
    const st = await new Dfu(ioFor(device, info.dfuInterface)).download(state.image, (done, total, phase) => {
      bar.max = total;
      bar.value = done;
      $('#progressText').textContent = phase === 'writing' ? `${Math.round(done / total * 100)} %` : 'verifying…';
    });
    $('#progressText').textContent = 'done';
    set('#result', 'Firmware written and accepted by the unit. Unplug the USB cable and plug it back in to start it.', 'ok');
    log(`done: ${st.stateName}, ${st.statusName}. Replug the unit.`, 'ok');
    try { await device.close(); } catch { /* fine */ }
    state.device = null;
  } catch (err) {
    set('#result', `Stopped: ${err.message}. The updater inside the unit is untouched: reconnect and install again, or install the stock package the same way.`, 'bad');
    log(`stopped: ${err.message}`, 'bad');
  } finally {
    state.busy = false;
    refresh();
  }
}

// ------------------------------------------------------------------ wiring

function refresh() {
  const ready = !!state.image && !!state.device && $('#agree').checked && !state.busy;
  $('#install').disabled = !ready;
  $('#connect').disabled = state.busy || !navigator.usb;
  $('#install').textContent = state.info && !state.info.bootloader ? 'Restart into update mode and install' : 'Install';
}

if (!navigator.usb) {
  set('#unitVerdict', 'This browser has no WebUSB. Use Chrome or Edge on macOS, Linux, ChromeOS or Android.', 'bad');
} else {
  navigator.usb.addEventListener('disconnect', (e) => {
    if (e.device === state.device && !state.busy) {
      state.device = null;
      set('#unitVerdict', 'The unit was disconnected.', 'warn');
      refresh();
    }
  });
}
$('#connect').addEventListener('click', () => connect().catch((err) => {
  if (err.name === 'NotFoundError') set('#unitVerdict', 'No unit chosen. If the list was empty: the browser only offers hardware revision A (USB 0x1C75:0x020B), and on Windows the manufacturer’s driver keeps the unit to itself.', 'warn');
  else { set('#unitVerdict', `Could not open the unit: ${err.message}`, 'bad'); log(`connect failed: ${err.message}`, 'bad'); }
}));
$('#install').addEventListener('click', install);
$('#agree').addEventListener('change', refresh);
loadCatalog();
refresh();
