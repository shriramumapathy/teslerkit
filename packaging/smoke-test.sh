#!/bin/bash
# Uses the installed package on a virtual X11 screen: clipboard, panel, recording and conversion.
# Needs xvfb, xdotool, xclip, dbus and ffmpeg.
set -euo pipefail
if [ -z "${SMOKE_INSIDE:-}" ]; then
  home=$(mktemp -d)
  trap 'rm -rf "$home"' EXIT
  mkdir -m 700 "$home/run"
  env -u WAYLAND_DISPLAY SMOKE_INSIDE=1 HOME="$home" XDG_RUNTIME_DIR="$home/run" XDG_CURRENT_DESKTOP=XFCE \
    XDG_SESSION_TYPE=x11 GSK_RENDERER=cairo LIBGL_ALWAYS_SOFTWARE=1 NO_AT_BRIDGE=1 \
    xvfb-run -a -s "-screen 0 1280x720x24" dbus-run-session -- bash -c 'exec "$0" 1>&3 2>&3' "$0" 3>&1 > "$home/noise.log"
  exit
fi
cd "$HOME"
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
# Tries a command for up to 20 seconds.
wait_for() { for _ in $(seq 100); do "$@" >/dev/null 2>&1 && return; sleep 0.2; done; echo "FAILED: $*"; tail -n 5 ./*.log; exit 1; }
listed() { gdbus call --session -d dev.teslerkit.Daemon -o /dev/teslerkit/Daemon \
  -m dev.teslerkit.Daemon1.List "" 5 | grep -q "$1"; }

echo "== $(uname -m): clipboard"
teslerkit-watcher > watcher.log 2>&1 &
wait_for gdbus introspect --session -d dev.teslerkit.Watcher -o /dev/teslerkit/Watcher
sleep 1
printf 'copied on purpose' | xclip -selection clipboard
wait_for listed 'copied on purpose'

# The limit is in docs/SPEC.md, section 6.
memory=$(awk '/^Pss:/ {print $2}' "/proc/$(pgrep -n -f '^/usr/.*teslerkit-daemon')/smaps_rollup")
echo "idle memory $((memory / 1024)) MB"
[ "$memory" -lt 51200 ]

echo "== panel"
teslerkit-panel > panel.log 2>&1 &
wait_for xdotool search --onlyvisible --name '^TeslerKit$'
kill %2

echo "== recording"
teslerkit-record --fake-camera --no-mic --no-system-audio --seconds 5 -o r.mp4 > record.log 2>&1 &
recorder=$!
# Enter chooses the whole screen, once the recorder is ready for it.
begin() { xdotool key Return; sleep 0.8; grep -q 'Recording\.' record.log; }
wait_for begin
wait $recorder || { cat record.log; exit 1; }
frames=$(ffprobe -v error -count_frames -select_streams v -show_entries stream=nb_read_frames -of csv=p=0 r.mp4)
echo "$frames frames"
[ "$frames" -ge 100 ]
# The camera bubble is the only colourful thing, so its corner must not be black.
bright=$(ffmpeg -v error -ss 1 -i r.mp4 -frames:v 1 -vf "crop=iw/4:ih/3:iw*3/4:ih*2/3,scale=1:1,format=gray" -f rawvideo - | od -An -tu1 | tr -d ' ')
echo "camera corner brightness $bright"
[ "$bright" -gt 15 ]

echo "== conversion"
teslerkit-convert --to webm r.mp4 > /dev/null
teslerkit-convert --to gif r.mp4 > /dev/null
ffmpeg -v error -ss 1 -i r.mp4 -frames:v 1 p.png
for format in webp avif jpg; do teslerkit-convert --to $format p.png > /dev/null; done
for file in r.webm r.gif p.webp p.avif p.jpg; do ffprobe -v error "$file"; done

echo "== a document cannot reach other files"
if command -v pandoc > /dev/null; then
  mkdir mail
  echo '<svg xmlns="http://www.w3.org/2000/svg"><!--TOPSECRET--></svg>' > secret.svg
  echo '<p>Hello</p><img src="../secret.svg">' > mail/page.html
  teslerkit-convert --to epub mail/page.html > /dev/null 2>&1 || true
  ! unzip -p mail/page.epub 2> /dev/null | grep -q TOPSECRET
else
  echo "skipped: no Pandoc"
fi
echo "== all good"
