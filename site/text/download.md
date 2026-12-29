<!-- Text of the download page. @...@ is filled in from tools/release.sh: SHA256SUMS and the sizes it prints. -->

# Download

Mintsy @VERSION@ for Linux, x86_64. @DATE@

**Pop!_OS, Ubuntu, Mint, Debian**
mintsy_@VERSION@_amd64.deb, @DEB_SIZE@
Double-click it, or `sudo apt install ./mintsy_@VERSION@_amd64.deb`.

**Every other distribution**
mintsy-@VERSION@-linux-x86_64.tar.xz, @TAR_SIZE@
Unpack it and run `./install.sh`. It needs no administrator and puts everything below `~/.local`.

[SHA256 sums]

## What you need

- A distribution from 2022 or later: Ubuntu 22.04, Debian 12, Fedora 36, or anything with glibc 2.35. Wayland or X11, OpenGL 3 or later.
- @DISK_SIZE@ of disk. No KiCad, no compiler, no network.
- A board: a project of KiCad 7 or later, and its firmware if it has any.

## What it puts on your computer

The app, the command `mintsy`, its library of parts with the models ready to run, a menu entry, and the file type of its
projects. Boards that you open get a folder that you choose. Your settings are in `~/.config/mintsy`.

With the .deb, a running board is there for every program of whoever sits at the computer: flashing tools and serial terminals find it like
a real one. Keyboards, mice, disks and network adapters wait until you plug them in yourself. The driver for that is part of Linux and is
loaded when it is first used. With the archive, an administrator allows it once; `mintsy setup usb` prints the commands.

It does not call home, look for updates, or need an account.

## Newer version, or no more of it

Install a new version over the old one. Projects, settings and parts of your own stay.

`sudo apt remove mintsy`, or `~/.local/lib/mintsy/install.sh --uninstall`. What remains is your own: the projects where you put them, and
`~/.config/mintsy`.

## Not yet

No Windows, no Mac, no ARM. The online version runs in a browser on any of them.
<!-- the last sentence only once the online version is there -->
