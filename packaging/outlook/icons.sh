#!/usr/bin/env bash
# Regenerates the hicolor PNG icons of Rusty Outlook from rusty-outlook.svg (needs ImageMagick).
# The outputs are committed, so packaging never needs it.
#
#   packaging/outlook/icons.sh
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if command -v magick >/dev/null; then IM=(magick); else IM=(convert); fi
rm -rf "$here/hicolor"
for s in 16 24 32 48 64 128 256; do
  mkdir -p "$here/hicolor/${s}x${s}/apps"
  "${IM[@]}" -background none -density 384 "$here/rusty-outlook.svg" -resize "${s}x${s}" -strip \
    "PNG32:$here/hicolor/${s}x${s}/apps/rusty-outlook.png"
done
echo "icons written to $here/hicolor"
