#!/bin/sh
# Makes what people download, for x86_64, in a closed-off system without network (tools/build-root.sh):
#
#   boardsim_VERSION_amd64.deb                Ubuntu, Pop!_OS, Mint, Debian
#   boardsim-VERSION-linux-x86_64.tar.xz      every other distribution, with an install.sh that needs no root
#   SHA256SUMS
#
# usage: tools/release.sh FOLDER [COMMIT] [--profile PROFILE] [--version VERSION]
#   COMMIT is what has been committed last, if none is given. The version stands in Cargo.toml; another one is only for tests of
#   upgrades. The same commit gives the same files, if the programs of the
#   examples are the same: those that a compiler makes are not in git (boards/*/build).
set -eu
out='' commit=HEAD profile=release version=''
while [ $# -gt 0 ]; do
    case $1 in
        --profile) profile=$2; shift ;;
        --version) version=$2; shift ;;
        -*) sed -n 's/^# usage: /usage: /p' "$0" >&2; exit 2 ;;
        *) if [ -z "$out" ]; then out=$1; else commit=$1; fi ;;
    esac
    shift
done
[ -n "$out" ] || { sed -n 's/^# usage: /usage: /p' "$0" >&2; exit 2; }
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
cd "$(dirname "$0")/.."
root=$(tools/build-root.sh)
rust=$(rustc --print sysroot)
cargo fetch --locked --target x86_64-unknown-linux-gnu --quiet
crates=$(cd "${CARGO_HOME:-$HOME/.cargo}/registry" && pwd -P)
# compiled crates of others are kept from one release to the next, ours are always compiled
cache=$(cd "$root/.." && pwd -P)/target
mkdir -p "$cache"
work=$(mktemp -d "$root/../release-XXXXXX")
trap 'rm -rf "${work:?}"' EXIT
mkdir "$work/boardsim" "$work/out"
# with the time of now, or cargo would take an older commit for what it has compiled already
git archive "$commit" | tar xmf - -C "$work/boardsim"
# Programs of the boards that are not in git, as their board.toml names them. tools/package.sh says so if an example has none.
[ -f boards/demo/build/demo.elf ] || sh boards/demo/firmware/build.sh || true
for board in boards/*/; do
    [ -f "$work/boardsim/$board/board.toml" ] || continue
    sed -n 's/^file = "\(build\/.*\)"$/\1/p' "$board/board.toml" | while read -r program; do
        [ ! -f "$board/$program" ] || { mkdir -p "$(dirname "$work/boardsim/$board/$program")" && cp "$board/$program" "$work/boardsim/$board/$program"; }
    done
done
[ -z "$version" ] || sed -i "/^\[workspace.package\]/,/^$/s/^version = .*/version = \"$version\"/" "$work/boardsim/Cargo.toml"
[ -z "$version" ] || version_changed=--offline
version=$(sed -n '/^\[workspace.package\]/,/^$/s/^version = "\(.*\)"/\1/p' "$work/boardsim/Cargo.toml")
moment=$(git log -1 --format=%ct "$commit")

# The folders have the same names in there on every computer. Cargo wants to write beside its crates, but not to them.
nice -n 15 bwrap --ro-bind "$root" / --proc /proc --dev /dev --tmpfs /tmp --unshare-all --uid 0 --gid 0 --die-with-parent \
    --tmpfs /build --bind "$work/boardsim" /build/boardsim --bind "$cache" /build/cache --bind "$work/out" /build/out \
    --ro-bind "$rust" /build/rust --dir /build/cargo --ro-bind "$crates" /build/cargo/registry \
    --clearenv --setenv PATH /build/rust/bin:/usr/bin:/bin:/usr/sbin:/sbin --setenv HOME /build --setenv CARGO_HOME /build/cargo \
    --setenv CARGO_NET_OFFLINE true --setenv CARGO_BUILD_JOBS "${CARGO_BUILD_JOBS:-3}" --setenv LC_ALL C.UTF-8 --setenv TZ UTC \
    --setenv SOURCE_DATE_EPOCH "$moment" --setenv BOARDSIM_CACHE /build/cache \
    --chdir /build/boardsim sh -eu tools/linux/make.sh "$profile" "$version" ${version_changed:-}
mv "$work"/out/* "$out/"
cd "$out"
sha256sum "boardsim_${version}_amd64.deb" "boardsim-$version-linux-x86_64.tar.xz" | tee SHA256SUMS
ls -l "boardsim_${version}_amd64.deb" "boardsim-$version-linux-x86_64.tar.xz" | awk '{ printf "%6.1f MB  %s\n", $5 / 1e6, $9 }'
