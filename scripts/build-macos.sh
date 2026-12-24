#!/bin/sh
# Tests Ambar on this Mac and builds the two Mac downloads into ~/Desktop/ambar-mac.
# For when GitHub has no Mac to build on:  sh scripts/build-macos.sh
# Installs nothing. The tests use a temporary folder, never the real ~/.ambar.
set -eu
[ "$(uname -s)" = Darwin ] || { echo "This script is for macOS." >&2; exit 1; }
xcode-select -p >/dev/null 2>&1 || { echo "Apple's developer tools are missing. Run: xcode-select --install" >&2; exit 1; }
command -v cargo >/dev/null 2>&1 && command -v rustup >/dev/null 2>&1 ||
  { echo "Rust is missing. Install it from https://rustup.rs, open a new terminal and run this again." >&2; exit 1; }
cd "$(dirname "$0")/.."

out="$HOME/Desktop/ambar-mac"
mkdir -p "$out"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export AMBAR_HOME="$tmp" AMBAR_NO_BROWSER=1 AMBAR_NO_TAILSCALE=1
# Keep this Mac's user name out of the programs.
export RUSTFLAGS="--remap-path-prefix=$HOME=/build" CFLAGS="-ffile-prefix-map=$HOME=/build"

echo "1/3  Testing. This takes several minutes..."
if ! cargo test --workspace --locked --no-fail-fast >"$out/test.log" 2>&1; then
  grep -E '^error|FAILED|panicked' "$out/test.log" | head -20 || true
  echo "The tests did not pass, so nothing was built. Everything they said: $out/test.log" >&2
  exit 1
fi
grep '^test result' "$out/test.log" | awk '{ n += $4 } END { print "     " n " tests passed" }'

n=2
for t in aarch64-apple-darwin x86_64-apple-darwin; do
  echo "$n/3  Building for $t..."
  n=3
  rustup target add "$t" >/dev/null 2>&1
  cargo build --release --locked -p ambar --target "$t" >"$out/build-$t.log" 2>&1 ||
    { tail -20 "$out/build-$t.log"; echo "The build failed: $out/build-$t.log" >&2; exit 1; }
  exe="target/$t/release/ambar"
  codesign --force --sign - "$exe" 2>/dev/null
  if grep -aqF "$HOME" "$exe"; then echo "The program contains the path $HOME. Do not publish it." >&2; exit 1; fi
  tar -czf "$out/ambar-$t.tar.gz" -C "target/$t/release" ambar
  (cd "$out" && shasum -a 256 "ambar-$t.tar.gz" >"ambar-$t.tar.gz.sha256")
done

"target/$(uname -m | sed 's/arm64/aarch64/')-apple-darwin/release/ambar" --version
echo "Done. The downloads are in $out"
echo "Try the app itself:  ./target/$(uname -m | sed 's/arm64/aarch64/')-apple-darwin/release/ambar"
