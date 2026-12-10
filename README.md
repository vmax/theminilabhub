# The MiniLab Hub

Community firmwares for the MiniLab 3 (hardware revision A) side by side: try one in a
browser emulator, install it, go back to stock.

Live at <https://theminilabhub.com>. Questions: <hello@theminilabhub.com>.

> Unofficial project, not affiliated with Arturia. No Arturia firmware, code or artwork is
> in this repository.

| path | what |
| --- | --- |
| `emu/` | The emulator: Rust workspace (ARMv6-M core, STM32G0B1 chip, MiniLab 3 board, CLI, wasm page). See [`emu/README.md`](emu/README.md). |
| `site/` | The hub: `build.mjs` (dependency-free Node script), `static/`, and the firmware catalog. |
| `site/catalog/<id>/` | One firmware: `firmware.json` plus the files of each version. |
| `.github/workflows/deploy.yml` | Tests, builds wasm + site, and deploys `dist/` to Cloudflare (needs the `CLOUDFLARE_API_TOKEN` secret). |
| `wrangler.jsonc` | Cloudflare config; manual deploy is `npx wrangler deploy` after building. |

```sh
node site/build.mjs --wasm                      # builds emulator and site into dist/
python3 -m http.server 8378 --directory dist    # http://localhost:8378/
cd emu && cargo test                            # emulator tests
```

The emulator page is `dist/emu/`. `?fw=<id>&v=<version>` picks a catalog entry,
`?image=<url>` loads any raw image, `&embed=1` shows only the instrument for an iframe.

## Adding a firmware or a version

Add `site/catalog/<id>/firmware.json` and `site/catalog/<id>/<version>/` with the raw `.bin`
(linked at `0x08008800`) and the `.mnl3` package; see `site/catalog/openlab/`. The build
refuses entries without source and licence, and images that are not raw application images.

## Licences

The site and emulator are GPL-3.0-or-later ([LICENSE](LICENSE)). Firmware files under
`site/catalog/` belong to their authors and keep their licences: OpenLab is
GPL-3.0-or-later by Thomas Foskolos, built unmodified from the commit named in its
`firmware.json`, with source at <https://github.com/akumanara/openlab-minilab3>.
