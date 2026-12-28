#!/bin/sh
# Makes a folder with everything that BoardSim needs, to be moved to where it is to stay, or to another computer:
#
#   boardsim, boardsim-gui   the programs
#   library/                 the parts: entries, models with their sources, and the models compiled for these very programs
#   crates/, Cargo.*         sources for somebody who writes a model of his own; nothing else needs them, nor a compiler
#
# usage: tools/package.sh FOLDER [PROFILE] [--datasheets]
#   PROFILE is one of Cargo.toml, release if none is given. The datasheets are half a gigabyte; `boardsim parts fetch` gets them too.
set -eu
folder=${1:-} profile=release sheets="--exclude=./library/datasheets"
[ -n "$folder" ] || { sed -n 's/^# usage: /usage: /p' "$0"; exit 1; }
shift
for word in "$@"; do
    case $word in --datasheets) sheets= ;; *) profile=$word ;; esac
done
mkdir -p "$folder"
folder=$(cd "$folder" && pwd)
mark=$folder/library/.packaged
[ -z "$(ls -A "$folder")" ] || [ -f "$mark" ] || { echo "$folder has something else in it" >&2; exit 1; }
cd "$(dirname "$0")/.."

made=target/$profile
[ "$profile" != dev ] || made=target/debug
gui=
[ ! -d crates/gui ] || gui="-p gui"
# shellcheck disable=SC2086
cargo build --profile "$profile" -p boardsim $gui
built=$("$made/boardsim" --json parts build | sed -n 's/^ *"folder": "\(.*\)",*$/\1/p')
[ -d "$built" ] || { echo "the models have not been compiled" >&2; exit 1; }

rm -rf "$folder/crates" "$folder/library"
# with the exact times of the files, so that the index of the library holds
# shellcheck disable=SC2086
tar cf - --format=posix --exclude=target --exclude=./library/.built --exclude=./library/.datasheets $sheets --exclude=./crates/e2e \
    ./library ./crates ./Cargo.toml ./Cargo.lock | tar xpf - -C "$folder"
mkdir -p "$folder/library/.built"
cp -a "$built" "$folder/library/.built/"
for program in boardsim ${gui:+boardsim-gui}; do cp "$made/$program" "$folder/"; done
: > "$mark"
echo "$folder:"
(cd "$folder" && du -sh boardsim* library library/.built crates)
