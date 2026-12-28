#!/bin/sh
# Makes the closed-off system in which releases are built: Ubuntu 22.04 with a linker, for its old glibc, so that the programs also
# start on systems of that age. Needs bwrap, curl and gpgv, no root and nothing of the kind installed here.
#
# usage: tools/build-root.sh          prints the folder of the system, after making it if it is not there
set -eu
# a state of the archive that does not change any more: the same packages today and next year
moment=20261215T000000Z
base=ubuntu-base-22.04.5-base-amd64.tar.gz
sum=242cd8898b33ea806ef5f13b1076ed7c76f9f989d18384452f7166692438ff1a # signed by Ubuntu, see SHA256SUMS.gpg beside it

store=$(cd "$(dirname "$0")/.." && mkdir -p .tools/linux && cd .tools/linux && pwd -P)
root=$store/jammy-$moment
[ ! -d "$root" ] || { echo "$root"; exit 0; }

mkdir -p "$store/dl"
[ -f "$store/dl/$base" ] || curl -fL# -o "$store/dl/$base" "https://cdimage.ubuntu.com/ubuntu-base/releases/22.04/release/$base" >&2
echo "$sum  $store/dl/$base" | sha256sum -c --quiet - >&2
making=$(mktemp -d "$store/making-XXXXXX")
trap 'chmod -R u+w "$making"; rm -rf "${making:?}"' EXIT
tar xzf "$store/dl/$base" -C "$making" --no-same-owner --exclude='./dev/*'

for part in jammy jammy-updates jammy-security; do
    echo "deb [check-valid-until=no] https://snapshot.ubuntu.com/ubuntu/$moment $part main universe"
done > "$making/etc/apt/sources.list"
# there is one user in there, who looks like root: nothing can belong to anybody else
echo 'APT::Sandbox::User "root"; APT::Install-Recommends "false"; Acquire::Retries "5"; Acquire::https::CaInfo "/root/certificates";' > "$making/etc/apt/apt.conf.d/99boardsim"
cat /etc/resolv.conf > "$making/etc/resolv.conf"
# the archive is signed; the certificates of this computer are only for the way there
cp /etc/ssl/certs/ca-certificates.crt "$making/root/certificates"
bwrap --bind "$making" / --proc /proc --dev /dev --tmpfs /tmp --unshare-all --share-net --uid 0 --gid 0 --clearenv \
    --setenv PATH /usr/sbin:/usr/bin:/sbin:/bin --setenv HOME /root --setenv DEBIAN_FRONTEND noninteractive \
    sh -ec 'apt-get -q update; apt-get -qy install gcc libc6-dev xz-utils; apt-get clean' >&2
mkdir "$making/build" # where tools/release.sh works
mv "$making" "$root"
trap - EXIT
echo "$root"
