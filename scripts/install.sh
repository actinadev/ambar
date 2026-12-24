#!/bin/sh
# Installs Ambar for the current user. No root needed.
#   curl -fsSL https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.sh | sh
set -eu
repo="${AMBAR_REPO:-actinadev/ambar}"
version="${AMBAR_VERSION:-latest}"
bin="$HOME/.ambar/bin"

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64)          target=x86_64-unknown-linux-gnu ;;
  Linux-aarch64)         target=aarch64-unknown-linux-gnu ;;
  Darwin-arm64)          target=aarch64-apple-darwin ;;
  Darwin-x86_64)         target=x86_64-apple-darwin ;;
  *) echo "No prebuilt Ambar for $(uname -s) $(uname -m). Build it with: cargo install --git https://github.com/$repo ambar" >&2; exit 1 ;;
esac

asset="ambar-$target.tar.gz"
if [ "$version" = latest ]; then base="https://github.com/$repo/releases/latest/download"
else base="https://github.com/$repo/releases/download/$version"; fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
echo "Downloading Ambar ($version, $target)..."
curl -fL --proto '=https' -sS "$base/$asset" -o "$work/$asset" || {
  echo "This release has no ready-made Ambar for $target, or GitHub cannot be reached." >&2
  echo "To build it yourself: https://github.com/$repo/blob/main/INSTALL.md#step-1-install" >&2
  exit 1
}
curl -fL --proto '=https' -sS "$base/$asset.sha256" -o "$work/sum"
want="$(cut -d' ' -f1 "$work/sum")"
if command -v sha256sum >/dev/null 2>&1; then have="$(sha256sum "$work/$asset" | cut -d' ' -f1)"
else have="$(shasum -a 256 "$work/$asset" | cut -d' ' -f1)"; fi
[ "$want" = "$have" ] || { echo "The download is damaged (checksum mismatch). Nothing was installed." >&2; exit 1; }

tar -xzf "$work/$asset" -C "$work"
mkdir -p "$bin"
chmod 755 "$work/ambar"
mv -f "$work/ambar" "$bin/ambar"
"$bin/ambar" --version

case ":$PATH:" in
  *":$bin:"*) echo "Ready. Type: ambar" ;;
  *) echo "Add Ambar to your PATH, then type 'ambar':"
     echo "  echo 'export PATH=\"\$HOME/.ambar/bin:\$PATH\"' >> ~/.profile && . ~/.profile" ;;
esac
