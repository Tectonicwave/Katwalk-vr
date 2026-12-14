#!/usr/bin/env bash
# Build a public-source x86-64 AppImage. No private overlays or publishing.
set -euo pipefail
umask 077
root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"
[[ $# == 1 ]] || { echo "Usage: $0 <pinned Type 2 runtime-x86_64>" >&2; exit 2; }
runtime=$(realpath -e -- "$1")
[[ $(uname -m) == x86_64 ]]
echo "617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46  $runtime" | sha256sum -c -
bash scripts/check-public-boundary.sh
version=$(<VERSION)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p dist
exec 9>dist/.package.lock
flock -n 9 || { echo 'AppImage build in progress' >&2; exit 1; }
stage=$(mktemp -d "$root/dist/.stage.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/native-ui/target}"
export CARGO_INCREMENTAL=0
cargo build --release --locked --manifest-path native-ui/Cargo.toml
make -C cpp-native -j4 bin/katwalk-overlay bin/katwalk-gamepad
app="$stage/KATWalk.AppDir"
mkdir -p "$app/native-ui/target/release" "$app/cpp-native/bin" "$app/licenses"
install -m755 "$CARGO_TARGET_DIR/release/katwalk-ui" "$app/native-ui/target/release/"
install -s -m755 cpp-native/bin/katwalk-{overlay,gamepad} "$app/cpp-native/bin/"
install -m755 run packaging/AppRun "$app/"
install -m644 packaging/katwalk.{desktop,svg} "$app/"
install -m644 LICENSE THIRD_PARTY_LICENSES.md "$app/licenses/"
cp -R licenses/rust-linux "$app/licenses/"
file="KAT-Walk-$version-x86_64.AppImage"
mksquashfs "$app" "$stage/$file" -all-root -noappend -no-xattrs -no-progress -quiet -comp zstd -offset "$(stat -c %s "$runtime")"
dd if="$runtime" of="$stage/$file" conv=notrunc status=none
chmod 755 "$stage/$file"
"$stage/$file" --appimage-extract-and-run --help
mv -- "$stage/$file" "dist/$file"
(cd dist && sha256sum "$file" > "$file.sha256")
echo "Public package ready: $root/dist/$file"
