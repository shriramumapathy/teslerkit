#!/bin/sh
# Builds dist/teslerkit_<version>_<arch>.deb from the release binaries.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
arch=$(dpkg --print-architecture)
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
packaging/install-files.sh "$root"

install -Dm644 packaging/copyright "$root/usr/share/doc/teslerkit/copyright"
gzip -9n < packaging/changelog > "$root/usr/share/doc/teslerkit/changelog.gz"
chmod 644 "$root/usr/share/doc/teslerkit/changelog.gz"

# With our public key in place, installing the package also sets up updates.
if [ -f packaging/teslerkit.asc ]; then
  install -Dm644 -t "$root/usr/share/keyrings" packaging/teslerkit.asc
  install -Dm644 -t "$root/etc/apt/sources.list.d" packaging/teslerkit.sources
fi

# Work out library versions from the binaries themselves.
mkdir -p "$root/debian"
printf 'Source: teslerkit\n\nPackage: teslerkit\nArchitecture: any\n' > "$root/debian/control"
libs=$(cd "$root" && dpkg-shlibdeps -O usr/bin/teslerkit-daemon usr/bin/teslerkit-panel \
  usr/bin/teslerkit-record usr/bin/teslerkit-convert usr/bin/teslerkit-watcher 2>/dev/null | sed 's/^shlibs:Depends=//')
rm -r "$root/debian"

mkdir "$root/DEBIAN"
if [ -d "$root/etc" ]; then
  # Marked as settings, so a user's own changes survive updates.
  (cd "$root" && find etc -type f | sed "s|^|/|") > "$root/DEBIAN/conffiles"
fi
cat > "$root/DEBIAN/control" <<C
Package: teslerkit
Version: $version
Architecture: $arch
Maintainer: TeslerKit developers <noreply@teslerkit.invalid>
Section: utils
Conflicts: satchel
Replaces: satchel
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $libs, python3, gnome-shell (>= 46) | kwin-wayland (>= 4:5.27) | sway (>= 1.9) | hyprland | xserver-xorg-core, gstreamer1.0-pipewire, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-libav, ffmpeg, libvips-tools (>= 8.15), libheif-plugin-aomenc, libheif-plugin-libde265
Suggests: pandoc, libreoffice
Recommends: ghostscript, python3-gi, python3-gi-cairo, gir1.2-gtk-4.0, gir1.2-gstreamer-1.0, xdg-desktop-portal-gnome | xdg-desktop-portal-kde | xdg-desktop-portal-wlr | xdg-desktop-portal-hyprland | xdg-desktop-portal-xapp | xdg-desktop-portal-gtk
Description: clipboard history, screen recorder and file converter (prototype)
 Searchable clipboard history in a floating panel, screen recording with a
 camera bubble, and offline conversion of pictures, video, sound and documents.
 Prototype for testing, not for everyday use.
C
mkdir -p dist
dpkg-deb --root-owner-group --build "$root" "dist/teslerkit_${version}_${arch}.deb"
