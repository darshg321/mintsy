#!/bin/sh
# Makes the online version in target/online: a folder for any web server, also below another address. The server needs no program
# and no special headers, and the page asks no other server for anything.
#
# Needs: rustup target add wasm32-unknown-unknown, and wasm-bindgen of the version in Cargo.lock, in the PATH or in .tools/web/bindgen.
# With an argument "quick" it is compiled in less time, and is larger.
#
# wasm-opt is left out: it took a tenth off the program, but made the download 3 % larger and no board faster (version 134, Dec 28).
set -e
cd "$(dirname "$0")/.."
export PATH="$PWD/.tools/web/bindgen:$PATH"
out=target/online
profile=page
[ "$1" != quick ] || profile=dev
folder=$profile
[ $profile != dev ] || folder=debug

# instructions that every browser has since 2023, and a stack as deep as that of a thread on a computer
RUSTFLAGS="$RUSTFLAGS -Ctarget-feature=+simd128 -Clink-arg=-zstack-size=4194304" \
  cargo build --profile $profile --target wasm32-unknown-unknown -p online --lib
rm -rf $out && mkdir -p $out
wasm-bindgen --target web --no-typescript --remove-name-section --out-name program --out-dir $out target/wasm32-unknown-unknown/$folder/online.wasm
cp crates/online/web/* $out/
# so that the page can say how far the download is
sed -i "s/<html lang=\"en\">/<html lang=\"en\" data-program=\"$(wc -c < $out/program_bg.wasm)\">/" $out/index.html
cp crates/gui/fonts/LICENSE.txt $out/fonts-license.txt
[ -f boards/demo/build/demo.elf ] || boards/demo/firmware/build.sh || echo "without the program of the demo there is no example"
[ -f boards/pico/build/micropython.uf2 ] || boards/pico/get-micropython.sh || echo "without MicroPython there is one example less"
[ -f boards/icebreaker-lights/build/lights.bin ] || boards/icebreaker-lights/build.sh || echo "without yosys and nextpnr there is one example less"
# in a folder of its own it keeps what it works out about the copper, which goes along with the examples
XDG_CACHE_HOME="$PWD/target/online-cache" cargo run -q -p online --example pack -- $out/examples
for file in $(cd $out && find . -type f | sort); do
  printf '%8d kB %8d kB gzip  %s\n' $(($(wc -c < $out/$file) / 1024)) $(($(gzip -9c $out/$file | wc -c) / 1024)) "$file"
done
