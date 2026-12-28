#!/bin/sh
# Runs in a clean system made by vm.py, as the user who sits at it. Each step ends with "ok" or says what failed.
#
# guest.sh before                    notes which files there are
# guest.sh install FILE              a .deb with the package manager, an archive with its install.sh
# guest.sh check NETLIST             what needs no program
# guest.sh board FOLDER WORD         a board with its program: the serial port has to say WORD, a project keeps what happened
# guest.sh app BOARD [x11]           opens the app on the screen, with Wayland or X11
# guest.sh setup                     does what `setup usb` tells an administrator to do, where no .deb has done it; `unset` undoes it
# guest.sh usb BOARD WORD            the board as a USB device of this system, with a serial terminal that knows nothing of boardsim
# guest.sh byitself BOARD WORD DISK  a running board is there for every program without a word; DISK, a board that is a USB disk, is not
# guest.sh acts BOARD KEYBOARD DISK PYTHON   what would act by itself waits: the sketch usb_keyboard of crates/e2e on the board, and
#                                    MicroPython for the Pico, a serial port that is told to come back as a disk
# guest.sh asleep BOARD             plugs the board in and puts this system to sleep; `awake`, after waking it, looks whether it is back
# guest.sh upgrade FILE NETLIST WORD  a newer version over this one: the project, settings and a part of the user's own stay as they were
# guest.sh remove FILE               and `after` says what is left
set -eu
PATH=$HOME/.local/bin:$PATH
fail() { echo "FAILED: $*" >&2; exit 1; }
ok() { echo "ok      $*"; }
# as if started from the menu: within the session of the person at the screen, not that of ssh
session() { systemd-run --user --quiet --collect "$@"; }
within() { systemd-run --user --quiet --collect --scope "$@"; } # and wait for it
ports() { ls /dev/ttyACM* /dev/ttyUSB* 2> /dev/null || true; }
# switches a board on. If it does not answer, what each of its threads waits for is of interest
load() {
    ! within timeout 60 boardsim load "$1" --temporary > /tmp/load 2>&1 || return 0
    pgrep -af boardsim || true
    for thread in /proc/"$(pgrep -f 'boardsim serve' | head -n 1)"/task/*; do
        [ ! -e "$thread" ] || { cat "$thread/comm"; sudo cat "$thread/stack"; }
    done
    sudo dmesg | tail -n 15
    fail "load $1: $(tail -n 3 /tmp/load)"
}
# some boards speak when they are spoken to, once they and their port are there
ask() { sleep 2; within_ten_seconds 'boardsim serial write help > /dev/null 2>&1' || fail "nothing takes a word: $(boardsim usb)"; }
within_ten_seconds() { for _ in $(seq 40); do ! eval "$1" || return 0; sleep 0.25; done; return 1; }
files() {
    sudo find / /home/person -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /tmp -o -path /var/tmp -o -path /var/log -o -path /var/lib/apt \
        -o -path /home/person/.cache/mesa_shader_cache -o -path /var/lib/systemd -o -path /var/cache -o -path /home/person/boards -o -path /home/person/given \) -prune -o -print | sort -u
}

# the board that comes with the program
if [ "${2:-}" = example ]; then
    step=$1; shift 2
    set -- "$step" "$(dirname "$(readlink -f "$(command -v boardsim)")")/examples/demo" "$@"
fi
case $1 in
before) files > /tmp/before; ok "$(wc -l < /tmp/before) files" ;;
install)
    case $2 in
    *.deb)
        sudo DEBIAN_FRONTEND=noninteractive apt-get -qy install "./$2" > /tmp/install.log 2>&1 || { tail -5 /tmp/install.log; fail "apt"; }
        grep '^ *boardsim\|^Need to get\|^After this' /tmp/install.log || true ;;
    *)
        rm -rf /tmp/unpacked && mkdir /tmp/unpacked && tar xf "$2" -C /tmp/unpacked
        /tmp/unpacked/*/install.sh || fail "install.sh"
        rm -rf /tmp/unpacked ;;
    esac
    ok "$(boardsim --version), $(boardsim-gui --version)" ;;
check)
    code=0; boardsim check "$2" > /tmp/check || code=$?
    [ $code -le 1 ] || fail "check: $(cat /tmp/check)"
    ! grep -qi "compil" /tmp/check || fail "models are missing: $(cat /tmp/check)"
    [ -s /tmp/check ] || fail "check says nothing"
    [ ! -e ~/.cache/boardsim ] || fail "the index of the library does not fit and was made again"
    ok "check $2: $(head -n 1 /tmp/check)" ;;
board)
    rm -rf ~/boards/kept && mkdir -p ~/boards
    boardsim load "$2" --project ~/boards/kept > /tmp/load 2>&1 || fail "load: $(tail -3 /tmp/load)"
    ask
    boardsim serial read --until "$3" --seconds 8 > /tmp/serial 2>&1 || fail "serial: $(tail -3 /tmp/serial)"
    grep -q "$3" /tmp/serial || fail "the port does not say $3: $(tail -3 /tmp/serial)"
    boardsim findings > /tmp/findings
    boardsim stop > /dev/null
    [ -f ~/boards/kept/board.toml ] || fail "there is no project"
    ok "board $2: the program says $3, $(wc -l < /tmp/findings) lines of findings, the project has $(ls ~/boards/kept | tr '\n' ' ')" ;;
app)
    display="-E WAYLAND_DISPLAY=wayland-1"
    pkill -x boardsim-gui || true
    while pgrep -x boardsim-gui > /dev/null; do sleep 0.1; done
    if [ "${3:-}" = x11 ]; then
        # an X server in a window, with nothing but the app in it
        pgrep -x Xwayland > /dev/null || session $display Xwayland :5 -shm $(Xwayland -help 2>&1 | grep -o -- "^-geometry" | sed "s/$/ 1280x740/")
        display="-E DISPLAY=:5 -E WAYLAND_DISPLAY="
        for _ in $(seq 40); do [ -S /tmp/.X11-unix/X5 ] && break; sleep 0.1; done
    fi
    # as the menu starts it
    entry=/usr/share/applications/boardsim.desktop
    [ -e "$entry" ] || entry=$HOME/.local/share/applications/boardsim.desktop
    # shellcheck disable=SC2086
    session $display -E LIBGL_ALWAYS_SOFTWARE=1 --unit=app-$$ sh -c "exec $(sed -n "s|^Exec=\(.*\) %f$|\1|p" "$entry") '$2' > /tmp/app.log 2>&1"
    for _ in $(seq 40); do boardsim sessions 2> /dev/null | grep -q . && break; sleep 0.25; done
    sleep 2
    pgrep -x boardsim-gui > /dev/null || fail "the app has ended: $(tail -3 /tmp/app.log)"
    ok "app with ${3:-wayland}: $(boardsim sessions | head -n 2 | tr '\n' ' ')" ;;
usb)
    boardsim stop > /dev/null 2>&1 || true
    [ -e /etc/udev/rules.d/70-boardsim.rules ] || lsmod | grep -q vhci || echo "        vhci-hcd is not loaded yet"
    load "$2"
    boardsim usb connect > /tmp/usb 2>&1 || fail "usb connect: $(tail -3 /tmp/usb)"
    port=$(ports)
    [ -n "$port" ] || fail "no serial port: $(cat /tmp/usb)"
    # a program of the person at the screen, not of an administrator
    within timeout 12 picocom -q -b 115200 -x 8000 -t "$(printf 'help\r')" "$port" > /tmp/terminal 2>&1 < /dev/null || true
    tr -d '\r' < /tmp/terminal | grep -q "$3" || fail "picocom at $port does not show $3: $(tail -3 /tmp/terminal)"
    ok "usb: $port, $(ls -l "$port" | cut -c 1-11), $(getfacl -cp "$port" 2> /dev/null | grep "user:$(id -un)" || echo "no entry for $(id -un)"); picocom shows $3"
    boardsim usb disconnect > /dev/null
    sleep 1
    ! [ -e "$port" ] || fail "$port is still there"
    boardsim stop > /dev/null; ok "usb: unplugged, the port is gone" ;;
setup | unset)
    [ "$1" = unset ] || boardsim --json setup usb > /tmp/setup.json
    python3 -c 'import json, sys
told = json.load(open("/tmp/setup.json"))
print("\n".join([step["command"] for step in told["steps"]] if sys.argv[1] == "setup" else told["undo"]))' "$1" > /tmp/setup.sh
    sh -e /tmp/setup.sh || fail "$(cat /tmp/setup.sh)"
    boardsim --json setup usb | grep -q "\"ready\": $([ "$1" = setup ] && echo true || echo false)" || fail "$(boardsim setup usb | head -3)"
    ok "$1: $(grep -c sudo /tmp/setup.sh) commands of an administrator" ;;
byitself)
    # it runs in the background; whoever starts a terminal finds a port
    load "$2"
    within_ten_seconds '[ -n "$(ports)" ]' || fail "no serial port: $(boardsim usb)"
    port=$(ports)
    within timeout 12 picocom -q -b 115200 -x 6000 -t "$(printf 'help\r')" "$port" < /dev/null 2>&1 | grep -q "$3" || fail "picocom at $port does not show $3"
    ok "by itself: $port, picocom shows $3"
    # exec takes the devices for its program and gives them back
    boardsim exec -- sh -c 'sleep 1' > /tmp/exec 2>&1 || fail "exec: $(cat /tmp/exec)"
    within_ten_seconds '[ -n "$(ports)" ]' || fail "after exec the port did not come back"
    # without asking: what is taken out stays out
    boardsim usb disconnect > /dev/null
    within_ten_seconds '[ -z "$(ports)" ]' || fail "disconnect did nothing"
    boardsim reset > /dev/null; sleep 2
    [ -z "$(ports)" ] || fail "it came back by itself"
    boardsim usb connect > /dev/null; [ -n "$(ports)" ] || fail "usb connect"
    # a board that dies leaves nothing behind
    pkill -9 -f 'boardsim serve'
    within_ten_seconds '[ -z "$(ports)" ]' || fail "the port of a dead board is still there"
    within_ten_seconds '! systemd-inhibit --list --no-legend | grep -q boardsim' || fail "a dead board still has a word about sleep"
    ok "by itself: exec, disconnect and the death of a board"
    boardsim config simulation.usb false > /dev/null
    load "$2"; sleep 3
    [ -z "$(ports)" ] || fail "the setting does not count"
    boardsim stop > /dev/null; boardsim config simulation.usb --reset > /dev/null
    disks=$(ls /sys/block)
    load "$4"; sleep 4
    [ "$(ls /sys/block)" = "$disks" ] || fail "a disk came by itself"
    boardsim usb | grep "is a disk" || fail "nothing is said about the disk: $(boardsim usb)"
    boardsim usb connect > /dev/null
    within_ten_seconds '[ "$(ls /sys/block)" != "$disks" ]' || fail "the disk does not come: $(boardsim usb)"
    boardsim stop > /dev/null
    ok "by itself: not when it is switched off, and a disk only when somebody asks" ;;
acts)
    inputs() { ls -d /dev/input/event* /sys/class/hidraw/* 2> /dev/null; }
    there=$(inputs) disks=$(ls /sys/block)
    load "$2"
    boardsim program U1 "$3" > /dev/null
    within_ten_seconds 'boardsim usb | grep -q "is a keyboard"' || fail "nothing is said about the keyboard: $(boardsim usb)"
    boardsim state | grep "is a keyboard" || fail "state says nothing"
    sleep 3
    [ "$(inputs)" = "$there" ] || fail "a keyboard came by itself: $(inputs)"
    boardsim usb connect > /dev/null
    within_ten_seconds '[ "$(inputs)" != "$there" ]' || fail "the keyboard does not come: $(boardsim usb)"
    boardsim stop > /dev/null
    within_ten_seconds '[ "$(inputs)" = "$there" ]' || fail "the keyboard stays"
    ok "a keyboard comes only when somebody asks"
    load "$4"
    boardsim program U1 "$5" --into U3 > /dev/null
    within_ten_seconds '[ -n "$(ports)" ]' || fail "MicroPython has no port: $(boardsim usb)"
    port=$(ports)
    within sh -c "stty -F $port raw -echo; sleep 1; printf 'import machine; machine.bootloader()\\r' > $port"
    within_ten_seconds '[ -z "$(ports)" ]' || fail "it did not leave"
    within_ten_seconds 'boardsim usb | grep -q "is a disk"' || fail "nothing is said about the disk: $(boardsim usb)"
    sleep 4
    [ "$(ls /sys/block)" = "$disks" ] || fail "it came back as a disk by itself"
    boardsim usb connect > /dev/null
    within_ten_seconds '[ "$(ls /sys/block)" != "$disks" ]' || fail "the disk does not come: $(boardsim usb)"
    boardsim stop > /dev/null
    ok "a serial port that comes back as a disk goes out again and waits" ;;
asleep)
    load "$2"
    boardsim usb connect > /tmp/usb 2>&1 || fail "$(tail -3 /tmp/usb)"
    ls /dev/ttyACM* /dev/ttyUSB* > /tmp/ports 2> /dev/null || [ -s /tmp/ports ] || fail "no serial port"
    # in a moment: some systems stop everything of a person before they sleep, this script and its connection too
    sudo systemd-run --quiet --on-active=1 systemctl suspend
    ok "goes to sleep with $(cat /tmp/ports) plugged in" ;;
awake)
    sudo journalctl -b --no-pager | grep -q 'PM: suspend exit' || fail "it has not slept"
    for _ in $(seq 40); do [ ! -e "$(cat /tmp/ports)" ] || break; sleep 0.25; done
    [ -e "$(cat /tmp/ports)" ] || fail "the board has not come back: $(boardsim usb)"
    boardsim stop > /dev/null
    ok "awake, and $(cat /tmp/ports) is there again" ;;
upgrade)
    boardsim --json parts new U3 "$3" --model Resistor > /tmp/new || fail "parts new: $(cat /tmp/new)"
    boardsim config appearance.theme dark > /dev/null 2>&1 || true
    # a board that uses the part of his own, with places filled in as somebody would to try it
    sed -i 's/^"1" = "?"/"1" = "1"/; s/^"4" = "?"/"4" = "2"/; /^"[56]" = "?"/d; s|^url = "?"|url = "https://example.com/own.pdf"|; s/"?"/"own"/
        s/^model = .*/&\nparams = { ohms = 10000.0 }/' ~/.config/boardsim/library/xy1234/part.toml
    own() { boardsim load "$1" ${2:+--project "$2"} > /tmp/load 2>&1 || fail "load $1: $(tail -3 /tmp/load)"; boardsim part U3 | grep -q "^model *Resistor" || fail "$1 does not have his part: $(boardsim part U3)"; boardsim stop > /dev/null; }
    own "$3" ~/boards/own
    sums() { find ~/boards/kept ~/.config/boardsim -type f -exec sha256sum {} + | sort -k 2; }
    sums > /tmp/sums; old=$(sha256sum < "$(command -v boardsim)")
    sh "$0" install "$2"
    sums | diff /tmp/sums - || fail "files of the user have changed"
    [ "$(sha256sum < "$(command -v boardsim)")" != "$old" ] || fail "it is still the old program"
    boardsim parts show xy1234 2>&1 | grep -q xy1234 || fail "the part of his own is gone"
    boardsim load kept > /tmp/load 2>&1 || fail "the project does not open: $(tail -3 /tmp/load)"
    ask
    boardsim serial read --until "$4" --seconds 8 | grep -q "$4" || fail "the port does not say $4"
    boardsim stop > /dev/null
    # what the older version left in his library is taken along by the project, which is complete without that library from then on
    own own
    [ -f ~/boards/own/library/xy1234/part.toml ] || fail "his part is not in the folder of the project: $(ls ~/boards/own ~/boards/own/library)"
    mv ~/.config/boardsim/library ~/boards/away; own own; mv ~/boards/away ~/.config/boardsim/library
    ok "upgrade: $(wc -l < /tmp/sums) files of the user as before, the project runs, a part of his own is in the folder of its project" ;;
remove)
    pkill -x boardsim-gui || true
    boardsim stop > /dev/null 2>&1 || true
    # the folders that everybody expects, and not those that tests get (crates/host/src/own.rs)
    for folder in .config .cache .local/state; do [ -n "$(ls -A ~/$folder/boardsim)" ] || fail "nothing is kept in ~/$folder/boardsim"; done
    ! ls -d /tmp/boardsim-test-* > /dev/null 2>&1 || fail "it uses folders for tests"
    ok "keeps $(cd && du -sh .config/boardsim .cache/boardsim .local/state/boardsim | tr '\n\t' ', ')"
    case $2 in
    *.deb) sudo apt-get -qy purge boardsim > /tmp/remove.log 2>&1 && sudo apt-get -qy autoremove --purge >> /tmp/remove.log 2>&1 || { tail -5 /tmp/remove.log; fail "apt"; } ;;
    *) ~/.local/lib/boardsim/install.sh --uninstall ;;
    esac
    hash -r
    ! command -v boardsim || fail "boardsim is still there"
    ok "removed" ;;
after) files > /tmp/after; echo "left:"; comm -13 /tmp/before /tmp/after > /tmp/left; grep boardsim /tmp/left || true; echo "and $(grep -vc boardsim /tmp/left) others: $(grep -v boardsim /tmp/left | head -n 5 | tr '\n' ' ')"; echo "gone:"; comm -23 /tmp/before /tmp/after | head; ok "compared" ;;
*) sed -n 's/^# //p' "$0"; exit 2 ;;
esac
