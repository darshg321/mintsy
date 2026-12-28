#!/bin/sh
# The part of tools/release.sh that runs in the closed-off system: sources in the present folder, results in /build/out.
# usage: make.sh PROFILE VERSION [--offline]
set -eu
profile=$1 version=$2 linux=tools/linux
[ -z "${3:-}" ] || cargo metadata --format-version 1 --offline > /dev/null # another version: the lock file has it too
day=$(date -d "@$SOURCE_DATE_EPOCH" +%F)

tree=/build/tree # as below /usr or ~/.local
mkdir -p "$tree/lib"
CARGO_TARGET_DIR=$BOARDSIM_CACHE tools/package.sh "$tree/lib/boardsim" "$profile"
programs=$tree/lib/boardsim

# examples are to be read; the program of a board is none of this computer
find "$programs/examples" -type f ! -name '*.sh' -exec chmod a-x {} +

share=$tree/share
put() { # MODE FILE PLACE
    mkdir -p "$(dirname "$share/$3")"
    install -m "$1" "$2" "$share/$3"
}
for entry in boardsim run-in-boardsim; do put 644 $linux/$entry.desktop applications/$entry.desktop; done
put 644 $linux/boardsim.xml mime/packages/boardsim.xml
for icon in "$linux"/icons/*.png; do
    size=$(basename "$icon" .png)
    put 644 "$icon" "icons/hicolor/${size}x$size/apps/boardsim.png"
done
put 644 $linux/boardsim.svg icons/hicolor/scalable/apps/boardsim.svg
sed "s/@VERSION@/$version/; s/@DATE@/$day/" $linux/app.darsh.boardsim.metainfo.xml > /tmp/metainfo
put 644 /tmp/metainfo metainfo/app.darsh.boardsim.metainfo.xml
"$programs/boardsim" man > /tmp/boardsim.1
gzip -9n /tmp/boardsim.1
put 644 /tmp/boardsim.1.gz man/man1/boardsim.1.gz
ln -s boardsim.1.gz "$share/man/man1/boardsim-gui.1.gz"
for place in bash:bash-completion/completions/boardsim zsh:zsh/site-functions/_boardsim fish:fish/vendor_completions.d/boardsim.fish; do
    "$programs/boardsim" completions "${place%%:*}" > /tmp/completions
    put 644 /tmp/completions "${place#*:}"
done
sh tools/licences.sh > /tmp/licences
gzip -9n /tmp/licences
put 644 /tmp/licences.gz doc/boardsim/licences.gz
put 644 $linux/copyright doc/boardsim/copyright
gzip -9nc $linux/changelog > /tmp/changelog.gz
put 644 /tmp/changelog.gz doc/boardsim/changelog.gz

settle() { # rights and times that do not depend on this run
    chmod -R u=rwX,go=rX "$1"
    find "$1" -newermt "@$SOURCE_DATE_EPOCH" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
}

name=boardsim-$version-linux-x86_64
mkdir "/build/$name"
cp -a "$tree/lib" "$tree/share" "$linux/install.sh" "/build/$name/"
# there it is a file for whoever reads the folder; `man` is asked for by few without a menu for it
rm "/build/$name/share/man/man1/boardsim-gui.1.gz"
settle "/build/$name"
tar cf - -C /build --sort=name --owner=0 --group=0 --numeric-owner "$name" | xz -9e -T1 > "/build/out/$name.tar.xz"

deb=/build/deb
mkdir -p "$deb/DEBIAN" "$deb/usr/bin"
cp -a "$tree/lib" "$tree/share" "$deb/usr/"
mkdir -p "$deb/usr/share/zsh/vendor-completions" "$deb/usr/share/lintian/overrides" "$deb/usr/lib/udev/rules.d" "$deb/usr/share/polkit-1/actions"
mv "$deb/usr/share/zsh/site-functions/_boardsim" "$deb/usr/share/zsh/vendor-completions/"
rmdir "$deb/usr/share/zsh/site-functions"
for program in boardsim boardsim-gui; do ln -s "../lib/boardsim/$program" "$deb/usr/bin/$program"; done
ln -s ../../../lib/boardsim/examples "$deb/usr/share/doc/boardsim/examples"
install -m 755 $linux/plug-in "$deb/usr/lib/boardsim/plug-in"
install -m 644 $linux/apparmor "$deb/usr/lib/boardsim/apparmor"
for step in postinst prerm; do install -m 755 $linux/$step "$deb/DEBIAN/$step"; done
install -m 644 $linux/70-boardsim.rules "$deb/usr/lib/udev/rules.d/"
install -m 644 $linux/app.darsh.boardsim.policy "$deb/usr/share/polkit-1/actions/"
install -m 644 $linux/lintian-overrides "$deb/usr/share/lintian/overrides/boardsim"
size=$(find "$deb/usr" -type f -printf '%s\n' | awk '{ kb += int(($1 + 1023) / 1024) } END { print kb }')
sed "s/@VERSION@/$version/; s/@SIZE@/$size/" $linux/control > "$deb/DEBIAN/control"
(cd "$deb" && find usr -type f -printf '%P\n' | sort | sed 's:^:usr/:' | xargs -d '\n' md5sum) > "$deb/DEBIAN/md5sums"
settle "$deb"
dpkg-deb --root-owner-group -Zxz -z9 --build "$deb" "/build/out/boardsim_${version}_amd64.deb" > /dev/null

echo "asks for glibc $(objdump -T "$programs/boardsim" "$programs/boardsim-gui" "$programs"/library/.built/*/*.so | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1 | cut -d _ -f 2) or newer"
du -sh "$programs"/boardsim* "$programs/library/.built" "$programs/library" "$programs/crates" "$share" "$deb"
