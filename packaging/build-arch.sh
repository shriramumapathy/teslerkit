#!/bin/sh
# Builds dist/teslerkit-<version>-1-x86_64.pkg.tar.zst from the last commit. Run it on Arch, not as root.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
sed "s/^pkgver=.*/pkgver=$version/" packaging/arch/PKGBUILD > "$work/PKGBUILD"
# makepkg uses this file instead of downloading the release, which may not exist yet.
git archive --prefix="teslerkit-$version/" -o "$work/teslerkit-$version.tar.gz" HEAD
mkdir -p "${DIST:-dist}"
dist=$(cd "${DIST:-dist}" && pwd)
(cd "$work" && PKGDEST=$dist PKGEXT=.pkg.tar.zst makepkg --noconfirm "$@")
