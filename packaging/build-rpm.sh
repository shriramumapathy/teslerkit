#!/bin/sh
# Builds dist/teslerkit-<version>-1.<arch>.rpm. Run it on the oldest supported Fedora, because a
# package built there also works on newer ones.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# "Wed, 23 Dec 2026 16:00:00 +0000" becomes "Wed Dec 23 2026".
date=$(sed -n 's/^ -- .*>  \(...\), \(..\) \(...\) \(....\) .*/\1 \3 \2 \4/p' packaging/changelog | head -1)
top=$(mktemp -d)
trap 'rm -rf "$top"' EXIT
rpmbuild -bb --quiet --define "_topdir $top" --define "tk_version $version" \
  --define "tk_date $date" --define "tk_source $PWD" packaging/teslerkit.spec
mkdir -p "${DIST:-dist}"
cp "$top"/RPMS/*/*.rpm "${DIST:-dist}/"
