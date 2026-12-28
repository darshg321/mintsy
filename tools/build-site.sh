#!/bin/sh
# Makes the site anew from the program as it is now, into target/site: any server can serve that folder, below any address.
#
# usage: tools/build-site.sh [words]
#   words  only the pages, from the data and the pictures that are in site/ already
#
# Boards of others have to be there (tools/fetch-board.sh). The online version comes from target/online (tools/build-online.sh) and the
# packages from .tools/linux/out (tools/release.sh), if they are there. For validating the HTML: `pip install html5lib` into .tools/site.
set -eu
cd "$(dirname "$0")/.."
python=python3
[ ! -x .tools/site/bin/python ] || python=.tools/site/bin/python
if [ "${1:-}" != words ]; then
    cargo build -p boardsim
    cargo build -p gui --example film
    target/debug/boardsim parts build
    $python site/tools/record.py target/debug/boardsim
    # The computer should have nothing else to do meanwhile: the clips show how fast time passes on the board.
    $python site/tools/media.py
fi
$python site/build.py
$python site/tools/check.py
