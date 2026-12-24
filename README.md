# TeslerKit

Clipboard history, screenshots, a screen recorder with a camera bubble, and offline file conversion,
for Ubuntu and Kubuntu 24.04+, Fedora 44 and 45, and Arch Linux, on GNOME, KDE Plasma, Sway or Hyprland with Wayland, or on XFCE, MATE or Cinnamon with X11.
Named after Larry Tesler, who developed cut, copy and paste, and whose law says that every app has
some complexity that cannot be removed, only moved. It should not be moved to you.

The plan is in [docs/SPEC.md](docs/SPEC.md).

## Install

Download the package from [Releases](https://github.com/shriramumapathy/teslerkit/releases). Most computers
need the one with `amd64` or `x86_64` in its name. 64-bit ARM computers need `arm64` or `aarch64`. Then run
one of these in the folder where you saved it. Each picks the right file for your processor.

On Ubuntu, the `.deb`:

```bash
sudo apt install "./teslerkit_0.13.0_$(dpkg --print-architecture).deb"
```

On Fedora, the `.rpm`:

```bash
sudo dnf install "./teslerkit-0.13.0-1.$(uname -m).rpm"
```

Fedora leaves out the program that makes MP4 videos. Recording and converting to MP4 or MKV need it,
and Cisco offers it for free:

```bash
sudo dnf install --allowerasing openh264
```

With the full codecs from [RPM Fusion](https://rpmfusion.org) you do not need that.

On Arch Linux, bring the system up to date first (`sudo pacman -Syu`), then install the `.pkg.tar.zst`:

```bash
sudo pacman -U ./teslerkit-0.13.0-1-x86_64.pkg.tar.zst
```

There is no ARM package for Arch, because Arch itself only supports x86-64.

On Fedora and Arch, TeslerKit does not update by itself yet. Download the new version when there is one.

Log out and back in. Open **TeslerKit** from your apps and press **Turn On**. After an update, log out
and back in again.

**On KDE Plasma** you need the Wayland session: choose **Plasma (Wayland)** on the login screen. You can
press **Turn On** right after installing, without logging out. Tested with the window managers
of Plasma 5.27 and 6.8, not yet on a full desktop.

**On Sway and Hyprland**, press **Turn On**, then add the line it shows to your config, so that TeslerKit
starts at every login:

| Desktop | Line |
|---|---|
| Sway | `exec teslerkit-watcher` |
| Hyprland | `hl.on("hyprland.start", function() hl.exec_cmd("teslerkit-watcher") end)` |
| Hyprland with a `hyprland.conf` | `exec-once = teslerkit-watcher` |

- The shortcut is Super+Shift+C if you do not use it yet. Sway's default setup does, to reload its
  config, so there it is **Super+Shift+V**. Your own shortcuts are never replaced.
- Capture needs `xdg-desktop-portal-wlr` with `grim` and `slurp` on Sway, or
  `xdg-desktop-portal-hyprland`. If nothing happens, start the desktop from the login screen, not
  from a text console.
- Tested on Sway 1.9, except for recording. On Hyprland, only the commands have been checked, with
  version 0.57: it has not run there yet.

**On XFCE, MATE, Cinnamon** and other desktops that use X11, press **Turn On** right after installing.
It then starts at every login, if your desktop supports autostart.

- For a screenshot or recording, drag over an area or click a window. **Enter** takes the whole
  screen, **Esc** cancels.
- On Cinnamon, the shortcut is also listed under Keyboard, Shortcuts, Custom Shortcuts.
- Tested on XFCE 4.18, MATE 1.26 and Cinnamon 6.0, which Ubuntu 24.04 has. Cinnamon's Wayland session
  is not supported.

Coming from Satchel 0.3 or older? Installing this replaces it and keeps your history. Turn it on
again, and set your shortcut and recording options again if you had changed them.

## Keys

| Key | Does |
|---|---|
| Super+Shift+C | Open or close. Change it in Preferences |
| Enter | Paste the selected item |
| Shift+Enter | Copy it without pasting |
| Ctrl+P | Pin or unpin |
| Ctrl+E | Convert or compress it |
| Shift+Delete | Delete |
| Esc | Close |

## Test checklist

**Clipboard**

1. Copy some text and an image, then press **Super+Shift+C**. Both are listed.
2. Click another window. The panel stays on top.
3. Type to search, press **Enter**. The item is pasted into the window you were in.
4. Copy a password from your password manager. It is **not** listed.
5. Open the ⋮ menu next to an item and choose **Never Save From …**. New copies from that app are
   not listed, even after you close it.
6. Use it for a few days. Note anything that is missing, slow or in the way.
**Recording**

7. Press **Screenshot** in the panel and pick an area. It appears in the list, labelled
   "Screenshot". So does one taken with PrtSc.
8. Press **Record…**. Your camera is listed by name. Try another position and size, record for a
   minute, then click the red timer in the top bar. The recording is in the list and in Videos.
9. Watch it. You should see yourself, and hear both your voice and the computer's sound.
10. Start a video call, then record with the camera on. TeslerKit says the camera is not available
    and offers to record without it.
11. Press **Shift+Delete** on a recording. It asks whether the file should go to the trash too.

Recording also works from a terminal. **Ctrl+C** stops it, and `--help` lists the options:

```bash
teslerkit-record
```

12. Measure sync. Choose your main screen in the dialog. **The screen flashes every 3 seconds, so
    skip this if you are sensitive to flashing.** Add `--seconds 60` for a quick run.

```bash
teslerkit-synctest --seconds 600 --period 3
```

GNOME shows a red timer in the top bar. Other desktops show a red button in the system tray; click it to
stop. If your bar has no tray, open the panel and press **Stop Recording**.

**Convert and compress**

13. Drag a photo from Files onto the panel. Move the quality slider: the new size is shown before
    you convert. The result is next to the original, which is unchanged.
14. Drop a video and turn on **Limit File Size**. The result is under that size.
15. Close the panel during a long job. It carries on and tells you when it is done.
16. Try files from your phone, such as HEIC photos and MOV videos.
17. Drop a Word file and make it a PDF. Drop a PDF and make it smaller.
18. Open the ⋮ menu next to a picture and choose **Recipes**, then **Small Web Picture**. Paste the
    result into a chat or an email.

## Recipes

A recipe is a saved conversion, such as "WebP, up to 1600 pixels, copied". Set up a conversion once,
press **Save as Recipe…**, and run it from then on from an item's ⋮ menu or by dropping a file on
the panel. Two are there from the start. Delete them in Preferences.

## Documents

Pictures, video and sound work out of the box. Documents need large programs, so install only what
you use. TeslerKit tells you if one is missing.

| For | Install |
|---|---|
| Making PDFs smaller | `sudo apt install ghostscript` |
| Word, Excel and PowerPoint files to PDF | `sudo apt install libreoffice` |
| Word, Markdown, web pages and e-books into each other | `sudo apt install pandoc` |

On Fedora, write `dnf` instead of `apt`. On Arch: `sudo pacman -S` with `ghostscript`,
`libreoffice-fresh` or `pandoc-cli`.

It works from a terminal too. `--help` lists the options:

```bash
teslerkit-convert --to jpg photo.heic
```

## If a recording is cut off

TeslerKit writes an MKV file while recording and turns it into an MP4 at the end. After a crash or
power cut, open the panel: it finishes the job and lists the recording.

## Remove

```bash
sudo apt remove teslerkit   # Fedora: sudo dnf remove teslerkit, Arch: sudo pacman -R teslerkit
```

History stays in `~/.local/share/teslerkit` until you delete that folder.

## Build

On Fedora, install what `.github/workflows/build.yml` lists and run `packaging/build-rpm.sh`. On Arch,
commit your changes and run `packaging/build-arch.sh -s`. On Ubuntu:
you need Rust 1.92 or newer, `libgtk-4-dev`, `libadwaita-1-dev`, `libsqlite3-dev`,
`libgstreamer1.0-dev`, `ffmpeg` and `libvips-tools`. The
tests also need `pandoc`, `ghostscript`, `libreoffice` and `poppler-utils`.

```bash
cargo test && packaging/build-deb.sh
```

`packaging/smoke-test.sh` uses the installed package on a virtual screen: clipboard, panel, recording and
conversion. GitHub runs it on x86-64 and ARM for every change.

## Licence

Copyright (C) 2026 the TeslerKit authors. Free software under the
[GNU General Public License, version 3](LICENSE). It comes without any warranty.
