#!/usr/bin/env bash
# build.sh amd64|arm64 FILE runs in the container. Use `just package windows`.
set -euo pipefail
umask 022
source "$(dirname -- "${BASH_SOURCE[0]}")/../common.sh"
cd -- "$root"
arch=$1 file=$root/$2
if [[ ${3:-} == ci ]]; then ci_identity; else release_identity; fi
numeric_version=${release_version%%-*}
case $arch in
    amd64) machine=x86_64 ;;
    arm64) machine=aarch64 ;;
    *) die "unknown architecture: $arch" ;;
esac
triple=$machine-pc-windows-gnullvm
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
rustup target add "$triple"
cargo fetch --locked

# GPUI wants its shaders compiled beforehand when not built on Windows.
gpui=$(cargo metadata --locked --offline --format-version 1 --filter-platform "$triple" |
    grep -o '"manifest_path":"[^"]*/gpui_renderer_d3d11-[^"]*"' | cut -d '"' -f 4 | sort -u)
[[ -f ${gpui%/*}/src/shaders.hlsl ]] || die 'cannot find the shaders of GPUI'
export GPUI_SHADERS_DIR="$work/shaders"
mkdir "$GPUI_SHADERS_DIR"
for module in quad opaque_quad shadow path_tile underline monochrome_sprite subpixel_sprite polychrome_sprite; do
    for stage in vertex:vs fragment:ps; do
        vkd3d-compiler -x hlsl -b dxbc-tpf -p "${stage#*:}_4_1" -e "${module}_${stage%:*}" \
            -o "$GPUI_SHADERS_DIR/${module}_${stage#*:}.cso" "${gpui%/*}/src/shaders.hlsl"
    done
done

for side in 16 32 48 256; do
    rsvg-convert -w "$side" packaging/assets/beamspeak.svg -o "$work/$side.png"
done
icotool -c -o "$work/beamspeak.ico" "$work"/{16,32,48}.png --raw="$work/256.png"
cat >"$work/beamspeak.rc" <<RC
1 ICON "beamspeak.ico"
1 VERSIONINFO
FILEVERSION ${numeric_version//./,},$release_build
PRODUCTVERSION ${numeric_version//./,},$release_build
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "BeamSpeak"
      VALUE "FileVersion", "$release_version"
      VALUE "ProductName", "BeamSpeak"
      VALUE "ProductVersion", "$release_version-$release_build"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
RC
# In a place that stays, or else everything would be built again.
resources="$CARGO_TARGET_DIR/$machine-resources.o"
if [[ ${3:-} == ci ]]; then resources="$CARGO_TARGET_DIR/$machine-$release_version-$release_build.o"; fi
(cd "$work" && "$machine-w64-mingw32-windres" beamspeak.rc -O coff -o resources.o)
cmp -s "$work/resources.o" "$resources" || cp "$work/resources.o" "$resources"

name=${triple//-/_}
export "CARGO_TARGET_${name^^}_LINKER=$machine-w64-mingw32-clang" "AR_$name=llvm-ar" \
    "CC_$name=$machine-w64-mingw32-clang" "CXX_$name=$machine-w64-mingw32-clang++"
export RUSTFLAGS="-C target-feature=+crt-static"
export CARGO_PROFILE_RELEASE_STRIP=symbols
if [[ ${3:-} == ci ]]; then
    for binary in beamspeak-desktop beamspeak-spatial; do
        cargo rustc --locked --release --target "$triple" -p "$binary" --bin "$binary" -- -C "link-arg=$resources"
    done
else
    export RUSTFLAGS="$RUSTFLAGS -C link-arg=$resources"
    cargo build --locked --release --target "$triple" -p beamspeak-desktop -p beamspeak-spatial
fi

mkdir "$work/BeamSpeak"
cp "$CARGO_TARGET_DIR/$triple/release/beamspeak-desktop.exe" "$work/BeamSpeak/beamspeak.exe"
cp "$CARGO_TARGET_DIR/$triple/release/beamspeak-spatial.exe" "$work/BeamSpeak/beamspeak-tower.exe"
(cd "$work" && zip -qr "$file" BeamSpeak)
