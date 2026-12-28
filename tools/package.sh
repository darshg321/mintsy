#!/bin/sh
# Makes a folder with everything that BoardSim needs. It can be moved to any place and to any computer of the same kind, and can be
# read-only there, like /usr/lib/boardsim:
#
#   boardsim, boardsim-gui   the programs
#   library/                 the parts: entries, models with their sources, and the models compiled for these very programs
#   examples/                a board with its program, to try it with
#   crates/, Cargo.*         what a model of somebody is compiled against; nothing else needs them, nor a compiler
#
# usage: tools/package.sh FOLDER [PROFILE] [--datasheets]
#   FOLDER is new or empty. PROFILE is one of Cargo.toml, release if none is given. The datasheets are half a gigabyte;
#   `boardsim parts fetch` gets them too.
set -eu
folder=${1:-} profile=release sheets="--exclude=./library/datasheets"
[ -n "$folder" ] || { sed -n 's/^# usage: /usage: /p' "$0"; exit 1; }
shift
for word in "$@"; do
    case $word in --datasheets) sheets='' ;; *) profile=$word ;; esac
done
mkdir -p "$folder"
folder=$(cd "$folder" && pwd)
[ -z "$(ls -A "$folder")" ] || { echo "$folder is not empty" >&2; exit 1; }
cd "$(dirname "$0")/.."
home=$(pwd)

# The programs must not know where they were made: not where their library was, and no folders in the places of errors.
export BOARDSIM_PACKED=1 CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$home/target/package}"
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$home=boardsim --remap-path-prefix=$folder=boardsim"
export RUSTFLAGS="$RUSTFLAGS --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"
# lines and names of the sources are for whoever develops it: they make the programs four times as large, and optimising with them
# takes four times the memory
letters=$(echo "$profile" | tr 'a-z-' 'A-Z_')
export "CARGO_PROFILE_${letters}_DEBUG=false" "CARGO_PROFILE_${letters}_STRIP=symbols"
gui=''
[ ! -d crates/gui ] || gui="-p gui"
# shellcheck disable=SC2086
cargo build --profile "$profile" -p boardsim $gui
made=$CARGO_TARGET_DIR/$profile
[ "$profile" != dev ] || made=$CARGO_TARGET_DIR/debug
for program in boardsim ${gui:+boardsim-gui}; do cp "$made/$program" "$folder/"; done

# Of our crates only those that models are made with, and what these need for their own tests: cargo wants all of that to be there.
wanted=$(sed -n 's/^name = "\(.*\)"/\1/p' library/models/*/Cargo.toml library/cores/*/Cargo.toml | sort -u) before=''
while [ "$wanted" != "$before" ]; do
    before=$wanted
    # shellcheck disable=SC2046
    wanted=$(cargo tree --locked --quiet --edges normal,build,dev --prefix none --format '{p}' $(printf -- ' --package %s' $before) > "$folder/tree" &&
        sed -n "s:^\([^ ]*\) .*(\(proc-macro) (\)*$home/.*:\1:p" "$folder/tree" | sort -u)
done
rm "$folder/tree"
own=''
for crate in crates/*; do
    name=$(sed -n 's/^name = "\(.*\)"/\1/p' "$crate/Cargo.toml" | head -n 1)
    echo "$wanted" | grep -qx "$name" || own="$own --exclude=./$crate"
done
# shellcheck disable=SC2086
tar cf - --exclude=target --exclude=./library/.built --exclude=./library/.index.json --exclude=./library/.datasheets $sheets \
    --exclude=build --exclude=.gitattributes --exclude=./library/cores/*/testdata $own ./library ./crates ./Cargo.toml ./Cargo.lock | tar xpf - -C "$folder"
# Boards to try it with, for whoever has none at hand: the app offers each folder. All are ours. A program that is not in git is taken
# if somebody has built it here; without its program a board is no example.
mkdir "$folder/examples"
for board in demo long-clock; do
    [ -f "boards/$board/board.toml" ] || continue
    missing=$(sed -n 's/^file = "\(.*\)"$/\1/p' "boards/$board/board.toml" | while read -r file; do [ -f "boards/$board/$file" ] || echo "$file"; done)
    if [ -n "$missing" ]; then
        echo "LEFT OUT: the example $board, because its program $missing is not there; boards/$board/board.toml says how it is built" >&2
        continue
    fi
    # it is linked with the work of others, whose licences have to come along
    if grep -q '^file = "build/' "boards/$board/board.toml" && [ ! -f "boards/$board/NOTICE" ]; then
        echo "LEFT OUT: the example $board, because boards/$board/NOTICE, which names the libraries in its program, is not there" >&2
        continue
    fi
    # of what a compiler leaves behind only the program itself
    (cd boards && { git ls-files "$board" 2> /dev/null | grep . || find "$board" -path "$board/build" -prune -o -type f -print; } > "$folder/list" &&
        sed -n 's/^file = "\(.*\)"$/\1/p' "$board/board.toml" | sed "s:^:$board/:" >> "$folder/list" && sort -u "$folder/list" -o "$folder/list" &&
        tar cf - -T "$folder/list") | tar xpf - -C "$folder/examples"
    rm "$folder/list"
done
# packages keep whole seconds only, and the index of the library goes by the time of the files
find "$folder/library" -name part.toml -exec touch -d "@${SOURCE_DATE_EPOCH:-$(date +%s -r Cargo.lock)}" {} +
# from the sources in the package, with the program in the package: that shows that they are complete
unset CARGO_TARGET_DIR BOARDSIM_LIBRARY
export BOARDSIM_HOME="$folder"
"$folder/boardsim" parts build
rm -r "${folder:?}/library/.built/target"
"$folder/boardsim" parts list > /dev/null # writes the index
# with the time at which it was written; for a release that is the same whenever it is made
[ -z "${SOURCE_DATE_EPOCH:-}" ] || sed -i "s/\"written\":[0-9]*/\"written\":$((SOURCE_DATE_EPOCH + 3600))000000000/" "$folder/library/.index.json"
echo "$folder:"
(cd "$folder" && du -sh boardsim* library library/.built crates)
