#!/usr/bin/env bash
# Builds `woof` for a release target, creates `dist/woof-<target>.tar.gz` + `.sha256`,
# attaches installer scripts, and smoke-tests native targets.
#
# Usage:
#   .github/scripts/release.sh <target> [<tag>]
set -euo pipefail

target=${1:?usage: .github/scripts/release.sh <target> [<tag>]}
tag=${2:-}
here="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$here"

version="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"$/\1/p' Cargo.toml)"
if [ -z "$version" ]; then
  echo "release: no version under [workspace.package] in Cargo.toml" >&2
  exit 2
fi
if [ -n "$tag" ] && [ "$tag" != "v$version" ]; then
  echo "release: tag is $tag but Cargo.toml says $version" >&2
  exit 2
fi

if [ "$target" = x86_64-pc-windows-msvc ]; then
  export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
fi

cargo build --release --locked --package woof-cli --target "$target"

built="${CARGO_TARGET_DIR:-target}/$target/release/woof"
[ -f "$built.exe" ] && built="$built.exe"
mkdir -p dist
archive="dist/woof-$target.tar.gz"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
name="$(basename "$built")"
cp "$built" "$work/$name"
chmod 755 "$work/$name"
COPYFILE_DISABLE=1 tar --format=ustar -czf "$archive" -C "$work" "$name"
entries="$(tar -tzf "$archive")"
test "$entries" = "$name"
mkdir "$work/extracted"
tar -xzf "$archive" -C "$work/extracted"
cmp "$built" "$work/extracted/$name"
if [[ "$target" != *-windows-* ]]; then test -x "$work/extracted/$name"; fi

if command -v sha256sum >/dev/null 2>&1; then
  (cd dist && sha256sum "woof-$target.tar.gz" > "woof-$target.tar.gz.sha256")
else
  (cd dist && shasum -a 256 "woof-$target.tar.gz" > "woof-$target.tar.gz.sha256")
fi

case "$target" in
  *-windows-*) cp scripts/install.ps1 dist/install.ps1 ;;
  x86_64-unknown-linux-musl) cp scripts/install.sh dist/install.sh ;;
  *) : ;;
esac

size="$(du -h "$archive" | cut -f1)"
echo "release: built $archive ($size)"

host_arch_os="$(rustc --version --verbose | sed -n 's/^host: //p' | cut -d- -f1,3)"
target_arch_os="$(echo "$target" | cut -d- -f1,3)"
if [ "$host_arch_os" != "$target_arch_os" ]; then
  echo "release: cross-target $target, skipping native smoke test"
  exit 0
fi

said="$("$work/extracted/$name" --version)"
if [ "$said" != "woof $version" ]; then
  echo "release: binary reported '$said', expected 'woof $version'" >&2
  exit 1
fi
echo "release: smoke test passed ($said)"
