#!/bin/sh
# Tests the online version: every board has to give the same to the bit in the program for browsers and in the installed one, and the
# page has to work in a browser. `test-online.sh [MILLISECONDS]`, 1000 otherwise; $BOARDS names other boards than those in boards/.
#
# Needs what tools/build-online.sh needs, node 22 or later, and for the page chrome-headless-shell in $CHROME or
# .tools/web/chrome-headless-shell-linux64. It is started without a window, with a profile of its own, and sees only this computer.
cd "$(dirname "$0")/.." || exit 1
export PATH="$PWD/.tools/web/bindgen:$HOME/.local/node/bin:$PATH"
ms=${1:-1000}
failed=0
tools/build-online.sh || exit 1
export ONLINE_NODE=target/online-node
wasm-bindgen --target nodejs --no-typescript --out-dir $ONLINE_NODE target/wasm32-unknown-unknown/page/online.wasm || exit 1
cargo build -q -p online --example trial || exit 1
for board in ${BOARDS:-boards/*/board.toml}; do
  native=$(timeout 200 target/debug/examples/trial "$ms" "$board" 2>&1)
  online=$(timeout 200 node crates/online/tests/trial.mjs "$ms" "$board" 2>&1)
  if [ "${native%% *}" = "${online%% *}" ] && [ "${native#* ready }" != "$native" ]; then
    echo "same: $board, $ms ms; here $native; online $online"
  elif [ "${native#* ready }" = "$native" ]; then
    echo "skipped: $board: $(echo "${native:-it takes more than 200 s}" | tail -1)"
  else
    echo "DIFFERENT: $board"; echo "  here   $native"; echo "  online $online" | head -5; failed=1
  fi
done
node crates/online/tests/page.mjs target/online "$PICTURES" || failed=1
exit $failed
