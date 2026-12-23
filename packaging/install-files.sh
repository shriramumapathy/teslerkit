#!/bin/sh
# Copies the built program into a folder laid out like the system. Every package format uses this.
set -eu
cd "$(dirname "$0")/.."
root=$1
target=${CARGO_TARGET_DIR:-target}
ext="$root/usr/share/gnome-shell/extensions/teslerkit@teslerkit.dev"

for b in teslerkit-daemon teslerkit-panel teslerkit-record teslerkit-convert teslerkit-watcher; do
  install -Dm755 "$target/release/$b" "$root/usr/bin/$b"
done
install -Dm755 tools/teslerkit-synctest "$root/usr/bin/teslerkit-synctest"
install -Dm644 -t "$root/usr/share/dbus-1/services" packaging/dev.teslerkit.*.service
install -Dm644 -t "$root/usr/lib/systemd/user" packaging/teslerkit-watcher.service
install -Dm644 -t "$root/usr/share/applications" packaging/*.desktop
install -Dm644 -t "$ext" extension/metadata.json extension/extension.js
# System-wide extensions read their settings schema from the system directory.
install -Dm644 -t "$root/usr/share/glib-2.0/schemas" extension/schemas/*.xml packaging/*.gschema.xml

for size in scalable symbolic; do
  suffix=$([ "$size" = symbolic ] && echo -symbolic || true)
  install -Dm644 -t "$root/usr/share/icons/hicolor/$size/apps" \
    "packaging/icons/dev.teslerkit.Panel$suffix.svg"
done
