#!/bin/sh
# Installs boardsim for one person, without root, or takes it away again.
#
# usage: ./install.sh [--prefix FOLDER]          into ~/.local if no folder is given
#        ./install.sh --uninstall [--prefix FOLDER]
set -eu
say() { printf '%s\n' "$*"; }
usage() { sed -n '4,5s/^# //p' "$0"; }

prefix=${HOME:?} && prefix=$prefix/.local
undo=''
while [ $# -gt 0 ]; do
    case $1 in
        --prefix) prefix=${2:?--prefix needs a folder}; shift ;;
        --uninstall) undo=yes ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done
case $prefix in /*) ;; *) prefix=$PWD/$prefix ;; esac
here=$(cd "$(dirname "$0")" && pwd -P)
programs="boardsim boardsim-gui"
home=$prefix/lib/boardsim

# menus and file types are looked up in lists that these programs make
refresh() {
    for step in "update-desktop-database -q $1/applications" "update-mime-database $1/mime"; do
        # shellcheck disable=SC2086
        ! command -v "${step%% *}" > /dev/null || [ ! -d "${step##* }" ] || $step > /dev/null 2>&1 || true
    done
    [ ! -d "$1/icons/hicolor" ] || touch "$1/icons/hicolor" # so that the icons are read again
}

if [ -n "$undo" ]; then
    [ -d "$home" ] || { say "boardsim is not in $prefix"; exit 1; }
    # the list was made when it was installed
    while IFS= read -r file; do rm -f -- "$prefix/$file"; done < "$home/installed"
    # folders that are empty now, the deepest first; those that others use stay
    sed 's:/[^/]*$::' "$home/installed" | sort -ru > "${TMPDIR:-/tmp}/boardsim-folders.$$"
    rm -rf -- "${home:?}"
    share=$prefix/share
    refresh "$share"
    # what refresh has made for nobody else
    if [ -d "$share/mime/packages" ] && [ -z "$(ls -A "$share/mime/packages")" ]; then
        (cd "$share/mime" && rm -f aliases generic-icons globs globs2 icons magic mime.cache subclasses treemagic types version XMLnamespaces \
            application/x-boardsim-project.xml application/x-kicad-project.xml
            rmdir application 2> /dev/null || true)
    fi
    [ "$(ls -A "$share/applications" 2> /dev/null)" != mimeinfo.cache ] || rm -f -- "$share/applications/mimeinfo.cache"
    while IFS= read -r folder; do
        while [ "$folder" != . ] && rmdir -- "$prefix/$folder" 2> /dev/null; do folder=$(dirname "$folder"); done
    done < "${TMPDIR:-/tmp}/boardsim-folders.$$"
    rm -f -- "${TMPDIR:-/tmp}/boardsim-folders.$$"
    rmdir -- "$prefix/lib" 2> /dev/null || true
    rm -rf -- "${XDG_CACHE_HOME:-$HOME/.cache}/boardsim" "${XDG_STATE_HOME:-$HOME/.local/state}/boardsim"
    say "boardsim is gone. Your projects are where you put them."
    settings=${XDG_CONFIG_HOME:-$HOME/.config}/boardsim
    [ ! -d "$settings" ] || say "Your settings and parts of your own are still in $settings: delete that folder if you do not want them."
    for file in /etc/udev/rules.d/70-boardsim.rules /etc/modules-load.d/boardsim.conf; do
        [ ! -e "$file" ] || say "An administrator has made $file for boardsim: \"sudo rm $file\" removes it."
    done
    exit 0
fi

[ -x "$here/lib/boardsim/boardsim" ] || { say "$here is not the unpacked archive of boardsim" >&2; exit 1; }
say "Installs $("$here/lib/boardsim/boardsim" --version) into $prefix:"
say "  lib/boardsim               the programs and the library of parts, $(du -sh "$here/lib/boardsim" | cut -f 1)"
say "  bin/boardsim, boardsim-gui links to the programs"
say "  share/                     menu entry, icons, file types, completions, manual page, licences"
mkdir -p "$prefix/lib" "$prefix/bin"
# the new one is complete before the old one goes
rm -rf -- "${home:?}.new" "${home:?}.old"
cp -Rp "$here/lib/boardsim" "$home.new"
cp "$here/install.sh" "$home.new/"
(cd "$here" && find share -type f) > "$home.new/installed"
for program in $programs; do say "bin/$program" >> "$home.new/installed"; done
# files that an older version had and this one does not
if [ -f "$home/installed" ]; then
    grep -vxFf "$home.new/installed" "$home/installed" | while IFS= read -r file; do rm -f -- "$prefix/$file"; done
fi
[ ! -d "$home" ] || mv "$home" "$home.old"
mv "$home.new" "$home"
rm -rf -- "${home:?}.old"
(cd "$here" && find share -type d) | while IFS= read -r folder; do mkdir -p "$prefix/$folder"; done
(cd "$here" && find share -type f) | while IFS= read -r file; do cp -f "$here/$file" "$prefix/$file"; done
for program in $programs; do ln -sf "../lib/boardsim/$program" "$prefix/bin/$program"; done
# a desktop does not always look for programs in ~/.local/bin
sed -i "s|^Exec=boardsim-gui|Exec=\"$prefix/bin/boardsim-gui\"|" \
    "$prefix/share/applications/boardsim.desktop" "$prefix/share/applications/run-in-boardsim.desktop"
refresh "$prefix/share"

# the app looks for these when it starts; every desktop has them, a very small system may not
known=$(PATH=$PATH:/sbin:/usr/sbin ldconfig -p 2> /dev/null || true)
missing=''
for library in libEGL.so.1 libxkbcommon.so.0 libwayland-client.so.0 libwayland-egl.so.1 libX11.so.6 libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 \
    libxkbcommon-x11.so.0; do
    case $known in '' | *"$library "*) ;; *) missing="$missing $library" ;; esac
done
if [ -n "$missing" ]; then
    say "This system does not have some libraries that the app may need (those with an X in their name for X11):$missing"
    if command -v dnf > /dev/null || command -v zypper > /dev/null; then
        say "Its package manager finds them by these names:$(for library in $missing; do printf " '%s()(64bit)'" "$library"; done)"
    elif command -v pacman > /dev/null; then
        say "They are in the packages libglvnd, libxkbcommon, libxkbcommon-x11, wayland, libx11, libxcursor and libxi."
    fi
fi
say "Done. \"boardsim\" opens the app; it is in the menu too."
case :$PATH: in
    *:"$prefix/bin":*) ;;
    *) say "$prefix/bin is not in your PATH yet: log in again, or add it in the settings of your shell." ;;
esac
say "To remove it: $home/install.sh --uninstall$([ "$prefix" = "$HOME/.local" ] || say " --prefix $prefix")"
say
say "Optional: other programs see a simulated board as a real USB device after an administrator has allowed it once."
say "\"boardsim setup usb\" prints the commands for that and what they do."
