# TeslerKit v1 specification

Called "Satchel" until 0.3. Status: v1 built, v2 begun, 23 December 2026.

## 1. What it is

One floating panel for Linux that remembers everything you copy or capture, and can convert
or compress it on the spot. Nothing is uploaded.

**The loop that matters:** copy, screenshot or record → it appears in one history → act on it
there (paste, convert, compress).

### Goals

1. Open with one hotkey, find an item and paste it without touching the mouse.
2. Record the screen with your camera in the corner, with no setup.
3. Convert and compress common files offline.
4. Stay light: under 50 MB of memory when idle.

### Not in v1

Mac and Windows, cloud sync, accounts, video editing, live streaming, PDF to Word, and
background removal for the camera.

## 2. Platforms

| | v1 | v2 |
|---|---|---|
| Desktops | GNOME on Wayland | KDE Plasma on Wayland (**built**, tested on the window managers of 5.27 and 6.8), Sway and Hyprland (**built**; Hyprland not yet run), XFCE, MATE and Cinnamon on X11 (**built**) |
| Distros | Ubuntu 24.04 and newer | Fedora 44 and 45 (**built**), Arch (**built**). Flathub is on hold, see [FLATHUB.md](FLATHUB.md) |
| Processors | x86-64 | ARM64 (**built** for Ubuntu and Fedora). Tested on GitHub's ARM servers, not yet on a real desktop or a Raspberry Pi |

## 3. Features

### 3.1 Clipboard history

- Records text and images. If a copy offers both, text wins.
- An identical copy moves the old item to the top instead of adding a second one.
- Keeps the latest 200 unpinned items, adjustable from 10 to 1000. Pinned items never expire. Largest item: 32 MB.
- Search covers the full text of an item.
- **Secrets:** a copy marked as sensitive by a password manager is never stored. This includes
  the unmarked copy GNOME makes of it when the source app closes. Apps that do not mark their
  copies cannot be detected, so users can also exclude an app from the menu next to its items.
  The app is the one in focus at the time of the copy. On X11, it is the one that made it.
- Choosing an item puts it on the clipboard and pastes it into the previous window. Terminals
  get Ctrl+Shift+V.
- Pausing stops all saving until resumed, also across restarts.

### 3.2 Capture

- Screenshot of an area, a window or a screen, through the desktop portal. X11 desktops have no
  such portal, so there TeslerKit has its own picker, which can also record an area.
- Recording of a window or a screen, with microphone, system sound and camera each optional.
- The camera is a square bubble. Its corner and size (small, medium, large) are chosen before
  recording. Default: bottom right, a fifth of the screen height.
- Finished captures are saved to Pictures or Videos and listed in the history. Deleting a
  recording asks whether to move the file to the trash too. Deleting a screenshot only removes it
  from the history; the file stays in Pictures.
- A red indicator with a stop button is visible for the whole recording: a timer in GNOME's top bar,
  an icon in the system tray elsewhere. Without a tray, only the panel has the stop button.
- Losing a device mid-recording ends the recording and keeps everything up to that point.
- A crash or power cut must not lose the recording: v1 writes MKV and repackages it as MP4 when
  it ends.

### 3.3 Convert and compress

| Input | Convert to | Compress |
|---|---|---|
| PNG, JPG, WebP, AVIF, HEIC | PNG, JPG, WebP, AVIF | Quality slider with resulting size |
| MP4, MKV, WebM, MOV | MP4, MKV, WebM, GIF, audio only | Quality, or "fit under N MB" |
| MP3, WAV, FLAC, OGG, M4A | MP3, WAV, FLAC | – |
| PDF (v2) | – | Smaller, by quality |
| DOC, XLS(X), PPT(X), ODS, ODP, CSV, TXT (v2) | PDF | – |
| DOCX, ODT, RTF, Markdown, HTML, EPUB (v2) | PDF, DOCX, Markdown, HTML, EPUB | – |

- Start by dropping files on the panel or from any history item. Only fitting actions are shown.
- The original is never changed. Results go next to it with a new name.
- Every job shows progress and can be cancelled. A cancelled job leaves no partial file.
- If a "compressed" file comes out larger, it is discarded and the user is told.
- A recipe (v2) is a name, a list of `teslerkit-convert` options and whether to copy the result. It
  is offered only for files it fits. Copying works for one file at a time, because each result would
  replace the one before.
- Document tools are large, so they are optional: Pandoc, LibreOffice and Ghostscript. If one is
  missing, the dialog names it and offers the command that installs it.
- Documents must not go online. Pandoc fetches linked pictures, so it gets a proxy that does not
  exist. LibreOffice did not in our test, but gets the same, plus a private profile without macros
  or active content.
- Ghostscript reports success for locked and damaged PDFs while writing an empty file. The result
  only counts if every page came through.
- A web page turned into a PDF keeps its text, tables and pictures, but not its layout.

## 4. Design

```
 GNOME Shell                          Always running        On demand
┌──────────────────────┐  D-Bus   ┌──────────────────┐   ┌────────────────┐
│ Extension            │─────────▶│ teslerkit-daemon   │◀──│ teslerkit-panel  │
│ clipboard, hotkey,   │◀─────────│ history (SQLite) │   │ GTK4 window    │
│ always-on-top, paste │          └──────────────────┘   ├────────────────┤
└──────────────────────┘                                 │ teslerkit-record │
                                                         │ teslerkit-convert│
                                                         └────────────────┘
```

| Part | Built with | Lifetime |
|---|---|---|
| `extension/` | GJS | With the shell. Kept small, since a fault here affects the desktop |
| `teslerkit-watcher` | Rust, Wayland, X11, zbus | With the session. The extension's place on every other desktop |
| `teslerkit-daemon` | Rust, zbus, SQLite. No GTK | Always |
| `teslerkit-panel` | Rust, GTK4, libadwaita | Opened by the hotkey, exits when closed |
| `teslerkit-record` | Rust, GStreamer, PipeWire | One per recording |
| `teslerkit-convert` | Rust, driving FFmpeg and libvips | One per job |

### Why these choices

- **The panel is its own process** because GTK alone uses more than the whole idle budget.
- **An extension is required** because GNOME gives normal apps no way to watch the clipboard in
  the background or to stay above other windows.
- **Other desktops get an adapter** that does the extension's four jobs and talks to the same
  daemon. Nothing else changes.

### The KDE adapter

`teslerkit-watcher` needs no plug-in in the desktop. **Turn On** enables its systemd user service.

| Job | How |
|---|---|
| Watch and set the clipboard | Wayland `ext-data-control`, or the older `wlr-data-control`. Plasma 6.8 only has the first, Plasma 5.27 and Sway 1.9 only the second |
| Hotkey | KDE's global shortcuts, so it is also listed in System Settings |
| Stay on top, know the app in front | A script of a few lines that it loads into KWin |
| Paste | KWin's `fake_input`. KWin only allows it because `dev.teslerkit.Watcher.desktop` asks for it, and `Exec` there must be the full path of the program |

- KDE's own clipboard manager puts content back when its app closes, **without the secret marker**.
  Those copies are marked `application/x-kde-onlyReplaceEmpty` and never stored.
- It also puts back the last copy of the previous session when it starts, with no mark at all. So
  nothing is stored in the first 5 seconds after `org.kde.klipper` appears.
- Picking an old item from KDE's own clipboard menu counts as a new copy, even if it first came
  from a blocked app. There is no way to tell.
- Only one watcher may run. The name must be requested without queueing, or a second one stays.
- KDE's screenshot dialog saves to Pictures and reports a cancel if that folder does not exist.
- Headless KWin 5.27 delivers a black picture for a whole screen, and crashes if the pointer moves
  meanwhile. Recording a window works there. **Whole-screen recording on KDE has yet to be tried on
  a real screen.**

### The Sway and Hyprland adapter

The same program, with other means for three of the jobs. It never changes the user's config files.

| Job | How |
|---|---|
| Hotkey, floating panel | Commands through the desktop's control socket, repeated after each config reload |
| Know the app in front | Wayland `wlr-foreign-toplevel-management` |
| Paste | Wayland `virtual-keyboard`, with its own US layout |

- Super+Shift+C reloads the config in Sway's default setup. Keys the user has bound are never
  taken: the first free one of Super+Shift+C, Super+Shift+V and Super+Alt+C is used. Sway only
  reports its main config file, so keys bound in included files are not noticed.
- Sway splits commands at commas, also inside `for_window`. The rest then applies to whichever
  window is in front. Send one effect at a time.
- The virtual keyboard is made once and kept. Apps miss the first keys of a new one, and when one
  goes away, Sway 1.9 makes `slurp` crash until a real key is pressed.
- Hyprland takes Lua (`eval`) since its config moved to Lua, and `keyword` before that. Both are tried.
- Sway's portal saves every screenshot as `/tmp/out.png`, so it is moved to Pictures.
- Headless Sway without a graphics card cannot share its screen. **Recording on Sway, and everything
  on Hyprland, has yet to be tried on a real computer.**

### The X11 adapter

For every X11 desktop except GNOME and KDE. `teslerkit-session` decides which one applies.

| Job | How |
|---|---|
| Watch and set the clipboard | XFixes and the CLIPBOARD selection, in pieces (INCR) if big |
| Hotkey | `XGrabKey`. It fails if another program has the keys, and then the next choice is tried |
| Hotkey on Cinnamon | One of its custom shortcuts, through `gsettings` |
| Know the app | `_GTK_APPLICATION_ID` or `WM_CLASS` of a window of the program that owns the copy |
| Paste | XTEST |
| Capture | Own picker, then GStreamer's `ximagesrc` |

- When an app closes, the desktop's clipboard manager takes over its copy, unmarked. That program
  also owns the CLIPBOARD_MANAGER selection, and nothing it puts on the clipboard is stored.
  Clipboard managers that do not own it, such as some that users add themselves, are only caught if
  they act within 100 ms.
- Cinnamon keeps every combination with Super for itself. A grab succeeds there but never fires.
- Window managers only focus the panel if it says when the user pressed the keys, so that time is
  passed along as a startup ID.
- Xlib ends the program on any error, and `ximagesrc` causes one when the recorded window is
  minimised or closed. The recorder ignores them. A minimised window stays as its last picture.

### D-Bus interface `dev.teslerkit.Daemon1`

| Member | Purpose |
|---|---|
| `AddItem(mime, app, data) → id` | Store a copy. Returns 0 if ignored |
| `AddFile(path, label) → id` | List a recording or converted file. Stores only its location, also while paused |
| `List(query, limit) → items` | Pinned first, then newest |
| `GetItem(id) → mime, data` | Full content |
| `SetPinned(id, pinned)`, `DeleteItem(id)`, `Clear()` | `Clear` keeps pinned items |
| `GetSettings() → paused, keep, excluded` | |
| `SetPaused(paused)`, `SetKeep(count)`, `SetExcluded(app, excluded)` | |
| `Activate(id, paste)` | Panel asks for an item to be put on the clipboard |
| signal `Changed()` | The list is different now. Carries no content |
| signal `Activated(id, paste)` | Tells the adapter to do it. Carries no content |

### Conversion rules learned from testing

- Encoding to a size limit takes two passes, and both need `-fps_mode vfr`. Without it they can
  count frames differently, and Ubuntu's FFmpeg 6.1 then hangs forever instead of failing.
- Cancelling uses SIGKILL, because a hung FFmpeg ignores SIGTERM.
- An encoder cannot go below a certain rate at a given picture size. If the result is far over the
  limit, the picture gets one step smaller; if it is slightly over, the target rate does.
- File names are never passed in a form the tools can read as options: `file:` for FFmpeg, a
  neutral link for libvips.
- Jobs run one at a time and belong to the panel process, which stays until they are done.

### D-Bus interface `dev.teslerkit.Recorder1`

`teslerkit-record` owns `dev.teslerkit.Recorder` exactly while it records. The extension shows the red
timer for as long as the name exists, and calls `Stop()` when it is clicked. On other desktops the
recorder puts its own icon in the tray, as a `StatusNotifierItem`.

### Capture rules learned from testing

- GNOME 46 can report a finished screenshot as cancelled, so the portal's answer is not relied on.
  GNOME always copies the picture to the clipboard, and the extension lists it from there.
- The portal's `Closed` signal ends the recording. Otherwise the last picture would be recorded
  forever after GNOME's own stop button is pressed.
- The recorder waits at most 2 seconds for the notification service. One that never answers used to
  stop it from starting.
- The camera takes one test picture before the screen dialog, so a busy camera is known early.
- On Fedora and Arch, `dbus-broker` starts the panel in a systemd unit of its own. The recorder and
  the watcher it starts stay in that unit, but they outlive the panel, because `dbus-broker` sets
  `KillMode=process`. Checked with version 37 in a real systemd session.

### Recording rules learned from the prototype

1. All sources run on one monotonic clock.
2. Both mixers are forced live, so a still screen or a silent source cannot stall the rest.
3. Mixer output formats are fixed in advance. A change mid-file breaks the file.
4. Stopping happens after the mixers, so a frozen source cannot prevent saving.
5. The picture is converted to the encoder's colour format once, before mixing.
6. Sound is stamped by the clock, not by counting samples. Sound cards run slightly fast or
   slow, and counting let sound slide 10 ms per minute in testing. The mixer corrects errors
   above 20 ms. Smooth resampling would avoid these small jumps, but is not built.

## 5. Privacy and security

- History is stored unencrypted in `~/.local/share/teslerkit`, readable only by the user, with
  deleted content overwritten. Any program running as the same user can read it, as it can read
  the clipboard itself.
- No network access and no telemetry. Updates come from apt.
- Screen recording always goes through the system's permission dialog.
- The conversion tools parse untrusted files, so each one is shut in (`confine.rs`), and so is
  everything it starts:
  - **Files:** it can read the system's programs and settings, the user's fonts and the input. It can
    write the result and the job's temporary folder. Nothing else, enforced by Landlock.
  - **Network:** none, enforced by a seccomp filter.
  - Pandoc may also read what lies next to the document, because its pictures do. For a document in
    the home folder itself, that is only the pictures there.
  - LibreOffice makes a local socket in `/tmp`. It may create it there, but not read or delete.
  - On a kernel without Landlock the file limits do not apply. Ubuntu, Fedora and Arch all have it.

## 6. Budgets

| Measure | Limit |
|---|---|
| Idle memory (daemon) | 50 MB |
| Hotkey to visible panel | 300 ms |
| Audio/video drift over 10 minutes | 40 ms |
| Longest gap between recorded frames | 100 ms |
| Package size, without dependencies | 10 MB |

CI checks the idle memory, in `packaging/smoke-test.sh`. The time to open the panel was measured by hand
in a headless GNOME session. `teslerkit-synctest` checks the recording limits.

## 7. Publishing

1. A `.deb` that also registers our signed apt repository, so updates arrive with the system's.
2. The signing key is kept offline. CI signs with a subkey that can be revoked.
3. A Fedora package, built on the oldest supported Fedora so that it also works on newer ones.
   - Fedora has no x264. It installs a stand-in for Cisco's OpenH264 that is listed as an encoder
     but fails, so the recorder tries the encoder before the user picks a screen.
   - It is not signed. `dnf install` accepts a local file, plain `rpm` refuses it.
   - There is no repository for it yet, so it does not update by itself.
4. An Arch package, made from `packaging/arch/PKGBUILD`. Arch always has the newest libraries, so CI
   also builds it every week, to hear about breaks before users do.
5. Flathub is on hold, see [FLATHUB.md](FLATHUB.md). Its rules do not allow AI-written packaging.

**Patents to settle before the launch (see [LAUNCH.md](LAUNCH.md)):** x264 is GPL, and H.264 and AAC may need
patent licences in some countries. Depending on Ubuntu's own packages, as the prototype does,
avoids shipping the codecs ourselves. This needs a proper check.

## 8. Milestones

| | Contents | Done when |
|---|---|---|
| M0 | Two prototypes | They pass on a real Ubuntu desktop with a real camera |
| M1 | Clipboard: delete, exclude apps, pause, settings, first-run guide. **Built** | Usable daily for a week |
| M2 | Capture: buttons, indicator, screenshots, camera options, crash-safe files. **Built**, not yet tried with a real camera | A 1-hour recording passes the sync test |
| M3 | Convert and compress, with progress and cancel **Built** | Every pair in 3.3 is tested |
| M4 | Signed apt repository, CI, icon, website | A clean Ubuntu installs and updates it |

## 9. Risks

| Risk | Plan |
|---|---|
| GNOME releases break the extension, twice a year | Keep it small. Testing against the beta in CI is planned, not built |
| Plasma changes what it offers apps. 6.8 dropped the older clipboard protocol | Both are supported. It must still be tried on a full Plasma 6 desktop |
| Users must log out once after installing | First-run guide says so |
| Software H.264 encoding is slow at 4K | Use the graphics card's encoder when present. Not built: it needs testing on real graphics cards |
| The camera is busy in another app | Say so clearly, and offer to record without it |

## 10. Open decisions

1. Icon and domain, and a trademark check of the name. If the domain is not teslerkit.dev, the
   `dev.teslerkit` identifiers must change before the first public release.
2. ~~Licence.~~ Decided: open source, GPL 3.
3. Free, paid or donation-based.
