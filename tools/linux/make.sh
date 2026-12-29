#!/bin/sh
# The part of tools/release.sh that runs in the closed-off system: sources in the present folder, results in /build/out.
# usage: make.sh PROFILE VERSION [--offline]
set -eu
profile=$1 version=$2 linux=tools/linux
[ -z "${3:-}" ] || cargo metadata --format-version 1 --offline > /dev/null # another version: the lock file has it too
day=$(date -d "@$SOURCE_DATE_EPOCH" +%F)

tree=/build/tree # as below /usr or ~/.local
mkdir -p "$tree/lib"
CARGO_TARGET_DIR=$MINTSY_CACHE tools/package.sh "$tree/lib/mintsy" "$profile"
programs=$tree/lib/mintsy

# examples are to be read; the program of a board is none of this computer
find "$programs/examples" -type f ! -name '*.sh' -exec chmod a-x {} +

share=$tree/share
put() { # MODE FILE PLACE
    mkdir -p "$(dirname "$share/$3")"
    install -m "$1" "$2" "$share/$3"
}
for entry in mintsy run-in-mintsy; do put 644 $linux/$entry.desktop applications/$entry.desktop; done
put 644 $linux/mintsy.xml mime/packages/mintsy.xml
for icon in "$linux"/icons/*.png; do
    size=$(basename "$icon" .png)
    put 644 "$icon" "icons/hicolor/${size}x$size/apps/mintsy.png"
done
put 644 $linux/mintsy.svg icons/hicolor/scalable/apps/mintsy.svg
sed "s/@VERSION@/$version/; s/@DATE@/$day/" $linux/app.darsh.mintsy.metainfo.xml > /tmp/metainfo
put 644 /tmp/metainfo metainfo/app.darsh.mintsy.metainfo.xml
"$programs/mintsy" man > /tmp/mintsy.1
gzip -9n /tmp/mintsy.1
put 644 /tmp/mintsy.1.gz man/man1/mintsy.1.gz
ln -s mintsy.1.gz "$share/man/man1/mintsy-gui.1.gz"
for place in bash:bash-completion/completions/mintsy zsh:zsh/site-functions/_mintsy fish:fish/vendor_completions.d/mintsy.fish; do
    "$programs/mintsy" completions "${place%%:*}" > /tmp/completions
    put 644 /tmp/completions "${place#*:}"
done
sh tools/licences.sh > /tmp/licences
gzip -9n /tmp/licences
put 644 /tmp/licences.gz doc/mintsy/licences.gz
put 644 $linux/copyright doc/mintsy/copyright
gzip -9nc $linux/changelog > /tmp/changelog.gz
put 644 /tmp/changelog.gz doc/mintsy/changelog.gz

settle() { # rights and times that do not depend on this run
    chmod -R u=rwX,go=rX "$1"
    find "$1" -newermt "@$SOURCE_DATE_EPOCH" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
}

name=mintsy-$version-linux-x86_64
mkdir "/build/$name"
cp -a "$tree/lib" "$tree/share" "$linux/install.sh" "/build/$name/"
# there it is a file for whoever reads the folder; `man` is asked for by few without a menu for it
rm "/build/$name/share/man/man1/mintsy-gui.1.gz"
settle "/build/$name"
tar cf - -C /build --sort=name --owner=0 --group=0 --numeric-owner "$name" | xz -9e -T1 > "/build/out/$name.tar.xz"

deb=/build/deb
mkdir -p "$deb/DEBIAN" "$deb/usr/bin"
cp -a "$tree/lib" "$tree/share" "$deb/usr/"
mkdir -p "$deb/usr/share/zsh/vendor-completions" "$deb/usr/share/lintian/overrides" "$deb/usr/lib/udev/rules.d" "$deb/usr/share/polkit-1/actions"
mv "$deb/usr/share/zsh/site-functions/_mintsy" "$deb/usr/share/zsh/vendor-completions/"
rmdir "$deb/usr/share/zsh/site-functions"
for program in mintsy mintsy-gui; do ln -s "../lib/mintsy/$program" "$deb/usr/bin/$program"; done
ln -s ../../../lib/mintsy/examples "$deb/usr/share/doc/mintsy/examples"
install -m 755 $linux/plug-in "$deb/usr/lib/mintsy/plug-in"
install -m 644 $linux/apparmor "$deb/usr/lib/mintsy/apparmor"
for step in postinst prerm; do install -m 755 $linux/$step "$deb/DEBIAN/$step"; done
install -m 644 $linux/70-mintsy.rules "$deb/usr/lib/udev/rules.d/"
install -m 644 $linux/app.darsh.mintsy.policy "$deb/usr/share/polkit-1/actions/"
install -m 644 $linux/lintian-overrides "$deb/usr/share/lintian/overrides/mintsy"
size=$(find "$deb/usr" -type f -printf '%s\n' | awk '{ kb += int(($1 + 1023) / 1024) } END { print kb }')
sed "s/@VERSION@/$version/; s/@SIZE@/$size/" $linux/control > "$deb/DEBIAN/control"
(cd "$deb" && find usr -type f -printf '%P\n' | sort | sed 's:^:usr/:' | xargs -d '\n' md5sum) > "$deb/DEBIAN/md5sums"
settle "$deb"
dpkg-deb --root-owner-group -Zxz -z9 --build "$deb" "/build/out/mintsy_${version}_amd64.deb" > /dev/null

echo "asks for glibc $(objdump -T "$programs/mintsy" "$programs/mintsy-gui" "$programs"/library/.built/*/*.so | grep -o 'GLIBC_[0-9.]*' | sort -Vu | tail -n 1 | cut -d _ -f 2) or newer"
du -sh "$programs"/mintsy* "$programs/library/.built" "$programs/library" "$programs/crates" "$share" "$deb"
