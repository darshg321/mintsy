#!/bin/sh
# usage: images.sh FOLDER   fetches the disks of clean systems and checks them; called by vm.py
set -eu
cd "$1"
get() { # URL FILE
    [ -f "$2" ] || { curl -fL# --retry 5 -C - -o "$2.part" "$1" && mv "$2.part" "$2"; }
}
signed() { gpgv --keyring "$@" 2>&1 | grep -q 'Good signature' || { echo "a signature is not good: $*" >&2; exit 1; }; }

ubuntu=https://cloud-images.ubuntu.com/minimal/releases
for name in jammy:22.04 noble:24.04; do
    file=ubuntu-${name#*:}-minimal-cloudimg-amd64.img name=${name%:*}
    get $ubuntu/$name/release/SHA256SUMS $name.sums
    get $ubuntu/$name/release/SHA256SUMS.gpg $name.sums.gpg
    signed /usr/share/keyrings/ubuntu-cloudimage-keyring.gpg $name.sums.gpg $name.sums
    get $ubuntu/$name/release/$file $file
    grep "\*$file\$" $name.sums | sha256sum -c -
done
debian=https://cloud.debian.org/images/cloud/bookworm/latest
get $debian/SHA512SUMS debian.sums # Debian does not sign these: the sums come over https from Debian itself
get $debian/debian-12-genericcloud-amd64.qcow2 debian-12-genericcloud-amd64.qcow2
grep ' debian-12-genericcloud-amd64.qcow2$' debian.sums | sha512sum -c -
fedora=https://dl.fedoraproject.org/pub/fedora/linux/releases/45/Cloud/x86_64/images
get $fedora/Fedora-Cloud-45-1.4-x86_64-CHECKSUM fedora.sums
get https://fedoraproject.org/fedora.gpg fedora.gpg
signed ./fedora.gpg --output - fedora.sums
get $fedora/Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2 Fedora-Cloud-Base-Generic-45-1.4.x86_64.qcow2
sha256sum -c --ignore-missing fedora.sums 2> /dev/null
arch=https://geo.mirror.pkgbuild.com/images/latest
get $arch/Arch-Linux-x86_64-cloudimg.qcow2 Arch-Linux-x86_64-cloudimg.qcow2
get $arch/Arch-Linux-x86_64-cloudimg.qcow2.SHA256 arch.sums # over https, from the maker
sha256sum -c arch.sums
