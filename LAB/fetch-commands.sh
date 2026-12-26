#!/usr/bin/env bash
# Made by Anthony Kuzub — MIT Licence.
# Fetches the command files of each family of instrument, at the commits LAB/visa-commands.pinned names.
#
#   bash LAB/fetch-commands.sh <folder>
set -euo pipefail
commands="${1:?the folder to fetch into}"
mkdir -p "$commands"
while read -r family commit; do
  case "$family" in ''|'#'*) continue ;; esac
  clone="$commands/$family"
  address="https://github.com/LikeDotAudio/APK.plugin.instruments.VISA.$family.git"
  if [ -d "$clone/.git" ] && [ "$(git -C "$clone" rev-parse HEAD 2>/dev/null)" = "$commit" ]; then continue; fi
  if ! { git init --quiet "$clone" && git -C "$clone" fetch --quiet --depth 1 "$address" "$commit" && git -C "$clone" checkout --quiet --detach "$commit"; }; then
    echo "• $family commands not fetched at their pinned commit"
  fi
done < "$(dirname "${BASH_SOURCE[0]}")/visa-commands.pinned"
