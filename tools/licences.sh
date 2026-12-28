#!/bin/sh
# Prints the licences of everything in a package of BoardSim that others have made: crates, the Rust library, boot ROMs, chip
# databases, fonts and themes. Texts that several share are printed once. Needs cargo and the sources of the crates on this computer.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -r "${work:?}"' EXIT
rule="$(printf '%080d' 0 | tr 0 -)"

echo "boardsim contains the work of others. Our thanks to all of them. What each asks for follows."
echo
# "bitflags 2.11.0 MIT OR Apache-2.0"; ours have no licence there
cargo tree --locked --workspace --edges normal --target x86_64-unknown-linux-gnu --prefix none --format '{p}|{l}|{r}' |
    sed 's/ (proc-macro)//; s/ (\*)$//' | grep . | grep -v "($(pwd)" | sort -u > "$work/crates"
registry=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/ | head -n 1)
while IFS='|' read -r crate licence source; do
    folder="$registry$(echo "$crate" | sed 's/ v/-/; s/ .*//')"
    [ -d "$folder" ] || { echo "no sources of $crate in $registry" >&2; exit 1; }
    echo "$crate, $licence, $source" >> "$work/list"
    found=''
    for file in "$folder"/LICEN[CS]E* "$folder"/COPYING* "$folder"/COPYRIGHT* "$folder"/NOTICE* "$folder"/*/OFL.txt "$folder"/*/UFL.txt; do
        [ -f "$file" ] || continue
        found=yes
        sum=$(tr -d '\r' < "$file" | tr -s ' \n' '  ' | sha256sum | cut -c 1-16)
        [ -f "$work/$sum.text" ] || tr -d '\r' < "$file" > "$work/$sum.text"
        echo "$crate" >> "$work/$sum.crates"
    done
    [ -n "$found" ] || echo "$crate ($licence)" >> "$work/without"
done < "$work/crates"
echo "Crates, with the licences that their authors offer"
echo "$rule"
cat "$work/list"
if [ -f "$work/without" ]; then
    printf '\nThese come without a text of their own; the texts of the licences they name are below.\n\n'
    cat "$work/without"
fi
for text in "$work"/*.text; do
    printf '\n%s\n' "$rule"
    sort -u "${text%.text}.crates" | tr '\n' ';' | sed 's/;$//; s/;/, /g' | fold -s -w 120
    printf '\n%s\n\n' "$rule"
    cat "$text"
done
printf '\n%s\nThe standard library of Rust, https://www.rust-lang.org, MIT OR Apache-2.0, texts as above\n%s\n\n' "$rule" "$rule"
echo "Copyright (c) The Rust Project Contributors"
find library crates boards/demo boards/long-clock -not -path '*/datasheets/*' -not -path '*/target/*' -not -path '*/build/*' \( -name 'NOTICE*' -o -name 'LICEN[CS]E*' \) 2> /dev/null |
    sort | while read -r file; do
    printf '\n%s\n%s\n%s\n\n' "$rule" "${file%/*}" "$rule"
    cat "$file"
done
# the text that a program linked with the Arduino core has to come with; every Debian and Ubuntu has it, also tools/build-root.sh
text=/usr/share/common-licenses/LGPL-2.1
if grep -qs LGPL-2.1 boards/*/NOTICE; then
    [ -f "$text" ] || { echo "no $text here, which the program of an example asks for" >&2; exit 1; }
    printf '\n%s\nGNU Lesser General Public License 2.1\n%s\n\n' "$rule" "$rule"
    cat "$text"
fi
printf '\n%s\nThemes: the colours of these palettes\n%s\n\n' "$rule" "$rule"
grep -h '^# .*[Cc]opyright' crates/gui/themes/*.toml | sed 's/^# //' | sort -u
