#!/usr/bin/env node
// Builds the whole site into ../dist: hub pages, firmware catalog and files, and the
// emulator page. No dependencies; Node 18+.
//
//   node site/build.mjs            assemble dist/ (needs the wasm module to be built already)
//   node site/build.mjs --wasm     build the wasm module with cargo first
//
// All links are relative, so the result works at a domain root and under a sub-path
// (for example https://<user>.github.io/<repo>/).

import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const dist = path.join(root, 'dist');
const REPO = 'https://github.com/vmax/theminilabhub';
const SITE = 'The MiniLab Hub';
const SITE_URL = (process.env.SITE_URL || 'https://theminilabhub.com').replace(/\/$/, '');
const pages = [];      // every page written, for sitemap.xml and llms.txt
const CONTACT = 'hello@theminilabhub.com';

const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const sha256 = (file) => createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const kb = (n) => (n / 1024).toFixed(1) + ' KB';

function write(rel, content) {
  const file = path.join(dist, rel);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

// ------------------------------------------------------------------ catalog

/** Read site/catalog/<id>/firmware.json, check the files it names, add sizes and checksums. */
function loadCatalog() {
  const dir = path.join(here, 'catalog');
  const firmwares = [];
  for (const id of fs.readdirSync(dir).sort()) {
    const meta = path.join(dir, id, 'firmware.json');
    if (!fs.existsSync(meta)) continue;
    const fw = JSON.parse(fs.readFileSync(meta, 'utf8'));
    if (fw.id !== id) throw new Error(`${meta}: id must be "${id}"`);
    for (const need of ['name', 'author', 'source', 'license']) {
      if (!fw[need]) throw new Error(`${meta}: "${need}" is required (the hub only lists firmware with public source and a licence)`);
    }
    for (const v of fw.versions) {
      v.files = {};
      for (const kind of ['image', 'package']) {
        if (!v[kind]) continue;
        const src = path.join(dir, id, v.version, v[kind]);
        if (!fs.existsSync(src)) throw new Error(`${meta}: ${v.version} names ${v[kind]}, which is not in ${path.dirname(src)}`);
        const rel = `fw/${id}/${v.version}/${v[kind]}`;
        fs.mkdirSync(path.dirname(path.join(dist, rel)), { recursive: true });
        fs.copyFileSync(src, path.join(dist, rel));
        v.files[kind] = { path: rel, size: fs.statSync(src).size, sha256: sha256(src) };
      }
      if (v.files.image) {
        // a raw application image starts with its vector table: stack in RAM, reset in the app area
        const b = fs.readFileSync(path.join(dist, v.files.image.path));
        const sp = b.readUInt32LE(0), pc = b.readUInt32LE(4);
        if (sp >>> 20 !== 0x200 || pc >>> 20 !== 0x080 || (pc & 1) === 0) {
          throw new Error(`${v.files.image.path} is not a raw image linked at 0x08008800 (SP ${sp.toString(16)}, PC ${pc.toString(16)})`);
        }
      }
    }
    firmwares.push(fw);
  }
  return firmwares;
}

/** What the emulator and other tools read. Paths are relative to catalog.json. */
function catalogJson(firmwares) {
  return {
    hub: SITE,
    hardware: 'MiniLab 3, hardware revision A (USB PID 0x020B, STM32G0B1)',
    loadAddress: '0x08008800',
    firmwares: firmwares.map((fw) => ({
      id: fw.id, name: fw.name, author: fw.author, source: fw.source, license: fw.license, hardware: fw.hardware,
      versions: fw.versions.map((v) => ({
        version: v.version, date: v.date, commit: v.commit,
        image: v.files.image?.path, imageSha256: v.files.image?.sha256,
        package: v.files.package?.path, packageSha256: v.files.package?.sha256,
      })),
    })),
  };
}

// ------------------------------------------------------------------ page shell

function page({ rel, title, description, body, here: current, head = '' }) {
  const depth = rel.split('/').length - 1;
  const url = `${SITE_URL}/${rel.replace(/index\.html$/, '')}`;
  if (rel !== '404.html') pages.push({ url, title, description });
  const r = depth ? '../'.repeat(depth) : './';
  const link = (href, label, key) => `<a href="${r}${href}"${current === key ? ' class="here"' : ''}>${label}</a>`;
  write(rel, `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(title)}</title>
<meta name="description" content="${esc(description)}">
<link rel="canonical" href="${url}">
<meta property="og:title" content="${esc(title)}">
<meta property="og:description" content="${esc(description)}">
<meta property="og:url" content="${url}">
<meta property="og:type" content="website">
<link rel="icon" href="${r}favicon.svg">
<link rel="stylesheet" href="${r}site.css">${head}
</head>
<body>
<div class="wrap">
  <nav class="nav">
    <a class="brand" href="${r}"><i></i>${SITE}</a>
    <div class="links">
      ${link('#firmware', 'Firmware', 'firmware')}
      ${link('emu/', 'Emulator', 'emu')}
      ${link('install/', 'Install &amp; revert', 'install')}
      ${link('flash/', 'Web flasher', 'flash')}
      ${link('submit/', 'Add yours', 'submit')}
      <a href="${REPO}">GitHub</a>
    </div>
  </nav>
${body(r)}
  <footer>
    <p><b>Unofficial.</b> ${SITE} is a community project and is not affiliated with, endorsed by or supported by Arturia.
    &ldquo;MiniLab&rdquo; is used only to name the hardware these firmwares run on. No Arturia firmware, code or artwork is hosted here.</p>
    <p>Installing third-party firmware is at your own risk. Every firmware listed leaves the unit's resident bootloader alone, so the stock firmware can be put back.</p>
    <p>Site and emulator: GPL-3.0-or-later, <a href="${REPO}">source</a>. Each firmware keeps its author's licence.</p>
    <p>Questions, or something that does not work: <a href="mailto:${CONTACT}">${CONTACT}</a>. Emulator bugs can also go to the <a href="${REPO}/issues">issue tracker</a>.</p>
  </footer>
</div>
<script src="${r}site.js" defer></script>
</body>
</html>
`);
}

/** A slot that becomes the emulator when the visitor asks for it (it is a busy little CPU). */
const emuSlot = (r, fw, v, label) => `
  <div class="emu" data-emu="${r}emu/?fw=${encodeURIComponent(fw.id)}&amp;v=${encodeURIComponent(v.version)}&amp;embed=1">
    <div class="poster"><div>
      <button class="btn primary" type="button">&#9654;&nbsp; ${esc(label)}</button>
      <p>Runs the real ${esc(fw.name)} ${esc(v.version)} image on an emulated STM32G0B1, in your browser. Nothing is installed.</p>
    </div></div>
  </div>`;

const hw = (h) => ({ 'rev-a': 'Rev A', 'rev-b': 'Rev B' })[h] ?? h;

// ------------------------------------------------------------------ pages

function home(firmwares) {
  const first = firmwares[0];
  const latest = first.versions[0];
  const faq = [
    ['Is there open-source firmware for the MiniLab 3?',
      `Yes. ${first.name} ${latest.version} by ${first.author} is a ${first.license} firmware written from scratch for hardware revision A (USB product ID 0x020B, STM32G0B1). Its source is at ${first.source}.`],
    ['Can I try MiniLab 3 firmware without flashing my unit?',
      `Yes. The emulator on this site runs the unmodified ${first.name} ${latest.version} image on an emulated STM32G0B1 in the browser, with all 25 keys, 8 pads, 8 knobs, 4 faders, both touch strips, the buttons, the 128x32 screen and the 12 LEDs working. Nothing is installed.`],
    ['How do I install custom firmware on a MiniLab 3?',
      'Over USB, through the unit\'s own update mode, the same one the manufacturer\'s updater uses. You need the firmware\'s .mnl3 package and the installer scripts from the firmware\'s repository. The steps are on the Install & revert page. Today they are written for Windows.'],
    ['Can I go back to the stock firmware?',
      'Yes. The firmware listed here replaces only the application area (from address 0x08008800). The resident bootloader is never written, so the stock firmware package can be installed again the same way. If the unit does not respond, hold any two of Shift, Hold, Oct- and Oct+ while plugging in USB to enter update mode.'],
    ['Does this work on every MiniLab 3?',
      'No. There are two hardware revisions that look the same. Firmware here is for revision A (USB product ID 0x020B). Revision B (0x220B) uses a different microcontroller that has not been identified, and nothing here runs on it.'],
    ['Is this an official Arturia site?',
      'No. It is an unofficial community project, not affiliated with or endorsed by Arturia, and it hosts no Arturia firmware, code or artwork.'],
  ];
  const faqLd = { '@context': 'https://schema.org', '@type': 'FAQPage',
    mainEntity: faq.map(([q, a]) => ({ '@type': 'Question', name: q, acceptedAnswer: { '@type': 'Answer', text: a } })) };
  page({
    rel: 'index.html',
    title: `${SITE} – open firmware for the MiniLab 3`,
    description: 'Community firmwares for the MiniLab 3 controller: try them in a browser emulator, install them, and go back to stock whenever you like.',
    head: `\n<script type="application/ld+json">${JSON.stringify(faqLd).replace(/</g, '\\u003c')}</script>`,
    body: (r) => `
  <section class="hero">
    <h1>Other firmwares for your <em>MiniLab&nbsp;3</em>.</h1>
    <p class="lead">Community firmwares side by side. Try one in the browser on an emulated unit, install it over USB, and go back to stock whenever you like.</p>
    <div class="cta">
      <a class="btn primary" href="#try">Try it in the browser</a>
      <a class="btn" href="#firmware">Browse firmware</a>
    </div>
  </section>

  <section id="try">
    ${emuSlot(r, first, latest, `Start ${first.name} ${latest.version}`)}
    <p class="dim">Click keys and pads, drag knobs, faders and strips. Right-click Shift to latch it, then hit a pad.
    <a href="${r}emu/?fw=${first.id}&amp;v=${latest.version}">Open the full emulator</a> for the MIDI monitor.</p>
  </section>

  <h2 id="firmware">Firmware</h2>
  <div class="grid">
    ${firmwares.map((fw) => {
      const v = fw.versions[0];
      return `<article class="card">
      <h3><a href="${r}firmware/${fw.id}/">${esc(fw.name)}</a></h3>
      <div class="meta">${esc(v.version)} &middot; by ${esc(fw.author)} &middot; ${esc(fw.license)}</div>
      <p>${esc(fw.tagline)}</p>
      <div>${fw.hardware.map((h) => `<span class="tag">${hw(h)}</span>`).join('')}${v.files.image ? '<span class="tag ok">runs in the emulator</span>' : ''}</div>
      <div class="row">
        <a class="btn primary" href="${r}firmware/${fw.id}/">Details</a>
        ${v.files.image ? `<a class="btn" href="${r}emu/?fw=${fw.id}&amp;v=${v.version}">Try</a>` : ''}
      </div>
    </article>`;
    }).join('\n    ')}
    <article class="card ghost">
      <h3>Yours?</h3>
      <p>There is room for more than one. If you have written firmware for this hardware, or want to, the pin map, update format and an emulator to develop against are all public.</p>
      <div class="row"><a class="btn" href="${r}submit/">Add a firmware</a></div>
    </article>
  </div>

  <h2>How it works</h2>
  <div class="steps">
    <div><h3>Try</h3><p>The emulator runs the same image that goes onto the hardware, with every control on the panel working. See what a firmware does before touching your unit.</p></div>
    <div><h3>Install</h3><p>Firmware goes in through the unit's own USB update mode, the one the manufacturer's updater uses. No opening the case, no programmer.</p></div>
    <div><h3>Revert</h3><p>Only the application is replaced. The resident bootloader is never written, so the stock firmware can always be installed again the same way.</p></div>
  </div>

  <h2>Which unit do I have?</h2>
  <p>There are two hardware revisions that look the same from outside. Firmware here is for <b>revision A</b> (USB product ID <code>0x020B</code>, STM32G0B1).
  Revision B (<code>0x220B</code>) uses a different, not yet identified microcontroller and is not supported by anything listed here.
  <a href="${r}install/#revision">How to check</a>.</p>

  <h2 id="faq">Questions</h2>
  ${faq.map(([q, a]) => `<h3>${esc(q)}</h3>\n  <p>${esc(a)}</p>`).join('\n  ')}
`,
  });
}

function firmwarePage(fw) {
  const latest = fw.versions[0];
  page({
    rel: `firmware/${fw.id}/index.html`,
    title: `${fw.name} – ${SITE}`,
    description: fw.tagline,
    here: 'firmware',
    body: (r) => `
  <header class="head">
    <h1>${esc(fw.name)}</h1>
    <p class="lead">${esc(fw.tagline)}</p>
    <p class="dim">By <a href="${esc(fw.authorUrl ?? fw.source)}">${esc(fw.author)}</a> &middot;
      <a href="${esc(fw.licenseUrl ?? fw.source)}">${esc(fw.license)}</a> &middot;
      <a href="${esc(fw.source)}">source</a> &middot;
      ${fw.hardware.map(hw).join(', ')} only</p>
    <div class="cta">
      ${latest.files.package ? `<a class="btn primary" href="${r}${latest.files.package.path}" download>Download ${esc(latest.version)} (.mnl3)</a>` : ''}
      <a class="btn" href="${r}install/">How to install</a>
    </div>
  </header>

  ${latest.files.image ? emuSlot(r, fw, latest, `Try ${fw.name} ${latest.version}`) : ''}

  ${fw.summary.map((p) => `<p>${esc(p)}</p>`).join('\n  ')}

  <h2>What the controls do</h2>
  <div class="tablewrap"><table>
    <tr><th>Control</th><th>Behaviour</th></tr>
    ${fw.controls.map(([a, b]) => `<tr><td>${esc(a)}</td><td>${esc(b)}</td></tr>`).join('\n    ')}
  </table></div>
  ${fw.shortcuts ? `<h3>Shift combinations</h3>
  <div class="tablewrap"><table>
    ${fw.shortcuts.map(([a, b]) => `<tr><td>${esc(a)}</td><td>${esc(b)}</td></tr>`).join('\n    ')}
  </table></div>` : ''}
  ${fw.pages ? `<h3>Screen pages</h3><p class="dim">Push the main encoder to step through them.</p>
  <div class="pills">${fw.pages.map((p) => `<span>${esc(p)}</span>`).join('')}</div>` : ''}

  <h2 id="versions">Versions</h2>
  ${fw.versions.map((v) => `
  <h3>${esc(v.version)} <span class="dim" style="font-weight:400">&middot; ${esc(v.date)}</span></h3>
  <p>${esc(v.notes ?? '')}</p>
  <div class="tablewrap"><table>
    ${v.files.package ? `<tr><td>Install package</td><td><a href="${r}${v.files.package.path}" download>${esc(v.package)}</a> (${kb(v.files.package.size)})<div class="sha">sha256 ${v.files.package.sha256}</div></td></tr>` : ''}
    ${v.files.image ? `<tr><td>Raw image</td><td><a href="${r}${v.files.image.path}" download>${esc(v.image)}</a> (${kb(v.files.image.size)}), loads at <code>0x08008800</code><div class="sha">sha256 ${v.files.image.sha256}</div></td></tr>` : ''}
    <tr><td>Source</td><td><a href="${esc(fw.source)}/tree/${esc(v.commit)}">${esc(fw.source.replace('https://', ''))} @ ${esc(v.commit.slice(0, 7))}</a>${v.toolchain ? `, built with ${esc(v.toolchain)}` : ''}</td></tr>
    ${v.emulator ? `<tr><td>In the emulator</td><td>${esc(v.emulator)} <a href="${r}emu/?fw=${fw.id}&amp;v=${v.version}">Open</a></td></tr>` : ''}
  </table></div>`).join('\n')}
  <p class="note"><b>Licence.</b> ${esc(fw.name)} is ${esc(fw.license)}. The files above are unmodified builds of the linked commit; the complete corresponding source is at that link. This hub did not write ${esc(fw.name)} and does not speak for its author; report firmware bugs <a href="${esc(fw.source)}/issues">upstream</a>.</p>
`,
  });
}

function installPage(firmwares) {
  const fw = firmwares[0];
  const v = fw.versions[0];
  page({
    rel: 'install/index.html',
    title: `Install and revert – ${SITE}`,
    description: 'How to check your hardware revision, install a firmware over USB and go back to stock.',
    here: 'install',
    body: (r) => `
  <header class="head">
    <h1>Install &amp; revert</h1>
    <p class="lead">Firmware is installed through the unit's own USB update mode. The same route puts the stock firmware back.</p>
  </header>
  <p class="note"><b>Read first.</b> This is unofficial firmware, installed at your own risk and without any involvement of the manufacturer.
  The steps below are the ones documented by <a href="${esc(fw.source)}">${esc(fw.name)}</a>, whose tools do the installing; today they are written for Windows.</p>

  <h2 id="revision">1. Check the hardware revision</h2>
  <p>In Windows Device Manager open the device, then <i>Details &rarr; Hardware Ids</i>:</p>
  <div class="tablewrap"><table>
    <tr><th>Hardware Id</th><th>Revision</th><th></th></tr>
    <tr><td><code>VID_1C75&amp;PID_020B</code></td><td>A (STM32G0B1)</td><td>Supported by the firmware listed here.</td></tr>
    <tr><td><code>VID_1C75&amp;PID_220B</code></td><td>B (unidentified MCU)</td><td><b>Do not install.</b> Nothing here runs on it yet.</td></tr>
  </table></div>

  <h2>2. Get the files</h2>
  <ul class="plain">
    <li>The firmware package, for example <a href="${r}${v.files.package.path}" download>${esc(v.package)}</a>.</li>
    <li>The installer scripts: <code>tools/</code> in the <a href="${esc(fw.source)}">${esc(fw.name)} repository</a> (Python 3).</li>
    <li>Keep a copy of the stock firmware package from the manufacturer's site (its updater downloads it), so you can go back. It is not hosted here.</li>
  </ul>

  <h2>3. Install</h2>
  <p>The unit's manufacturer USB driver must be installed (it comes with their control software). Close that software and any DAW first.</p>
<pre><code>pip install python-rtmidi
python tools/flash_mnl3.py list                       # finds the unit, writes nothing
python tools/flash_mnl3.py flash ${esc(v.package)}      # install
python tools/usb_reset.py                             # start the new firmware (or replug)</code></pre>
  <p class="dim">On Windows the MIDI ports may not come back until the MIDI service restarts: in an administrator PowerShell run
  <code>taskkill /F /FI "SERVICES eq midisrv"</code> then <code>Start-Service midisrv</code>, or reboot.</p>

  <p class="note"><b>No Windows?</b> The <a href="${r}flash/">web flasher</a> does the same from Chrome on macOS, Linux, ChromeOS or Android. It is experimental and checks the hardware revision before writing.</p>

  <h2 id="revert">4. Go back to stock</h2>
  <p>Flash the stock package the same way:</p>
<pre><code>python tools/flash_mnl3.py flash &lt;stock package&gt;.mnl3</code></pre>
  <p>The manufacturer's own updater works as well, because the unit still answers it.</p>

  <h2>If the unit does not respond</h2>
  <p>The firmware listed here only replaces the application area (from <code>0x08008800</code>); the resident bootloader below it is never written. Ways into update mode, in order:</p>
  <ul class="plain">
    <li><b>Buttons:</b> hold any two of Shift, Hold, Oct&minus;, Oct+ while plugging in USB.</li>
    <li><b>From the computer:</b> the installer script, or SysEx <code>F0 7D 4F 4C 7F F7</code> (${esc(fw.name)}).</li>
    <li><b>Automatically:</b> ${esc(fw.name)} falls back to the updater after a crash or three hangs in a row.</li>
    <li><b>Last resort:</b> an SWD programmer on the microcontroller inside the unit.</li>
  </ul>
  <p class="dim">You can watch the button rescue work without risking anything: in the <a href="${r}emu/">emulator</a>, latch Oct&minus; and Oct+ (right-click) and press <i>Power cycle</i>.</p>
  <p>If an install went wrong and none of this helps, write to <a href="mailto:${CONTACT}">${CONTACT}</a> and say what the unit does when you plug it in.</p>
`,
  });
}

function flashPage() {
  page({
    rel: 'flash/index.html',
    title: `Web flasher – ${SITE}`,
    description: 'Install firmware on a MiniLab 3 (hardware revision A) from the browser over WebUSB, with the hardware revision checked before anything is written.',
    here: 'flash',
    body: (r) => `
  <header class="head">
    <h1>Web flasher <span class="tag warn">experimental</span></h1>
    <p class="lead">Installs a firmware package from this page over USB, without the Python tools. Chrome or Edge on macOS, Linux, ChromeOS or Android.</p>
  </header>
  <p class="note"><b>Not yet confirmed on a real unit.</b> The update sequence follows the documented protocol and passes its tests against a simulated updater, but nobody has reported a successful install with this page yet. The updater inside the unit is never written, so a failed install is recoverable; still, this is at your own risk.</p>
  <p class="note"><b>Windows:</b> the manufacturer's USB driver keeps the unit to itself, so the browser cannot open it. Use the <a href="${r}install/">Python tools</a> there.</p>

  <h2>1. Firmware</h2>
  <div class="row">
    <label>From the hub <select id="fwSelect"><option value="">choose…</option></select></label>
    <label class="btn">or a .mnl3 file from disk<input id="fwFile" type="file" accept=".mnl3,.bin" hidden></label>
  </div>
  <p class="dim">To go back to stock, pick the manufacturer's own .mnl3 package from your disk. Only the image for hardware revision A is ever taken from a package.</p>
  <p id="fwVerdict" class="verdict">No firmware chosen.</p>

  <h2>2. Unit</h2>
  <div class="row"><button id="connect" class="btn primary" type="button">Connect unit</button></div>
  <p id="unitVerdict" class="verdict">Not connected.</p>
  <p class="dim">The browser only offers units that report USB <code>0x1C75:0x020B</code> (hardware revision A). The ids are checked again after you pick one, and once more right before writing. A revision B unit (<code>0x220B</code>) is refused.</p>

  <h2>3. Install</h2>
  <label class="check"><input type="checkbox" id="agree"> I understand this is unofficial firmware, installed at my own risk, and I have the stock package to go back.</label>
  <div class="row"><button id="install" class="btn primary" type="button" disabled>Install</button>
    <progress id="progress" value="0" max="1"></progress> <span id="progressText" class="dim"></span></div>
  <p id="result" class="verdict"></p>
  <p class="dim">What happens: the running firmware is asked to restart into the unit's own update mode (the browser may ask you to pick the unit once more), the package is sent in 64-byte blocks, and the unit verifies it. Do not unplug until it says done. Then replug the cable to start the new firmware.</p>

  <h3>Log</h3>
  <div id="log" class="log"></div>
  <script type="module" src="flash.js"></script>
`,
  });
}

function submitPage() {
  page({
    rel: 'submit/index.html',
    title: `Add a firmware – ${SITE}`,
    description: 'What a firmware needs to be listed on the hub, and how to develop one against the emulator.',
    here: 'submit',
    body: (r) => `
  <header class="head">
    <h1>Add a firmware</h1>
    <p class="lead">The hub lists any firmware for this hardware that people can inspect, install and undo.</p>
  </header>

  <h2>What it needs</h2>
  <ul class="plain">
    <li><b>Public source and a licence</b> that allows redistribution of the builds listed here.</li>
    <li><b>Your own code.</b> Nothing copied or derived from the manufacturer's firmware, and none of their binaries or artwork.</li>
    <li><b>The bootloader stays.</b> The image is linked at <code>0x08008800</code>, ends by <code>0x0803FFF7</code>, and never writes below its own start.</li>
    <li><b>A way back.</b> The firmware answers the USB detach request the stock updater sends, so the stock firmware can be reinstalled without opening the unit.</li>
    <li><b>Says which hardware revision</b> it is for.</li>
  </ul>

  <h2>What to send</h2>
  <p>A pull request to <a href="${REPO}">the hub's repository</a> adding one folder:</p>
<pre><code>site/catalog/&lt;id&gt;/
  firmware.json            name, author, source, licence, what the controls do, versions
  &lt;version&gt;/
    &lt;name&gt;.bin             raw image linked at 0x08008800 (what the emulator runs)
    &lt;name&gt;.mnl3            update package (what people install)</code></pre>
  <p>Copy <a href="${REPO}/blob/main/site/catalog/openlab/firmware.json"><code>catalog/openlab/firmware.json</code></a> as a starting point.
  Each version names the exact source commit it was built from. The site build refuses an entry without source and licence, or an image that is not a raw application image.</p>

  <h2>Developing against the emulator</h2>
  <p>You do not need to flash a unit for every change. The <a href="${r}emu/">emulator</a> takes any raw image: use <i>Load image&hellip;</i>, drop the file on the page,
  or pass <code>?image=&lt;url&gt;</code>. It models the microcontroller and the board (key and panel matrices, pads and faders on the ADC, screen, LEDs, touch strips, DIN MIDI out);
  USB is not emulated yet. Anything your firmware touches that is not modelled is listed on the page with the address and program counter, instead of quietly reading zero.</p>
  <p>The same emulator runs headless for tests: see <a href="${REPO}/tree/main/emu"><code>emu/</code></a>.</p>

  <h2>Embedding</h2>
  <p>To show a firmware running on your own page:</p>
<pre><code>&lt;iframe src="https://&lt;this site&gt;/emu/?fw=&lt;id&gt;&amp;v=&lt;version&gt;&amp;embed=1"&gt;&lt;/iframe&gt;</code></pre>
  <p>The machine-readable list of firmwares, versions, files and checksums is <a href="${r}catalog.json"><code>catalog.json</code></a>.</p>
`,
  });
}

// ------------------------------------------------------------------ assemble

if (process.argv.includes('--wasm')) {
  execFileSync('cargo', ['build', '--release', '-p', 'ml3-web', '--target', 'wasm32-unknown-unknown'], { cwd: path.join(root, 'emu'), stdio: 'inherit' });
}
const wasm = path.join(root, 'emu/target/wasm32-unknown-unknown/release/ml3_web.wasm');
if (!fs.existsSync(wasm)) {
  console.error('The emulator is not built. Run: node site/build.mjs --wasm');
  process.exit(1);
}

fs.rmSync(dist, { recursive: true, force: true });
fs.mkdirSync(dist, { recursive: true });

const firmwares = loadCatalog();
write('catalog.json', JSON.stringify(catalogJson(firmwares), null, 2) + '\n');

for (const f of fs.readdirSync(path.join(here, 'static'))) fs.copyFileSync(path.join(here, 'static', f), path.join(dist, f));

const www = path.join(root, 'emu/crates/web/www');
for (const f of ['index.html', 'style.css', 'app.js', 'synth.js', 'vendor/smplr.mjs', 'vendor/smplr.LICENSE']) {
  fs.mkdirSync(path.dirname(path.join(dist, 'emu', f)), { recursive: true });
  fs.copyFileSync(path.join(www, f), path.join(dist, 'emu', f));
}
fs.mkdirSync(path.join(dist, 'emu/pkg'), { recursive: true });
fs.copyFileSync(wasm, path.join(dist, 'emu/pkg/ml3_web.wasm'));

home(firmwares);
firmwares.forEach(firmwarePage);
installPage(firmwares);
flashPage();
submitPage();
for (const f of ['dfu.js', 'flash.js']) fs.copyFileSync(path.join(here, 'flash', f), path.join(dist, 'flash', f));
page({
  rel: '404.html', title: `Not found – ${SITE}`, description: 'Page not found.',
  body: () => `<header class="head"><h1>Nothing here</h1><p class="lead">That page does not exist. <a href="/">Back to the hub</a>.</p></header>`,
});
write('.nojekyll', '');

// for search engines and for language models that read the web
write('sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${[...pages.map((p) => p.url), `${SITE_URL}/emu/`].map((u) => `  <url><loc>${esc(u)}</loc></url>`).join('\n')}
</urlset>
`);
write('robots.txt', `User-agent: *\nAllow: /\n\nSitemap: ${SITE_URL}/sitemap.xml\n`);
write('llms.txt', `# ${SITE}

> Community firmwares for the MiniLab 3 MIDI controller (hardware revision A, USB product ID 0x020B, STM32G0B1): try one in a browser emulator, install it over USB, and go back to the stock firmware at any time. Unofficial; not affiliated with Arturia.

Key facts:
- The emulator runs unmodified firmware images on an emulated STM32G0B1 in the browser (Rust compiled to WebAssembly). Every panel control works; USB is not emulated, MIDI is observed on the DIN output.
- Firmware listed here replaces only the application area (from 0x08008800). The resident bootloader is never written, so the stock firmware can be reinstalled.
- Hardware revision B (USB product ID 0x220B) is not supported.

## Firmware
${firmwares.map((fw) => `- [${fw.name} ${fw.versions[0].version}](${SITE_URL}/firmware/${fw.id}/): ${fw.tagline} By ${fw.author}, ${fw.license}, source ${fw.source}`).join('\n')}

## Pages
${pages.map((p) => `- [${p.title}](${p.url}): ${p.description}`).join('\n')}
- [Emulator](${SITE_URL}/emu/): the full emulator page with MIDI monitor; ?fw=<id>&v=<version> picks a firmware, ?image=<url> loads any raw image, &embed=1 shows only the instrument

## Data
- [catalog.json](${SITE_URL}/catalog.json): firmwares, versions, files and SHA-256 checksums
- [Source](${REPO}): site and emulator, GPL-3.0-or-later
`);

const count = fs.readdirSync(dist, { recursive: true }).filter((f) => fs.statSync(path.join(dist, f)).isFile()).length;
console.log(`dist/: ${count} files, ${firmwares.length} firmware(s): ${firmwares.map((f) => `${f.name} ${f.versions.map((v) => v.version).join(', ')}`).join('; ')}`);
