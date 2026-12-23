//! The GStreamer graph. Every source is timed by one monotonic clock, which is what
//! keeps screen, camera and sound together over long recordings.
use crate::x11::Picked;
use anyhow::{bail, Context, Result};
use gst::prelude::*;
use std::{
    os::fd::{IntoRawFd, OwnedFd},
    path::{Path, PathBuf},
};

pub const FAKE_CAMERA: &str = "fake";

/// A PipeWire stream. Each connection needs its own descriptor; None means the default server.
pub struct Screen {
    pub node: u32,
    pub fd: Option<OwnedFd>,
    pub size_fd: Option<OwnedFd>,
}

/// Where the picture of the screen comes from.
pub enum Source {
    PipeWire(Screen),
    X11(Picked),
}

pub struct Settings {
    pub screen: Source,
    pub camera: Option<String>,
    pub bubble: Bubble,
    pub mic: bool,
    pub system_audio: bool,
    pub fps: u32,
    pub encoder: Encoder,
    /// Always Matroska: it stays playable if the recording is cut off.
    pub output: PathBuf,
}

const LIVE: &str = "force-live=true min-upstream-latency=100000000";

/// Every picture is converted to this once, before mixing. It is also what the encoder wants.
const YUV: &str =
    "video/x-raw,format=I420,colorimetry=bt709,chroma-site=mpeg2,pixel-aspect-ratio=1/1";

const SOUND: &str = "audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved";

#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum BubbleSize {
    Small,
    Medium,
    Large,
}

#[derive(Clone, Copy)]
pub struct Bubble {
    pub corner: Corner,
    pub size: BubbleSize,
}

impl Bubble {
    /// Returns (x, y, side) of the square camera picture on a screen of this size.
    fn place(self, width: i32, height: i32) -> (i32, i32, i32) {
        let share = match self.size {
            BubbleSize::Small => 7,
            BubbleSize::Medium => 5,
            BubbleSize::Large => 3,
        };
        let side = (height / share).max(120).min(height).min(width) & !1;
        let margin = (height / 40).min(width - side).min(height - side);
        let (right, bottom) = (width - side - margin, height - side - margin);
        match self.corner {
            Corner::TopLeft => (margin, margin, side),
            Corner::TopRight => (right, margin, side),
            Corner::BottomLeft => (margin, bottom, side),
            Corner::BottomRight => (right, bottom, side),
        }
    }
}

/// Reads a part of the X11 screen, or a window even while others cover it.
fn x11_source(picked: &Picked) -> String {
    let (id, a) = match &picked.window {
        Some(w) => (format!("xid={}", w.id), w.inside),
        None => (String::new(), picked.area),
    };
    let (right, bottom) = (a.x + a.width - 1, a.y + a.height - 1);
    format!("ximagesrc name=screen use-damage=false {id} startx={} starty={} endx={right} endy={bottom}", a.x, a.y)
}

/// Saves one picture of an area as PNG.
pub fn save_picture(picked: Picked, to: &Path) -> Result<()> {
    let picked = Picked { window: None, ..picked };
    let pipe = gst::parse::launch(&format!(
        "{} show-pointer=false num-buffers=1 ! videoconvert ! video/x-raw,format=RGB ! pngenc ! filesink name=out",
        x11_source(&picked)
    ))?;
    let bin = pipe.downcast_ref::<gst::Bin>().context("not a pipeline")?;
    bin.by_name("out").context("no file")?.set_property("location", to.to_str().context("path is not UTF-8")?);
    let _ = pipe.set_state(gst::State::Playing);
    let kinds = [gst::MessageType::Eos, gst::MessageType::Error];
    let end = pipe.bus().context("no bus")?.timed_pop_filtered(gst::ClockTime::from_seconds(10), &kinds);
    let _ = pipe.set_state(gst::State::Null);
    match end.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::Eos(_)) => Ok(()),
        Some(gst::MessageView::Error(e)) => bail!("{}", e.error()),
        _ => bail!("the screen sent no picture"),
    }
}

/// Only trying it tells: an encoder can be listed and still not work.
fn encodes(name: &str) -> bool {
    let test = format!("videotestsrc num-buffers=1 ! video/x-raw,width=320,height=240 ! {name} ! fakesink");
    let Ok(pipe) = gst::parse::launch(&test) else { return false };
    let started = pipe.set_state(gst::State::Playing).is_ok();
    let done = started
        && pipe.bus().and_then(|bus| {
            bus.timed_pop_filtered(gst::ClockTime::from_seconds(5), &[gst::MessageType::Eos, gst::MessageType::Error])
        }).is_some_and(|m| m.type_() == gst::MessageType::Eos);
    let _ = pipe.set_state(gst::State::Null);
    done
}

/// What makes the video. Fedora has no x264, only Cisco's OpenH264.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoder {
    X264,
    OpenH264,
}

impl Encoder {
    pub fn find() -> Result<Self> {
        let has = |name: &str| gst::ElementFactory::find(name).is_some();
        if has("x264enc") {
            Ok(Self::X264)
        } else if has("openh264enc") && encodes("openh264enc") {
            Ok(Self::OpenH264)
        } else {
            bail!(teslerkit_session::openh264_help())
        }
    }

    fn describe(self, fps: u32, width: i32, height: i32) -> String {
        let gop = fps * 2;
        match self {
            Self::X264 => format!(
                "x264enc tune=zerolatency speed-preset=veryfast pass=qual quantizer=23 key-int-max={gop} \
                 ! video/x-h264,profile=high"
            ),
            // It cannot aim for a quality, only for a size: about 6 Mbit/s for 1080p at 30.
            Self::OpenH264 => {
                let rate = (i64::from(width) * i64::from(height) * i64::from(fps) / 10).max(1_000_000);
                format!(
                    "openh264enc usage-type=screen complexity=low rate-control=bitrate bitrate={rate} \
                     max-bitrate={} gop-size={gop} multi-thread=0 ! h264parse name=parse",
                    rate * 2
                )
            }
        }
    }
}

fn describe(s: &Settings, encoder: Encoder, (w, h): (i32, i32)) -> String {
    // The mixers are forced live so they always follow the clock: a still screen or a silent
    // or late source gets filled in, instead of holding up everything else. They start before
    // their sources do, so both output formats are pinned: a change would break the file.
    let mut d = format!(
        "compositor name=mix background=black {LIVE} \
             sink_0::zorder=0 sink_0::width={w} sink_0::height={h} sink_0::sizing-policy=keep-aspect-ratio \
           ! {YUV},width={w},height={h},framerate={fps}/1 \
           ! queue max-size-time=2000000000 max-size-bytes=0 max-size-buffers=0 \
           ! {encoder} ! queue ! mux. \
         matroskamux name=mux ! filesink name=file \
         {source} \
           ! queue leaky=downstream max-size-buffers=3 ! videoconvert n-threads=2 ! {YUV} ! mix.sink_0 ",
        source = match &s.screen {
            Source::PipeWire(_) => "pipewiresrc name=screen do-timestamp=true keepalive-time=500".into(),
            Source::X11(picked) => format!("{} ! video/x-raw,framerate={}/1", x11_source(picked), s.fps),
        },
        fps = s.fps,
        encoder = encoder.describe(s.fps, w, h),
    );
    if let Some(cam) = &s.camera {
        let (_, _, size) = s.bubble.place(w, h);
        d += if cam == FAKE_CAMERA {
            "videotestsrc is-live=true pattern=smpte ! video/x-raw,width=1280,height=720,framerate=30/1"
        } else {
            "v4l2src name=camera ! capsfilter caps=\"image/jpeg,width=[640,1280],framerate=[24/1,60/1];\
             video/x-raw,width=[320,1280],framerate=[15/1,60/1];image/jpeg;video/x-raw\" ! decodebin"
        };
        d += &format!(
            " ! queue leaky=downstream max-size-buffers=3 ! aspectratiocrop aspect-ratio=1/1 \
              ! videoconvertscale ! {YUV},width={size},height={size} ! mix.sink_1 "
        );
    }
    if s.mic || s.system_audio {
        d += &format!("audiomixer name=sound {LIVE} alignment-threshold=20000000 discont-wait=500000000 \
              ! {SOUND} \
              ! audioconvert ! avenc_aac bitrate=160000 ! aacparse ! queue ! mux. ");
    }
    for (on, device) in [(s.mic, "@DEFAULT_SOURCE@"), (s.system_audio, "@DEFAULT_MONITOR@")] {
        if on {
            // Sound cards run slightly fast or slow. Counting samples would let sound drift from
            // the picture, so each buffer is stamped by the clock and the mixer corrects any
            // error above its alignment threshold. The sound server does the rate conversion.
            d += &format!(
                "pulsesrc device={device} provide-clock=false slave-method=re-timestamp \
                   client-name=TeslerKit ! {SOUND} ! queue max-size-time=2000000000 ! sound. "
            );
        }
    }
    d
}

fn connect(element: &gst::Element, node: u32, fd: &Option<OwnedFd>) -> Result<()> {
    element.set_property("path", node.to_string());
    if let Some(fd) = fd {
        // pipewiresrc copies the descriptor only when it starts, so this one is left open
        // for the life of the process.
        element.set_property("fd", fd.try_clone()?.into_raw_fd());
    }
    Ok(())
}

/// Reads one frame to learn the true pixel size, which the portal does not report when the
/// display is scaled. A file cannot change resolution, so it has to be known up front.
fn frame_size(screen: &Screen) -> Result<(i32, i32)> {
    let src = gst::ElementFactory::make("pipewiresrc").property("num-buffers", 1i32).build()?;
    connect(&src, screen.node, &screen.size_fd)?;
    let sink = gst::ElementFactory::make("fakesink").build()?;
    let pipe = gst::Pipeline::new();
    pipe.add_many([&src, &sink])?;
    src.link_filtered(&sink, &gst::Caps::new_empty_simple("video/x-raw"))?;
    let _ = pipe.set_state(gst::State::Playing);
    let done = pipe.bus().context("pipeline has no bus")?.timed_pop_filtered(
        gst::ClockTime::from_seconds(10),
        &[gst::MessageType::Eos, gst::MessageType::Error],
    );
    let caps = sink.static_pad("sink").and_then(|p| p.current_caps());
    let _ = pipe.set_state(gst::State::Null);
    if let Some(gst::MessageView::Error(e)) = done.as_ref().map(|m| m.view()) {
        bail!("could not read the screen: {}", e.error());
    }
    let caps = caps.context("the screen sent no picture")?;
    let frame = caps.structure(0).context("empty caps")?;
    let even = |v: i32| v.max(2) & !1;
    Ok((even(frame.get("width")?), even(frame.get("height")?)))
}

pub fn build(s: &Settings) -> Result<gst::Pipeline> {
    let size = match &s.screen {
        Source::PipeWire(screen) => frame_size(screen)?,
        Source::X11(picked) => {
            let area = picked.window.map_or(picked.area, |w| w.inside);
            (area.width.max(2) & !1, area.height.max(2) & !1)
        }
    };
    build_sized(s, size)
}

/// When the screen's stream starts, the mixer can give two frames the same time, and h264parse then
/// takes it from the second. Without one the frame would be left out of the file, and everything up
/// to the next full picture would be drawn on top of the wrong one.
fn keep_times(parse: &gst::Element) -> Result<()> {
    parse.static_pad("src").context("no pad")?.add_probe(gst::PadProbeType::BUFFER, |_, info| {
        if let Some(buffer) = info.buffer_mut().filter(|b| b.pts().is_none()) {
            // The same thing here, because OpenH264 never changes the order of frames.
            let time = buffer.dts();
            buffer.make_mut().set_pts(time);
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

fn build_sized(s: &Settings, size: (i32, i32)) -> Result<gst::Pipeline> {
    let pipe = gst::parse::launch(&describe(s, s.encoder, size))?
        .downcast::<gst::Pipeline>()
        .ok()
        .context("not a pipeline")?;
    pipe.use_clock(Some(&gst::SystemClock::obtain()));
    let get = |name: &str| pipe.by_name(name).with_context(|| format!("missing {name}"));

    if let Some(parse) = pipe.by_name("parse") {
        keep_times(&parse)?;
    }
    get("file")?.set_property("location", s.output.to_str().context("output path is not UTF-8")?);
    if let Source::PipeWire(screen) = &s.screen {
        connect(&get("screen")?, screen.node, &screen.fd)?;
    }
    if let Some(cam) = s.camera.as_deref().filter(|c| *c != FAKE_CAMERA) {
        get("camera")?.set_property("device", cam);
    }
    if s.camera.is_some() {
        let pad = get("mix")?.static_pad("sink_1").context("missing camera pad")?;
        let (x, y, size) = s.bubble.place(size.0, size.1);
        pad.set_property("xpos", x);
        pad.set_property("ypos", y);
        pad.set_property("width", size);
        pad.set_property("height", size);
        pad.set_property("zorder", 1u32);
    }
    Ok(pipe)
}

/// Takes one picture, so a busy camera is noticed before the user picks a screen.
pub fn camera_works(device: &str) -> bool {
    let run = || -> Result<bool> {
        let pipe = gst::parse::launch("v4l2src name=camera num-buffers=1 ! fakesink sync=false")?;
        let bin = pipe.downcast_ref::<gst::Bin>().context("not a pipeline")?;
        bin.by_name("camera").context("no camera")?.set_property("device", device);
        let started = pipe.set_state(gst::State::Playing).is_ok();
        let end = pipe.bus().context("no bus")?.timed_pop_filtered(
            gst::ClockTime::from_seconds(if started { 5 } else { 0 }),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipe.set_state(gst::State::Null)?;
        Ok(end.is_some_and(|m| m.type_() == gst::MessageType::Eos))
    };
    run().unwrap_or(false)
}

/// Repackages a finished recording as MP4 without touching picture or sound.
pub fn remux(from: &Path, to: &Path) -> Result<()> {
    let pipe = gst::parse::launch(
        "filesrc name=in ! matroskademux name=d  mp4mux name=mux faststart=true ! filesink name=out",
    )?;
    let pipe = pipe.downcast::<gst::Pipeline>().ok().context("not a pipeline")?;
    let get = |name: &str| pipe.by_name(name).with_context(|| format!("missing {name}"));
    get("in")?.set_property("location", from.to_str().context("path is not UTF-8")?);
    get("out")?.set_property("location", to.to_str().context("path is not UTF-8")?);
    let mux = get("mux")?.downgrade();
    let weak = pipe.downgrade();
    get("d")?.connect_pad_added(move |_, pad| {
        let (Some(pipe), Some(mux)) = (weak.upgrade(), mux.upgrade()) else { return };
        let sink = if pad.name().starts_with("video") { "video_%u" } else { "audio_%u" };
        // An unlinked stream surfaces as an error on the bus, which fails the whole step.
        // No parsers here: h264parse drops timestamps, and the streams are already framed.
        let _ = (|| -> Result<()> {
            let queue = gst::ElementFactory::make("queue")
                .property("max-size-time", 0u64)
                .property("max-size-buffers", 0u32)
                .property("max-size-bytes", 32u32 << 20)
                .build()?;
            pipe.add(&queue)?;
            queue.link_pads(None, &mux, Some(sink))?;
            queue.sync_state_with_parent()?;
            pad.link(&queue.static_pad("sink").context("no pad")?)?;
            Ok(())
        })();
    });
    pipe.set_state(gst::State::Playing)?;
    let end = pipe.bus().context("pipeline has no bus")?.timed_pop_filtered(
        gst::ClockTime::NONE,
        &[gst::MessageType::Eos, gst::MessageType::Error],
    );
    pipe.set_state(gst::State::Null)?;
    match end.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::Eos(_)) => Ok(()),
        Some(gst::MessageView::Error(e)) => bail!("{}", e.error()),
        _ => bail!("no answer"),
    }
}

/// Ends the file after the mixers, so a frozen screen or an unplugged camera cannot
/// prevent it from being saved.
pub fn finish(pipe: &gst::Pipeline) {
    for name in ["mix", "sound"] {
        if let Some(pad) = pipe.by_name(name).and_then(|m| m.static_pad("src")) {
            pad.push_event(gst::event::Eos::new());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::x11::{Area, PickedWindow};
    use clap::ValueEnum;

    const BUBBLE: Bubble = Bubble { corner: Corner::BottomRight, size: BubbleSize::Medium };

    #[test]
    fn bubble_stays_on_screen() {
        for (w, h) in [(1920, 1080), (3840, 2160), (300, 1000), (100, 90), (2, 2)] {
            for corner in Corner::value_variants() {
                for size in BubbleSize::value_variants() {
                    let (x, y, s) = Bubble { corner: *corner, size: *size }.place(w, h);
                    assert!(x >= 0 && y >= 0 && x + s <= w && y + s <= h, "{w}x{h} {corner:?}");
                }
            }
        }
        let (x, y, _) = Bubble { corner: Corner::TopLeft, ..BUBBLE }.place(1920, 1080);
        assert!(x < 960 && y < 540);
    }

    #[test]
    fn every_source_combination_builds() {
        gst::init().unwrap();
        for n in 0..32 {
            let settings = Settings {
                screen: if n & 8 > 0 {
                    let area = Area { x: 10, y: 20, width: 300, height: 200 };
                    let window = (n & 1 > 0).then_some(PickedWindow { id: 1, inside: area });
                    Source::X11(Picked { area, window })
                } else {
                    Source::PipeWire(Screen { node: 1, fd: None, size_fd: None })
                },
                camera: (n & 1 > 0).then(|| FAKE_CAMERA.into()),
                bubble: BUBBLE,
                mic: n & 2 > 0,
                system_audio: n & 4 > 0,
                fps: 30,
                encoder: if n & 16 > 0 { Encoder::OpenH264 } else { Encoder::X264 },
                output: "/tmp/unused.mkv".into(),
            };
            build_sized(&settings, (1920, 1080)).unwrap();
        }
    }

    #[test]
    fn no_frame_loses_its_time() {
        gst::init().unwrap();
        let pipe = gst::parse::launch(
            "videotestsrc num-buffers=20 ! video/x-raw,width=320,height=240,framerate=20/1 ! openh264enc \
             ! h264parse name=parse ! video/x-h264,stream-format=avc ! fakesink name=end",
        )
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
        let parse = pipe.by_name("parse").unwrap();
        // What h264parse itself does now and then, here to every frame
        parse.static_pad("src").unwrap().add_probe(gst::PadProbeType::BUFFER, |_, info| {
            info.buffer_mut().unwrap().make_mut().set_pts(gst::ClockTime::NONE);
            gst::PadProbeReturn::Ok
        });
        keep_times(&parse).unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let times = seen.clone();
        pipe.by_name("end").unwrap().static_pad("sink").unwrap().add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            times.lock().unwrap().push(info.buffer().unwrap().pts().map(|t| t.mseconds()));
            gst::PadProbeReturn::Ok
        });
        pipe.set_state(gst::State::Playing).unwrap();
        let end = pipe.bus().unwrap().timed_pop_filtered(
            gst::ClockTime::from_seconds(10),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        pipe.set_state(gst::State::Null).unwrap();
        assert_eq!(end.unwrap().type_(), gst::MessageType::Eos);
        assert_eq!(*seen.lock().unwrap(), (0..20).map(|n| Some(n * 50)).collect::<Vec<_>>());
    }

    #[test]
    fn repackaging_keeps_every_frame() {
        gst::init().unwrap();
        let dir = std::env::temp_dir().join(format!("teslerkit-remux-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mkv, mp4) = (dir.join("a.mkv"), dir.join("a.mp4"));
        let run = |text: String| {
            let pipe = gst::parse::launch(&text).unwrap();
            pipe.set_state(gst::State::Playing).unwrap();
            let kinds = [gst::MessageType::Eos, gst::MessageType::Error];
            let end = pipe.bus().unwrap().timed_pop_filtered(gst::ClockTime::NONE, &kinds).unwrap();
            assert_eq!(end.type_(), gst::MessageType::Eos, "{end:?}");
            let frames = pipe.downcast_ref::<gst::Bin>().and_then(|b| b.by_name("sink")).map(|s| {
                s.property::<gst::Structure>("stats").get::<u64>("rendered").unwrap()
            });
            pipe.set_state(gst::State::Null).unwrap();
            frames
        };
        run(format!(
            "matroskamux name=m ! filesink location={} \
             videotestsrc num-buffers=90 ! {YUV},width=320,height=180,framerate=30/1 \
               ! x264enc tune=zerolatency ! m. \
             audiotestsrc num-buffers=130 ! {SOUND} ! audioconvert ! avenc_aac ! aacparse ! m.",
            mkv.display()
        ));
        remux(&mkv, &mp4).unwrap();
        let count = |stream: &str| {
            run(format!(
                "filesrc location={} ! qtdemux name=d d.{stream} ! queue ! fakesink name=sink sync=false",
                mp4.display()
            ))
        };
        assert_eq!(count("video_0"), Some(90));
        assert!(count("audio_0").unwrap() > 100);
        assert!(remux(&dir.join("missing.mkv"), &dir.join("b.mp4")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
