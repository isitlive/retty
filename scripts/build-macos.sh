#!/bin/sh
# Build the native app with the same embedded Linux daemons as ./run.sh.
set -eu
cd "$(dirname "$0")/.."

usage() {
    printf '%s\n' \
        'Usage: ./scripts/build-macos.sh [--dmg] [--target <triple>]' \
        'Build Retty.app and the release archive in target/release.' \
        '  --dmg              Also create a drag-to-install disk image and SHA-256 checksum.' \
        '  --target <triple>  Cross-compile or target aarch64-apple-darwin / x86_64-apple-darwin.' \
        'Set CARGO_TARGET_DIR to change the output directory.'
}

dmg=no
target=${RETTY_TARGET:-}
while [ "$#" -gt 0 ]; do
    case "$1" in
        --dmg) dmg=yes; shift ;;
        --target)
            [ "$#" -ge 2 ] || { echo 'Missing value for --target.' >&2; exit 2; }
            target=$2
            shift 2
            ;;
        --target=*)
            target=${1#--target=}
            shift
            ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done
if [ "$(uname -s)" != Darwin ]; then
    echo 'Run scripts/build-macos.sh on a Mac with Xcode Command Line Tools installed.' >&2
    exit 2
fi
case "$(uname -m)" in
    arm64|aarch64) host_cpu=aarch64 ;;
    amd64|x86_64) host_cpu=x86_64 ;;
    *) echo "Unsupported macOS host architecture: $(uname -m)" >&2; exit 1 ;;
esac
out=${CARGO_TARGET_DIR:-target}
release="$out/release"
bin_dir="$release"
cross=no
if [ -n "$target" ]; then
    case "$target" in
        aarch64-apple-darwin) cpu=aarch64 ;;
        x86_64-apple-darwin) cpu=x86_64 ;;
        *) echo "Unsupported macOS target: $target" >&2; exit 2 ;;
    esac
    if [ "$cpu" != "$host_cpu" ]; then
        cross=yes
    fi
    bin_dir="$out/$target/release"
fi
if [ "$dmg" = yes ]; then
    for tool in hdiutil ditto shasum; do
        command -v "$tool" >/dev/null || { echo "Missing macOS tool: $tool" >&2; exit 1; }
    done
fi

if [ -n "$target" ]; then
    ./scripts/bundle.sh --target "$target"
else
    ./scripts/bundle.sh
fi
app="$bin_dir/Retty.app"
printf 'Built %s\n' "$app"
if [ "$dmg" = no ]; then exit 0; fi

# Use the built executable's architecture, which may differ from the shell
# when cross-compiling or when an Intel toolchain runs under Rosetta.
arch=$(lipo -archs "$app/Contents/MacOS/retty" | sed 's/[[:space:]]*$//')
version=$(sed -n 's/^version = "\([^"]*\)"$/\1/p' Cargo.toml | head -n 1)
if [ "$cross" = no ]; then
    cli_ver=$("$app/Contents/MacOS/retty" --version | sed -n 's/^retty //p')
    if [ "$cli_ver" != "$version" ]; then
        echo "Built binary version ($cli_ver) does not match Cargo.toml ($version)." >&2
        exit 1
    fi
fi
image="Retty-$version-$arch.dmg"
stage=$(mktemp -d "$release/.dmg.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/volume"
ditto "$app" "$stage/volume/Retty.app"
ln -s /Applications "$stage/volume/Applications"
codesign --verify --deep --strict "$stage/volume/Retty.app"
volume_mb=$(du -sm "$stage/volume" | awk '{print $1}')
dmg_mb=$((volume_mb * 2 + 64))
hdiutil create -volname Retty -srcfolder "$stage/volume" -size "${dmg_mb}m" -format UDZO "$stage/$image"
# macOS DiskArbitration/Spotlight can briefly hold a newly created DMG on CI runners.
attempt=1
until hdiutil verify "$stage/$image"; do
    if [ "$attempt" -ge 5 ]; then
        exit 1
    fi
    attempt=$((attempt + 1))
    sleep 2
done
(
    cd "$stage"
    shasum -a 256 "$image" > "$image.sha256"
)
mv "$stage/$image" "$stage/$image.sha256" "$release/"
printf 'Packaged %s/%s\n' "$release" "$image"
