#!/bin/sh
# Stops a release whose tag, version and changelog disagree, or that is not ready for launch.
set -eu
cd "$(dirname "$0")/.."
tag=$1
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
if [ "$tag" != "v$version" ]; then
  echo "The tag is $tag, but Cargo.toml says $version." >&2
  exit 1
fi
if ! head -1 packaging/changelog | grep -qF "($version)"; then
  echo "packaging/changelog has no entry for $version at the top." >&2
  exit 1
fi
if ! grep -qx "pkgver=$version" packaging/arch/PKGBUILD; then
  echo "packaging/arch/PKGBUILD does not say $version." >&2
  exit 1
fi
case "$version" in
  0.*) ;;
  *)
    if grep -E '^ *- \[ \]' docs/LAUNCH.md >&2; then
      echo "These items in docs/LAUNCH.md must be done before version 1.0." >&2
      exit 1
    fi
    ;;
esac
