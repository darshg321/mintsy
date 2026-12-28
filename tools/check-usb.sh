#!/bin/bash
# Are the USB devices of a simulated board real for this computer? Run it after the commands of `boardsim setup usb`.
#
#   tools/check-usb.sh BOARD [BITSTREAM]
#
# BOARD is what `boardsim run` takes. With a BITSTREAM the FPGA programmers iceyprog.py and iceprog are tried as well.
# Nothing here needs root. Only the devices of the board are used: a real one that is plugged in is left alone, and so is
# another simulated one.
board=$1 bitstream=$2
[ -n "$board" ] || { sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2; }
boardsim=${BOARDSIM:-boardsim}
hub=/sys/devices/platform/vhci_hcd.0
python=${PYTHON:-$HOME/.local/share/icey/venv/bin/python}
[ -x "$python" ] || python=python3
log=$(mktemp)
passed=0 failed=0
result() { # what, exit code, and what it printed
  if [ "$2" = 0 ]; then echo "ok      $1"; passed=$((passed + 1)); else echo "FAILED  $1"; failed=$((failed + 1)); fi
  [ -z "$3" ] || printf '%s\n' "$3" | tail -n 6 | sed 's/^/          /'
}
skip() { echo "skipped $1"; }

# a real chip of the same kind would be mistaken for the simulated one by tools that look for the first they find
real_ftdi=0
for id in /sys/bus/usb/devices/*/idVendor; do
  case $(readlink -f "$id") in "$hub"/*) continue ;; esac
  [ "$(cat "$id" 2>/dev/null)" = 0403 ] && real_ftdi=1
done

[ -w "$hub/attach" ]; result "the virtual USB port can be used" $?
[ $failed = 0 ] || { "$boardsim" setup usb; exit 1; }

"$boardsim" run "$board" --temporary --name check-usb > "$log" 2>&1 &
simulation=$!
until "$boardsim" --on check-usb usb connect >> "$log" 2>&1; do kill -0 $simulation 2>/dev/null || break; sleep 0.5; done
trap 'kill $simulation 2>/dev/null; wait $simulation 2>/dev/null; rm -f "$log"' EXIT

# the files in /dev that lead to the board, as the simulation says
files() { "$boardsim" --on check-usb usb --json 2>/dev/null | grep -o '"/dev/[^"]*"' | tr -d '"' | sort -u; }
# until the kernel has found what there is: nothing new for two seconds, thirty at most
before='' quiet=0
for _ in $(seq 60); do
  now=$(files)
  if [ -n "$now" ] && [ "$now" = "$before" ]; then quiet=$((quiet + 1)); else quiet=0; fi
  before=$now
  [ $quiet -ge 4 ] && break
  kill -0 $simulation 2>/dev/null || break
  sleep 0.5
done
devices=$(for file in $(echo "$before" | grep /dev/bus/usb/); do
  bus=$(basename "$(dirname "$file")")
  for device in $(find "$hub"/usb*/ -mindepth 2 -name devnum -printf '%h\n'); do
    [ "$(cat "$device/busnum") $(cat "$device/devnum")" = "$((10#$bus)) $((10#${file##*/}))" ] && echo "$device"
  done
done)
[ -n "$devices" ]; result "the kernel finds a device" $? "$(cat "$log")"
for device in $devices; do
  id=$(cat "$device/idVendor"):$(cat "$device/idProduct")
  lsusb -d "$id" > /dev/null 2>&1; result "lsusb shows $id" $? "$(lsusb -d "$id" 2>&1)"
done

ports=$(echo "$before" | sed -n 's|^/dev/\(tty.*\)|\1|p')
[ -n "$ports" ]; result "there are serial ports" $? "$ports"
for port in $ports; do
  text=$(timeout 20 "$python" - "/dev/$port" 2>&1 << 'END'
import sys, serial
from serial.tools import list_ports
known = {p.device: p for p in list_ports.comports()}
port = serial.Serial(sys.argv[1], 115200, timeout=1)
port.dtr = port.rts = False
port.dtr = port.rts = True
print(known[sys.argv[1]].description, "CTS", port.cts, "DSR", port.dsr, "heard", port.read(200)[:60])
port.close()
END
  )
  result "pyserial opens /dev/$port" $? "$text"
done

esptool=${ESPTOOL:-$(command -v esptool || command -v esptool.py)}
for device in $devices; do
  [ "$(cat "$device/idVendor")" = 303a ] || continue
  port=$(find "$device"/ -name 'ttyACM*' -printf '%f\n' | head -n 1)
  if [ -n "$esptool" ] && [ -n "$port" ]; then
    text=$(timeout 120 "$esptool" --port "/dev/$port" flash-id 2>&1); result "esptool reads the flash of $port" $? "$text"
  else
    skip "esptool: not found (set ESPTOOL)"
  fi
done

if [ -n "$bitstream" ] && [ $real_ftdi = 1 ]; then
  skip "the FPGA programmers: a real FTDI chip is plugged in as well, and they would take the first one they find"
elif [ -n "$bitstream" ]; then
  tool=${ICEYPROG:-$HOME/coding/icey/firmware/tools/iceyprog.py}
  if [ -f "$tool" ]; then
    text=$(timeout 60 "$python" -B "$tool" id 2>&1); result "iceyprog.py id" $? "$text"
    text=$(timeout 120 "$python" -B "$tool" sram "$bitstream" 2>&1); result "iceyprog.py sram" $? "$text"
  fi
  if command -v iceprog > /dev/null; then
    text=$(timeout 60 iceprog -t 2>&1); result "iceprog finds the chip" $? "$text"
  fi
fi

kill $simulation; wait $simulation 2>/dev/null
for _ in $(seq 20); do
  left=$(for device in $devices; do [ -e "$device/idVendor" ] && echo "$device"; done)
  [ -z "$left" ] && break
  sleep 0.25
done
[ -z "$left" ]; result "the devices leave with the board" $? "$left"
echo "$passed passed, $failed failed"
[ $failed = 0 ]
