title: USB and other programs
about: How flashing tools, serial terminals and any other program on the computer find a simulated board as a USB device, or see it in a closed-off run.
---
A board with a USB socket can be plugged into the computer that simulates it. Linux then finds a USB device, loads the driver that it would load for the real one, and every program can use it.

## Plug it in

```
boardsim usb connect
```

The device is in `lsusb`, its serial port in `/dev`. `boardsim usb disconnect` pulls the plug, and so does closing the board.

This uses a part of Linux called `vhci-hcd`, a virtual USB port. The `.deb` sets it up. With the archive an administrator allows it once:

```
boardsim setup usb
```

prints the commands and what they do. It does not run them.

While a board is connected, the computer does not go to sleep, because the USB port would not survive it.

## Or only for one program

```
boardsim exec -- iceprog my-design.bin
```

The program sees the board and none of your real devices. This needs no setup, and no program can touch your real hardware by mistake.

```
boardsim exec my-board -- ./test.py
```

switches a board on just for this one program and off afterwards. That is how a test on a build server looks.

## What works

The device is made by the board and its firmware, or by the USB chip on it, down to the descriptors. So the tools of the makers work: flashers, serial terminals, configurators in a browser. If a tool does not work, the reason may be the firmware, as on a real board. The findings are the place to look first.
