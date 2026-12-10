# MiniLab 3 emulator for OpenLab

Runs the **unmodified** OpenLab firmware image (`firmware/build/openlab.bin`) on an emulated
STM32G0B1 inside a model of the MiniLab 3 rev A board, natively and in the browser (wasm).
Unofficial, not affiliated with Arturia; nothing from Arturia is in here.

| crate | what |
| --- | --- |
| `crates/armv6m` | Cortex-M0+ core: Thumb, exceptions, NVIC, SysTick. No dependencies. |
| `crates/stm32g0` | The chip: memory map, RCC/clock, GPIO, timers, ADC+DMA, USART, SPI, I2C, IWDG, FLASH, inert USB. Talks to the outside through the `Board` trait. |
| `crates/minilab3` | The board (key/panel matrices, OLED, LED chain, IQS572 touch controller, analog sources) and the `MiniLab3` API in physical terms. |
| `crates/cli` | `ml3`: headless runner (`--demo`, `--bench`, `--gaps`, `--trace`). |
| `crates/web` | wasm exports + the static page in `www/`. |

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH   # if cargo is not on PATH
cargo test                    # core, chip and board tests
cargo run --release -p ml3 -- --demo --bench
./build-web.sh serve          # http://localhost:8377/
```

The firmware image is a build product and is located at run time: `$OPENLAB_FIRMWARE`,
`$OPENLAB_DIR/firmware/build/openlab.bin`, `../firmware/build/openlab.bin` (this folder
inside the OpenLab repo) or `../../openlab-minilab3/firmware/build/openlab.bin` (beside it).
Tests that need it are skipped with a message when it is missing; set
`OPENLAB_REQUIRE_FIRMWARE=1` to fail instead. The core's differential test also needs
`arm-none-eabi-gcc` (`$ARM_GCC_BIN`, or `.tools/armgcc/bin` of the OpenLab repo).

Golden screen frames live in `crates/minilab3/tests/golden/`; `UPDATE_GOLDEN=1 cargo test`
rewrites them, and every run leaves PNGs of the actual frames in `target/tmp/`.

Anything the firmware touches that is not modelled is recorded with address and PC
(`MiniLab3::unmodelled()`, `ml3 --trace`, "Unmodelled accesses" on the page). A reset with the
bootloader magic, a starved watchdog or a core lockup stops the machine and is reported.
