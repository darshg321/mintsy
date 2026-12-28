#!/bin/sh
# Packs BoardSim, moves the package to another place, makes it read-only, takes the sources and the compiler out of sight, and
# runs boards there. Needs bwrap.
# usage: tools/test-package.sh [PROFILE]
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
echo "in $work, which stays there if something fails"
fail() { echo "FAILED: $*" >&2; exit 1; }
tools/package.sh "$work/made" "${1:-release}"

echo "--- no paths of this computer"
found=$(grep -rlaF -e "$HOME" -e "$work" "$work/made" || true)
[ -z "$found" ] || fail "these know where they were made: $found"

mv "$work/made" "$work/elsewhere"
mkdir -p "$work/person/board"
cp crates/app/tests/demo/demo.net "$work/person/board/"
# the system read-only, the package at another path and read-only too, nothing of this computer's /home, no network
there() {
    bwrap --ro-bind /usr /usr --ro-bind /etc /etc --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 --proc /proc \
        --dev /dev --tmpfs /tmp --ro-bind "$work/elsewhere" /opt/boardsim --bind "$work/person" /home/person --unshare-net \
        --clearenv --setenv HOME /home/person --setenv PATH /usr/bin --chdir /home/person /opt/boardsim/boardsim "$@"
}
echo "--- a board"
there --json parts missing board/demo.net > "$work/missing" || fail "the board does not load"
grep -q XY1234 "$work/missing" || fail "the unknown part is not named"
! grep -q "compiled" "$work/missing" || fail "models are missing: $(cat "$work/missing")"
[ ! -e "$work/person/.cache" ] || fail "the index of the package did not fit"
there --json parts show bmp280 | grep -q '"entry": "bmp280"' || fail "an entry cannot be read"
there check board/demo.net > "$work/check" || true
grep -q "XY1234" "$work/check" || fail "check does not work: $(cat "$work/check")"

echo "--- an index that does not fit is written into the cache of the person"
chmod u+w "$work/elsewhere/library" "$work/elsewhere/library/.index.json"
echo "{" > "$work/elsewhere/library/.index.json"
there parts missing board/demo.net > /dev/null
ls "$work"/person/.cache/boardsim/library-*.json > /dev/null || fail "there is no index in the cache"

echo "--- parts of a person"
there --json parts new U3 board/demo.net --model Resistor > "$work/new" || fail "parts new: $(cat "$work/new")"
[ -f "$work/person/.config/boardsim/library/xy1234/part.toml" ] || fail "no entry was made: $(cat "$work/new")"
there parts build bmp280 | grep -q bmp280 || fail "bmp280 is not ready built"
rm -r "${work:?}"
echo "the package works anywhere"
