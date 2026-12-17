#!/usr/bin/env bash
# Builds Rusty Outlook for Linux and packs it as dist/rusty-outlook-<version>-linux-<arch>.tar.gz:
# the binary, a .desktop launcher, the icons and install.sh, which copies them under ~/.local.
#
#   scripts/package-linux.sh            release build (slow, small and fast binary)
#   PROFILE=debug scripts/package-linux.sh   debug build, to check the script itself
set -euo pipefail

cd "$(dirname "$0")/.."
profile="${PROFILE:-release}"
arch="$(uname -m)"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
version="${version:-0.0.0}"

if [ "$profile" = release ]; then
    cargo build --release -p mail-app
    binary=target/release/rusty-outlook
else
    cargo build -p mail-app
    binary=target/debug/rusty-outlook
fi

name="rusty-outlook-${version}-linux-${arch}"
stage="dist/${name}"
rm -rf "dist/${name}" "dist/${name}.tar.gz"
mkdir -p "$stage"
cp "$binary" "$stage/rusty-outlook"

cp packaging/outlook/rusty-outlook.desktop "$stage/rusty-outlook.desktop"
cp -r packaging/outlook/hicolor "$stage/hicolor"

cat > "$stage/install.sh" <<'INSTALL'
#!/usr/bin/env bash
# Copies the app, its launcher and its icons under ~/.local (no root needed).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" "$HOME/.local/share/icons"
install -m 755 "$here/rusty-outlook" "$HOME/.local/bin/rusty-outlook"
# The launcher names the binary by its full path, so it works without ~/.local/bin in PATH.
sed "s|^Exec=.*|Exec=$HOME/.local/bin/rusty-outlook|" "$here/rusty-outlook.desktop" \
  > "$HOME/.local/share/applications/rusty-outlook.desktop"
cp -r "$here/hicolor" "$HOME/.local/share/icons/"
command -v update-desktop-database >/dev/null && update-desktop-database "$HOME/.local/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$HOME/.local/share/icons/hicolor" || true
echo "Installed. Open Rusty Outlook from the application menu, or run ~/.local/bin/rusty-outlook."
INSTALL
chmod +x "$stage/install.sh"

tar -C dist -czf "dist/${name}.tar.gz" "$name"
echo "dist/${name}.tar.gz"
