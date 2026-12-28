title: USB and other programs
about: How flashing tools, serial terminals and any other program on the computer find a simulated board as a USB device, or see it in a closed-off run.
---
While a board runs, every program on the computer finds its USB devices as if the real board was plugged in. Linux loads the driver that it would load for the real one, and gives the device its usual name in `/dev`.

## Who may do it

This uses a part of Linux called `vhci-hcd`, a virtual USB port. With the `.deb` it works for whoever sits at the computer. For the archive, and over ssh, an administrator allows it once:

```
boardsim setup usb
```

prints the commands and what they do. It does not run them.

## In and out

The boards plug themselves in. `boardsim usb disconnect` takes one out, `boardsim usb connect` puts it back, and `boardsim config simulation.usb false` ends all of it. Closing the board pulls the plug as well.

Keyboards, mice, disks and network adapters would do something by themselves as soon as they are there. A board that is one of these waits for `usb connect`.

When the computer goes to sleep the devices leave, as if somebody pulled the cable. They come back when it wakes, and a program that had the port open has to open it again.

## Or only for one program

```
boardsim exec -- iceprog my-design.bin
```

The program sees the board and none of your real devices. This needs no setup, and no program can touch your real hardware by mistake. One exception: installed from the archive, `exec` does not work on a stock Ubuntu 24.04, because AppArmor forbids it there. With the `.deb` it does.

```
boardsim exec my-board -- ./test.py
```

switches a board on just for this one program and off afterwards. That is how a test on a build server looks.

## What works

The device is made by the board and its firmware, or by the USB chip on it, down to the descriptors. So the tools of the makers work: flashers, serial terminals, configurators in a browser. If a tool does not work, the reason may be the firmware, as on a real board. The findings are the place to look first.
