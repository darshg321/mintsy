#!/bin/sh
# Installs what tools/release.sh has made on clean systems in virtual machines, uses it as a person would, and removes it.
#
# usage: tools/test-release.sh FOLDER [--board BOARD WORD] [SYSTEM...]
#   FOLDER is that of tools/release.sh. With two versions in it the older one is installed first, and the newer one over it.
#   BOARD is a folder with a board.toml, its KiCad project and a program that says WORD on a serial port behind USB; the example that
#   is installed with the program if none is named. Pictures of the app and a log for each system are put into FOLDER/tests.
#   SYSTEM: jammy noble debian fedora arch, all if none is named. The first time each is fetched and prepared (tools/linux/test/vm.py).
set -eu
[ $# -ge 1 ] || { sed -n 's/^# usage: /usage: /p' "$0" >&2; exit 2; }
folder=$(cd "$1" && pwd -P) board='' there=example word=what
shift
if [ "${1:-}" = --board ]; then
    board=$(cd "$2" && pwd -P) word=$3
    there=given/$(basename "$board")
    shift 3
fi
[ $# -gt 0 ] || set -- jammy noble debian fedora arch
cd "$(dirname "$0")/.."
vm=tools/linux/test/vm.py
mkdir -p "$folder/tests"
"$vm" images > /dev/null
failed=''
for system in "$@"; do
    case $system in
        jammy | noble | debian) files=$(cd "$folder" && ls boardsim_*_amd64.deb | sort -V) ;;
        *) files=$(cd "$folder" && ls boardsim-*-linux-x86_64.tar.xz | sort -V) ;;
    esac
    file=$(echo "$files" | head -n 1) newer=$(echo "$files" | tail -n 1)
    [ "$newer" != "$file" ] || newer=''
    echo "--- $system: $file $newer"
    "$vm" prepare "$system"
    "$vm" start "$system"
    guest() { timeout 300 "$vm" run "$system" "sh guest.sh $*"; }
    if {
        "$vm" put "$system" "$folder/$file" ${newer:+"$folder/$newer"} tools/linux/test/guest.sh tools/linux/test/disk.net crates/app/tests/demo/demo.net &&
            "$vm" run "$system" "mkdir -p given && mv $file $newer demo.net disk.net given/" &&
            { [ -z "$board" ] || { "$vm" put "$system" "$board" && "$vm" run "$system" "mv ${board##*/} given/"; }; } &&
            guest before && "$vm" run "$system" "cd given && sh ../guest.sh install $file" &&
            guest check given/demo.net && guest board "$there" "$word" &&
            { [ -z "$newer" ] || "$vm" run "$system" "cd given && sh ../guest.sh upgrade $newer demo.net $word"; } &&
            guest app boards/kept && "$vm" picture "$system" "$folder/tests/$system-wayland.png" &&
            guest app boards/kept x11 && "$vm" picture "$system" "$folder/tests/$system-x11.png" &&
            { [ "${file%.deb}" != "$file" ] || guest setup; } &&
            guest usb "$there" "$word" && guest byitself "$there" "$word" given/disk.net && guest asleep "$there" && "$vm" wake "$system" && guest awake &&
            { [ "${file%.deb}" != "$file" ] || guest unset; } &&
            guest remove "$file" && guest after
    } > "$folder/tests/$system.log" 2>&1; then echo "$system: all well"; else failed="$failed $system"; fi
    cat "$folder/tests/$system.log"
    "$vm" stop "$system"
done
[ -z "$failed" ] || { echo "FAILED:$failed" >&2; exit 1; }
