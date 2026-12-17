#!/usr/bin/env bash
# Builds Rusty Outlook for Linux and packs it as dist/rusty-outlook-<version>-linux-<arch>.tar.gz:
# the binary, a .desktop launcher and install.sh, which copies them under ~/.local.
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

cat > "$stage/rusty-outlook.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Rusty Outlook
Comment=Native Outlook mail, calendar and contacts
Exec=rusty-outlook
Terminal=false
Categories=Network;Email;Office;
StartupWMClass=rusty-outlook
DESKTOP

cat > "$stage/install.sh" <<'INSTALL'
#!/usr/bin/env bash
# Copies the app under ~/.local (no root needed).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications"
install -m 755 "$here/rusty-outlook" "$HOME/.local/bin/rusty-outlook"
install -m 644 "$here/rusty-outlook.desktop" "$HOME/.local/share/applications/rusty-outlook.desktop"
echo "Installed. Start it with: rusty-outlook (make sure ~/.local/bin is in PATH)."
INSTALL
chmod +x "$stage/install.sh"

tar -C dist -czf "dist/${name}.tar.gz" "$name"
echo "dist/${name}.tar.gz"
