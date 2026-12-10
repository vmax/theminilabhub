# The MiniLab Hub: guide for agents

A static site (theminilabhub.com) listing community firmwares for the MiniLab 3 (hardware
revision A), plus a Rust emulator that runs those firmware images unmodified, natively and
in the browser. Unofficial; not affiliated with Arturia.

## Map

| path | what |
| --- | --- |
| `emu/` | Cargo workspace: the emulator. Details in `emu/README.md`. |
| `emu/crates/armv6m` | Cortex-M0+ core (Thumb, exceptions, NVIC, SysTick). No dependencies. |
| `emu/crates/stm32g0` | STM32G0B1 chip: `lib.rs` (memory map, clock/time, run loop, stop reasons, `Board` trait), `periph.rs` (register models). |
| `emu/crates/minilab3` | The board: `board.rs` (matrices, analog sources, input API), `oled.rs`, `leds.rs`, `iqs.rs` (touch controller), `midi.rs`, `lib.rs` (`MiniLab3` facade). Tests and golden screen frames in `tests/`. |
| `emu/crates/cli` | `ml3` headless runner (`--demo`, `--bench`, `--gaps`, `--trace`). |
| `emu/crates/web` | `src/lib.rs`: C-style wasm exports (no wasm-bindgen). `www/`: the emulator page (`index.html`, `app.js`, `synth.js`, `style.css`). |
| `site/build.mjs` | Dependency-free Node script that writes the whole site to `dist/` (git-ignored). All page HTML lives in this file. |
| `site/flash/` | Web flasher (`/flash/`): `dfu.js` (package reader, revision check, DFU download; no DOM, tested by `dfu.test.mjs` against a simulated updater) and `flash.js` (WebUSB + page). Untested on hardware until someone reports it. Never weaken the revision checks: only USB 1C75:020B, image header must match. |
| `site/static/` | `site.css`, `site.js` (starts embedded emulators on click), favicon. |
| `site/catalog/<id>/` | One firmware: `firmware.json` and `<version>/` with the raw `.bin` and the `.mnl3` package. |
| `.github/workflows/deploy.yml` | Runs the emulator tests, builds wasm + site, deploys `dist/` to Cloudflare when the `CLOUDFLARE_API_TOKEN` secret is set. |
| `wrangler.jsonc` | Cloudflare config: `dist/` as static assets on theminilabhub.com. Manual deploy: `npx wrangler deploy`. |

## Commands

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH     # cargo is not on the default PATH on this machine
cd emu && cargo test                               # core, chip and board tests
node site/build.mjs --wasm                         # emulator + site -> dist/
python3 -m http.server 8378 --directory dist       # http://localhost:8378/
```

Tests that need a firmware image look for `$OPENLAB_FIRMWARE`, `$OPENLAB_DIR`, or an OpenLab
checkout beside this repo (`../openlab-minilab3`), and skip with a message otherwise. The
core's differential test needs `arm-none-eabi-gcc` (`$ARM_GCC_BIN`).
`UPDATE_GOLDEN=1 cargo test` rewrites the golden screen frames; look at them before committing.

## Rules that are easy to break

- **Firmware runs unmodified.** Never patch an image or reach into firmware RAM to make
  something work; fix the model. The firmware source is the specification.
- **Unmodelled register access must stay visible.** It is logged once with address and PC
  and the boot test asserts the log is empty. Do not return a silent 0.
- **Inputs go through the board API** (`MiniLab3::key_down`, `pad_hit`, `knob_turn`, ...),
  from tests and from the page alike. Nothing below it.
- **Time is the cycle counter,** never the wall clock. Peripherals are event driven.
- **`armv6m`, `stm32g0`, `minilab3` have no wasm or UI dependency.** Keep it that way.
- **The page must give presses a minimum emulated duration** (`holder()` in `app.js`): a
  click shorter than one frame is otherwise invisible to the firmware's scan.
- **Finishes** (`.unit[data-skin]` in `www/style.css`, `SKINS` in `app.js`, `?skin=<id>`) are the colour editions the unit was sold in; colours are approximations from press descriptions. Add a finish in both places.
- **Sound** is the page's, not the unit's: `www/synth.js` plays the firmware's MIDI output with sampled voices from smplr (MIT, vendored unmodified in `www/vendor/`, samples downloaded from public libraries on first use) and falls back to its own oscillator voice.
- **The flat look** of the drawn panel follows github.com/grvcoelho/arturia as a visual reference only. That repository has no licence, so none of its code is here, and its Arturia and MiniLab wordmarks are deliberately not reproduced.
- **Site links are relative** so the build works at a domain root and under a sub-path.
- **Legends on the drawn panel match the hardware's printing** (pad 2 "Pad", pad 3 "Prog"),
  not a firmware's functions; those go in tooltips.

## Legal and licence

- Nothing from Arturia goes in: no stock firmware, bootloader, `.mnl3` of theirs, logo,
  wordmark, product photos or text derived from them. Every page keeps the "unofficial,
  not affiliated" notice.
- Site and emulator are GPL-3.0-or-later. Firmware under `site/catalog/` belongs to its
  author: each version must name its source commit and licence, and be an unmodified build
  of it. OpenLab is by Thomas Foskolos (github.com/akumanara/openlab-minilab3).

## Known limits

USB is inert (no host), so MIDI is observed on the DIN output only; no Web MIDI yet. Only
hardware revision A is modelled. The install instructions are OpenLab's and Windows-only.
