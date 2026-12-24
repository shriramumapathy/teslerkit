//! Screenshots, and recordings of screen, camera bubble, microphone and system sound.
mod desktop;
mod pipeline;
mod portal;
mod tray;
mod x11;

use ashpd::desktop::ResponseError;
use anyhow::{bail, Context, Result};
use clap::Parser;
use desktop::StopFlag;
use gst::{glib, prelude::*};
use pipeline::{Bubble, BubbleSize, Corner, Screen, Settings, Source};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(version, about = "Record the screen with a camera bubble. Press Ctrl+C to stop.")]
struct Args {
    /// Take a screenshot instead of recording
    #[arg(long)]
    screenshot: bool,
    /// Finish recordings that were cut off by a crash or power loss
    #[arg(long)]
    recover: bool,
    /// Output file, .mp4 or .mkv [default: "Recording <time>.mp4" in your Videos folder]
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Stop after this many seconds
    #[arg(short, long)]
    seconds: Option<u64>,
    /// Camera device
    #[arg(long, default_value = "/dev/video0")]
    camera: String,
    #[arg(long)]
    no_camera: bool,
    /// Where the camera picture goes
    #[arg(long, value_enum, default_value = "bottom-right")]
    corner: Corner,
    /// How big the camera picture is
    #[arg(long, value_enum, default_value = "medium")]
    size: BubbleSize,
    #[arg(long)]
    no_mic: bool,
    #[arg(long)]
    no_system_audio: bool,
    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=60))]
    fps: u32,
    /// Testing: record this PipeWire node instead of asking the desktop portal
    #[arg(long, hide = true)]
    pipewire_node: Option<u32>,
    /// Testing: use a generated picture instead of a real camera
    #[arg(long, hide = true)]
    fake_camera: bool,
}

fn videos() -> PathBuf {
    glib::user_special_dir(glib::UserDirectory::Videos)
        .unwrap_or_else(|| glib::home_dir().join("Videos"))
}

const PREFIX: &str = "Recording ";
/// Marks files that could not be repackaged, so they are not tried again and again.
const GIVEN_UP: &str = " (unfinished)";

fn default_output() -> Result<PathBuf> {
    let dir = videos();
    fs::create_dir_all(&dir)?;
    let now = glib::DateTime::now_local()?.format("%Y-%m-%d %H-%M-%S")?;
    Ok(dir.join(format!("{PREFIX}{now}.mp4")))
}

fn main() -> Result<()> {
    let args = Args::parse();
    // The worker thread keeps D-Bus answering while the main thread records.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    let bus = runtime.block_on(desktop::connect())?;
    if args.recover {
        return recover(&videos(), |file| {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            println!("Recovered {}", file.display());
            runtime.block_on(async {
                desktop::notify(&bus, "Interrupted recording recovered", &name).await;
                desktop::add_file(&bus, file).await
            })
        });
    }
    let result = match args.screenshot {
        true => runtime.block_on(screenshot(&bus)),
        false => record(&args, &runtime, &bus),
    };
    if let Err(e) = &result {
        // The user usually started this from the panel and sees no terminal.
        let title = if args.screenshot { "Screenshot failed" } else { "Recording problem" };
        runtime.block_on(desktop::notify(&bus, title, &sentence(&format!("{e:#}"))));
    }
    result
}

/// Held while recording and repackaging, so an unfinished file is never mistaken for a lost one.
fn lock() -> Result<Option<fs::File>> {
    let file = fs::File::create(glib::user_runtime_dir().join("teslerkit-record.lock"))?;
    Ok(file.try_lock().is_ok().then_some(file))
}

fn recover(dir: &Path, mut done: impl FnMut(&Path) -> Result<()>) -> Result<()> {
    let Some(_lock) = lock()? else { return Ok(()) };
    gst::init()?;
    for entry in fs::read_dir(dir)?.flatten() {
        let file = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name.strip_suffix(".mkv").filter(|s| s.starts_with(PREFIX)) else { continue };
        if stem.ends_with(GIVEN_UP) {
            continue;
        }
        // Written under another name first, so a second crash leaves no half-made MP4 behind.
        let partial = dir.join(format!(".{stem}.part"));
        let target = dir.join(format!("{stem}.mp4"));
        let kept = dir.join(format!("{stem}{GIVEN_UP}.mkv"));
        if !target.exists() && pipeline::remux(&file, &partial).is_ok() {
            fs::rename(&partial, &target)?;
            fs::remove_file(&file)?;
            done(&target)?;
        } else {
            let _ = fs::remove_file(&partial);
            if !kept.exists() {
                fs::rename(&file, &kept)?;
                done(&kept)?;
            }
        }
    }
    Ok(())
}

fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Sway leaves screenshots in the folder for temporary files, always under the same name.
fn keep_screenshot(file: PathBuf, temporary: &Path, pictures: &Path) -> Result<PathBuf> {
    if !file.starts_with(temporary) || file.starts_with(pictures) {
        return Ok(file);
    }
    fs::create_dir_all(pictures)?;
    let now = glib::DateTime::now_local()?.format("%Y-%m-%d %H-%M-%S")?;
    let extension = file.extension().unwrap_or_default().to_string_lossy();
    let mut target = pictures.join(format!("Screenshot {now}.{extension}"));
    let mut number = 2;
    while target.exists() {
        target = pictures.join(format!("Screenshot {now} ({number}).{extension}"));
        number += 1;
    }
    // Not renamed, because it is often on another disk.
    fs::copy(&file, &target).with_context(|| format!("could not write {}", target.display()))?;
    let _ = fs::remove_file(&file);
    Ok(target)
}

async fn pick_on_x11(bus: &zbus::Connection) -> Result<Option<x11::Picked>> {
    let hint = "Drag over an area or click a window. Press Enter for the whole screen, Esc to cancel.";
    let shown = desktop::show(bus, "Choose what to capture", hint).await;
    let picked = tokio::task::spawn_blocking(x11::pick).await?;
    if let Some(id) = shown {
        desktop::hide(bus, id).await;
    }
    // Give the hint and the frame time to disappear from the screen.
    tokio::time::sleep(Duration::from_millis(400)).await;
    picked
}

async fn screenshot(bus: &zbus::Connection) -> Result<()> {
    // GNOME freezes the picture at once, so let the panel fade out first.
    tokio::time::sleep(Duration::from_millis(350)).await;
    let file = if teslerkit_session::is_plain_x11() {
        let Some(picked) = pick_on_x11(bus).await? else { return Ok(()) };
        gst::init()?;
        let file = std::env::temp_dir().join(format!("teslerkit-{}.png", std::process::id()));
        pipeline::save_picture(picked, &file)?;
        file
    } else {
        let Some(file) = portal::screenshot().await? else { return Ok(()) };
        file
    };
    let pictures = glib::user_special_dir(glib::UserDirectory::Pictures)
        .unwrap_or_else(|| glib::home_dir().join("Pictures"));
    let file = keep_screenshot(file, &std::env::temp_dir(), &pictures)?;
    println!("Saved {}", file.display());
    let data = fs::read(&file).with_context(|| format!("could not read {}", file.display()))?;
    desktop::add_image(bus, data).await
}

fn record(args: &Args, runtime: &tokio::runtime::Runtime, bus: &zbus::Connection) -> Result<()> {
    let output = std::path::absolute(args.output.clone().map_or_else(default_output, Ok)?)?;
    let working = output.with_extension("mkv");
    for path in [&output, &working] {
        if path.exists() {
            bail!("{} already exists", path.display());
        }
    }
    let Some(_lock) = lock()? else {
        let busy = runtime.block_on(desktop::is_recording(bus))?;
        bail!("{}", if busy { "a recording is already running" } else { "the last recording is still being saved" });
    };
    gst::init()?;
    // Before the user goes on to choose a screen.
    let encoder = pipeline::Encoder::find()?;
    let mut camera = if args.no_camera {
        None
    } else if args.fake_camera {
        Some(pipeline::FAKE_CAMERA.to_owned())
    } else if Path::new(&args.camera).exists() {
        Some(args.camera.clone())
    } else {
        bail!("no camera at {} (use --no-camera to record without one)", args.camera);
    };

    if camera.as_ref().is_some_and(|c| c != pipeline::FAKE_CAMERA && !pipeline::camera_works(c)) {
        let go_on = runtime.block_on(desktop::ask(
            bus,
            "Camera not available",
            "Another app may be using it.",
            "Record Without Camera",
        ))?;
        if !go_on {
            println!("The camera is not available. Use --no-camera to record without one.");
            return Ok(());
        }
        camera = None;
    }
    let stop = StopFlag::default();
    let screen = match args.pipewire_node {
        Some(node) => Source::PipeWire(Screen { node, fd: None, size_fd: None }),
        None if teslerkit_session::is_plain_x11() => {
            let Some(picked) = runtime.block_on(pick_on_x11(bus))? else {
                println!("Cancelled.");
                return Ok(());
            };
            x11::survive_errors();
            if let Some(window) = picked.window {
                x11::stop_when_closed(window.id, stop.clone());
            }
            Source::X11(picked)
        }
        None => {
            println!("Choose what to share in the dialog.");
            let picked = runtime.block_on(portal::pick_screen());
            // Closing the dialog is a choice, not a problem to report.
            match picked.as_ref().err().and_then(|e| e.downcast_ref()) {
                Some(ashpd::Error::Response(ResponseError::Cancelled)) => {
                    println!("Cancelled.");
                    return Ok(());
                }
                Some(ashpd::Error::Response(ResponseError::Other)) => {
                    bail!("your desktop did not share the screen")
                }
                _ => {}
            }
            let (screen, active) = picked?;
            runtime.spawn(portal::stop_when_closed(active, stop.clone()));
            Source::PipeWire(screen)
        }
    };
    let flag = stop.clone();
    ctrlc::set_handler(move || {
        // A second Ctrl+C quits even if starting or finishing is stuck.
        if flag.set() {
            std::process::exit(130);
        }
    })?;

    let pipe = pipeline::build(&Settings {
        screen,
        camera,
        bubble: Bubble { corner: args.corner, size: args.size },
        mic: !args.no_mic,
        system_audio: !args.no_system_audio,
        fps: args.fps,
        encoder,
        output: working.clone(),
    })?;
    runtime.block_on(desktop::announce(bus, stop.clone()))?;
    let indicator = runtime.spawn(tray::show(bus.clone(), stop.clone()));
    let result = run(&pipe, args.seconds.map(Duration::from_secs), &stop);
    let _ = pipe.set_state(gst::State::Null);
    indicator.abort();
    runtime.block_on(tray::hide(bus));
    runtime.block_on(desktop::withdraw(bus));

    let problem = match result {
        Ok(problem) => problem,
        Err(e) => {
            // It never got going, so there is nothing worth keeping.
            let _ = fs::remove_file(&working);
            return Err(e);
        }
    };
    let saved = if output == working {
        output
    } else {
        match pipeline::remux(&working, &output) {
            Ok(()) => {
                fs::remove_file(&working)?;
                output
            }
            Err(e) => {
                eprintln!("could not make an MP4, keeping the MKV: {e:#}");
                let _ = fs::remove_file(&output);
                working
            }
        }
    };
    println!("Saved {}", saved.display());
    if let Err(e) = runtime.block_on(desktop::add_file(bus, &saved)) {
        eprintln!("could not add it to the history: {e:#}");
    }
    match problem {
        Some(text) => bail!("recording stopped early, but was saved: {text}"),
        None => {
            let name = saved.file_name().unwrap_or_default().to_string_lossy().into_owned();
            runtime.block_on(desktop::notify(bus, "Recording saved", &name));
            Ok(())
        }
    }
}

/// Records until asked to stop. An error means nothing useful was recorded; a returned text
/// means something went wrong later and the file holds everything up to that point.
fn run(pipe: &gst::Pipeline, limit: Option<Duration>, stop: &StopFlag) -> Result<Option<String>> {
    let bus = pipe.bus().context("pipeline has no bus")?;
    if pipe.set_state(gst::State::Playing).is_err() {
        let why = bus.pop_filtered(&[gst::MessageType::Error]);
        bail!("could not start: {}", why.map_or("unknown reason".into(), |m| describe(&m)));
    }
    let started = Instant::now();
    let mut stopping: Option<Instant> = None;
    let mut problem = None;
    println!("Recording. Press Ctrl+C to stop.");
    loop {
        let wanted = stop.is_set() || limit.is_some_and(|l| started.elapsed() >= l);
        if wanted && stopping.is_none() {
            stopping = Some(Instant::now());
            pipeline::finish(pipe);
        }
        if stopping.is_some_and(|s| s.elapsed() > Duration::from_secs(15)) {
            return Ok(Some("the end of the file may be missing".into()));
        }
        let Some(msg) = bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(100),
            &[
                gst::MessageType::Eos,
                gst::MessageType::Error,
                gst::MessageType::Warning,
                gst::MessageType::Latency,
            ],
        ) else {
            continue;
        };
        match msg.view() {
            gst::MessageView::Eos(_) => return Ok(problem),
            // Without this the mixers do not know their sources are live, and a still
            // screen would stop the whole recording.
            gst::MessageView::Latency(_) => {
                let _ = pipe.recalculate_latency();
            }
            // Sharing was ended from outside; the missing screen is expected.
            gst::MessageView::Error(_) if stop.is_set() => {}
            gst::MessageView::Error(_) => {
                let text = describe(&msg);
                if started.elapsed() < Duration::from_secs(2) {
                    bail!("could not start: {text}");
                }
                // Nothing more can be written, so there is no proper end to wait for.
                if msg.src().is_some_and(|s| s.name() == "file") {
                    return Ok(Some(text));
                }
                if problem.is_none() {
                    problem = Some(text);
                    stopping.get_or_insert_with(Instant::now);
                    pipeline::finish(pipe);
                }
            }
            _ => {
                describe(&msg);
            }
        }
    }
}

/// Logs the technical details and returns what to tell the user.
fn describe(msg: &gst::Message) -> String {
    let src = msg.src().map(|s| s.name().to_string()).unwrap_or_default();
    let (error, detail) = match msg.view() {
        gst::MessageView::Error(e) => (e.error(), e.debug()),
        gst::MessageView::Warning(w) => (w.error(), w.debug()),
        _ => return src,
    };
    eprintln!("{src}: {error} ({})", detail.unwrap_or_default());
    match src.as_str() {
        "camera" => "the camera is not available, maybe another app is using it".into(),
        "file" => format!("the file could not be written: {error}"),
        _ if src.starts_with("pulsesrc") => format!("sound could not be recorded: {error}"),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_screenshots_are_kept_under_their_own_names() {
        let base = std::env::temp_dir().join(format!("teslerkit-shots-{}", std::process::id()));
        let (temporary, pictures) = (base.join("tmp"), base.join("Pictures"));
        fs::create_dir_all(&temporary).unwrap();
        let mut kept = Vec::new();
        for text in ["one", "two"] {
            fs::write(temporary.join("out.png"), text).unwrap();
            let file = keep_screenshot(temporary.join("out.png"), &temporary, &pictures).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
            kept.push(file);
        }
        assert_ne!(kept[0], kept[1]);
        assert!(!temporary.join("out.png").exists());
        // One that the desktop has already saved stays where it is.
        assert_eq!(keep_screenshot(kept[0].clone(), &temporary, &pictures).unwrap(), kept[0]);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn recovery_handles_only_our_unfinished_files() {
        gst::init().unwrap();
        let dir = std::env::temp_dir().join(format!("teslerkit-recover-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Recording broken.mkv"), b"not a video").unwrap();
        fs::write(dir.join("Holiday.mkv"), b"not ours").unwrap();
        fs::write(dir.join("Recording taken.mkv"), b"x").unwrap();
        fs::write(dir.join("Recording taken.mp4"), b"existing").unwrap();
        let mut seen = Vec::new();
        for _ in 0..2 {
            recover(&dir, |f| {
                seen.push(f.file_name().unwrap().to_string_lossy().into_owned());
                Ok(())
            })
            .unwrap();
        }
        seen.sort();
        assert_eq!(seen, ["Recording broken (unfinished).mkv", "Recording taken (unfinished).mkv"]);
        assert_eq!(fs::read(dir.join("Recording taken.mp4")).unwrap(), b"existing");
        assert!(dir.join("Holiday.mkv").exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 4);
        fs::remove_dir_all(&dir).unwrap();
    }
}
