#!/bin/sh
# Makes the type of the site: only the letters that it needs, as WOFF2. Run once; the results are kept in site/type.
# IBM Plex (OFL 1.1). Sans and Mono are those of the app; the serif of the headings is given as a folder with IBMPlexSerif-Regular.ttf
# and IBMPlexSerif-LightItalic.ttf (https://github.com/google/fonts/tree/main/ofl/ibmplexserif).
# Needs fonttools with brotli: python3 -m venv .tools/site && .tools/site/bin/pip install fonttools brotli
set -eu
serif=$(realpath "${1:?"which folder has IBMPlexSerif-Regular.ttf?"}")
cd "$(dirname "$0")/../.."
tools=${TOOLS:-.tools/site/bin}
letters="U+20-7E,U+A0-FF,U+3A9,U+3BC,U+2013,U+2014,U+2018,U+2019,U+201C,U+201D,U+2022,U+2026,U+2126,U+2190-2193,U+2212,U+2248,U+2264,U+2265"
make() {
    "$tools/pyftsubset" "$1" --unicodes="$letters" --flavor=woff2 --layout-features="kern,liga,mark,mkmk,ccmp,locl,tnum,zero" --output-file="site/type/$2.woff2"
}
make "$serif/IBMPlexSerif-Regular.ttf" serif
make "$serif/IBMPlexSerif-LightItalic.ttf" serif-italic
make crates/gui/fonts/IBMPlexSans-Regular.ttf plex
make crates/gui/fonts/IBMPlexSans-SemiBold.ttf plex-bold
make crates/gui/fonts/IBMPlexMono-Regular.ttf mono
ls -l site/type
