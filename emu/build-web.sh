#!/bin/sh
# Build the browser version: wasm module into crates/web/www/pkg/, and a copy of the
# firmware image into crates/web/www/firmware/ when one can be found (both git-ignored).
#
#   ./build-web.sh            build
#   ./build-web.sh serve      build, then serve http://localhost:8377/
set -e
cd "$(dirname "$0")"
command -v cargo >/dev/null 2>&1 || export PATH="/opt/homebrew/opt/rustup/bin:$PATH"

cargo build --release -p ml3-web --target wasm32-unknown-unknown
www=crates/web/www
mkdir -p "$www/pkg" "$www/firmware"
cp target/wasm32-unknown-unknown/release/ml3_web.wasm "$www/pkg/"

fw="${OPENLAB_FIRMWARE:-}"
for c in "${OPENLAB_DIR:-/nonexistent}/firmware/build/openlab.bin" ../firmware/build/openlab.bin ../../openlab-minilab3/firmware/build/openlab.bin; do
  [ -z "$fw" ] && [ -f "$c" ] && fw="$c"
done
if [ -n "$fw" ] && [ -f "$fw" ]; then
  cp "$fw" "$www/firmware/openlab.bin"
  echo "firmware: $fw"
else
  rm -f "$www/firmware/openlab.bin"
  echo "firmware image not found: the page will ask for one (Load image...)"
fi
ls -l "$www/pkg/ml3_web.wasm"

if [ "$1" = "serve" ]; then
  echo "http://localhost:8377/"
  exec python3 -m http.server 8377 --bind 127.0.0.1 --directory "$www"
fi
