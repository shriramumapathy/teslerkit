#!/bin/sh
# Makes a signed apt repository from .deb files: build-apt-repo.sh OUTPUT KEY_ID FILE.deb...
set -eu
out=$1 key=$2
shift 2
mkdir -p "$out/pool"
cp "$@" "$out/pool/"
cd "$out"
for arch in amd64 arm64; do
  dir=dists/stable/main/binary-$arch
  mkdir -p "$dir"
  dpkg-scanpackages --multiversion --arch "$arch" pool > "$dir/Packages" 2>/dev/null
  gzip -9nk "$dir/Packages"
done
apt-ftparchive \
  -o APT::FTPArchive::Release::Origin=TeslerKit \
  -o APT::FTPArchive::Release::Label=TeslerKit \
  -o APT::FTPArchive::Release::Suite=stable \
  -o APT::FTPArchive::Release::Codename=stable \
  -o APT::FTPArchive::Release::Components=main \
  -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
  release dists/stable > Release.tmp
mv Release.tmp dists/stable/Release
gpg --batch --yes --local-user "$key" --clearsign -o dists/stable/InRelease dists/stable/Release
gpg --batch --yes --local-user "$key" --armor --detach-sign -o dists/stable/Release.gpg dists/stable/Release
gpg --batch --yes --armor --export "$key" > teslerkit.asc
