#!/bin/sh
# Makes the online version in target/online: a folder for any web server, also below another address. The server needs no program
# and no special headers, and the page asks no other server for anything.
#
# Needs: rustup target add wasm32-unknown-unknown; wasm-bindgen of the version in Cargo.lock and wasm-opt (binaryen), in the PATH or in
# .tools/web/{bindgen,binaryen/bin}. With an argument "quick" it is compiled in less time and runs a third slower.
set -e
cd "$(dirname "$0")/.."
export PATH="$PWD/.tools/web/bindgen:$PWD/.tools/web/binaryen/bin:$PATH"
out=target/online
profile=online
[ "$1" != quick ] || profile=dev
folder=$profile
[ $profile != dev ] || folder=debug

# instructions that every browser has since 2023, and a stack as deep as that of a thread on a computer
RUSTFLAGS="$RUSTFLAGS -Ctarget-feature=+simd128 -Clink-arg=-zstack-size=4194304" \
  cargo build --profile $profile --target wasm32-unknown-unknown -p online --lib
rm -rf $out && mkdir -p $out
wasm-bindgen --target web --no-typescript --remove-name-section --out-name program --out-dir $out target/wasm32-unknown-unknown/$folder/online.wasm
if [ $profile = online ]; then
  # only instructions that browsers have; wasm-opt would use newer ones as well
  wasm-opt -O3 --enable-simd --enable-bulk-memory --enable-bulk-memory-opt --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-reference-types --enable-multivalue \
    --strip-debug --strip-producers -o $out/small.wasm $out/program_bg.wasm
  mv $out/small.wasm $out/program_bg.wasm
fi
cp crates/online/web/* $out/
# so that the page can say how far the download is
sed -i "s/<html lang=\"en\">/<html lang=\"en\" data-program=\"$(wc -c < $out/program_bg.wasm)\">/" $out/index.html
cp crates/gui/fonts/LICENSE.txt $out/fonts-license.txt
cargo run -q -p online --example pack -- $out/examples
for file in $(cd $out && find . -type f | sort); do
  printf '%8d kB %8d kB gzip  %s\n' $(($(wc -c < $out/$file) / 1024)) $(($(gzip -9c $out/$file | wc -c) / 1024)) "$file"
done
