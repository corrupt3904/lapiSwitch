#!/usr/bin/env bash
# Build lapiSwitch.app for Apple silicon and Intel: make-app.sh OUTPUT_DIR
#
# The app is only signed ad hoc. macOS therefore blocks a downloaded copy until
# it is allowed once in System Settings > Privacy & Security.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
mkdir -p "${1:?output directory}"
app="$(cd "$1" && pwd)/lapiSwitch.app"
cd "${repo}"
version="$(sed -n -E 's/^version = "([^"]+)".*/\1/p' Cargo.toml | head -1)"

slices=()
for target in aarch64-apple-darwin x86_64-apple-darwin; do
  # libusb is linked statically, so that the app needs no Homebrew library.
  LIBUSB_STATIC=1 cargo build --release --locked -p lapiswitch-gui --target "${target}"
  slices+=("target/${target}/release/lapiSwitch")
done

rm -rf "${app}"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
lipo -create "${slices[@]}" -output "${app}/Contents/MacOS/lapiSwitch"
sed "s/@VERSION@/${version}/g" misc/macos/Info.plist > "${app}/Contents/Info.plist"
plutil -lint "${app}/Contents/Info.plist"

work="$(mktemp -d)"
iconset="${work}/lapiSwitch.iconset"
mkdir "${iconset}"
for size in 16 32 128 256 512; do
  for scale in 1 2; do
    pixels=$((size * scale))
    suffix=""
    if [[ "${scale}" == 2 ]]; then suffix="@2x"; fi
    sips -z "${pixels}" "${pixels}" crates/lapiswitch-gui/assets/branding/lapiswitch-source.png \
      --out "${iconset}/icon_${size}x${size}${suffix}.png" > /dev/null
  done
done
iconutil -c icns "${iconset}" -o "${app}/Contents/Resources/lapiSwitch.icns"
rm -rf "${work}"

if otool -L "${app}/Contents/MacOS/lapiSwitch" | grep -E '^[[:space:]]' \
  | grep -Ei 'libusb|@rpath|/opt/homebrew|/usr/local/'; then
  echo "The app links a library that macOS does not include." >&2
  exit 1
fi
codesign --force --sign - "${app}"
codesign --verify --strict --verbose=2 "${app}"
