#!/bin/bash
# Fetches the KiCad files of a board made by other people into .ref/boards, which git ignores. Where they come from, which state and
# which licence stands in boards/NAME/SOURCE.md. Nothing of what is fetched is run.
#
#     tools/fetch-board.sh icebreaker
set -euo pipefail
name=${1:?which board? One of: $(cd "$(dirname "$0")/../boards" && ls -d */SOURCE.md | cut -d/ -f1 | tr '\n' ' ')}
root=$(cd "$(dirname "$0")/.." && pwd)
source="$root/boards/$name/SOURCE.md"
field() { sed -n "s/^- $1: *//p" "$source" | head -1; }
repository=$(field Repository) commit=$(field Commit) files=$(field Files)
[ -n "$repository" ] && [ -n "$commit" ] && [ -n "$files" ] || { echo "$source lacks Repository, Commit or Files" >&2; exit 1; }
target="$root/.ref/boards/$(field Folder)"
export GIT_LFS_SKIP_SMUDGE=1 GIT_TERMINAL_PROMPT=0
mkdir -p "$(dirname "$target")"
[ -d "$target/.git" ] || git clone --quiet --filter=blob:none --no-checkout "$repository" "$target"
git -C "$target" cat-file -e "$commit^{commit}" 2>/dev/null || git -C "$target" fetch --quiet --filter=blob:none origin "$commit"
read -ra patterns <<<"$files"
git -C "$target" sparse-checkout set --no-cone "${patterns[@]}"
git -C "$target" -c core.hooksPath=/dev/null checkout --quiet --force "$commit"
# boards of KiCad 5 and older: KiCad's own program brings them to the present format
for file in $(field Upgrade); do
  command -v kicad-cli > /dev/null || { echo "$file has an old format, and there is no kicad-cli to bring it up to date" >&2; exit 1; }
  kicad-cli pcb upgrade "$target/$file" > /dev/null
done
echo "$name is in $target"
