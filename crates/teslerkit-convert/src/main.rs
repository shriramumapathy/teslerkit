//! Converts or compresses one file. Prints "progress <percent>" while working, then
//! "saved <path>" or, with --estimate, "size <bytes>".
mod confine;
mod document;
mod media;

use confine::{confine, Reach};
use anyhow::{anyhow, bail, ensure, Context, Result};
use clap::Parser;
use media::{H264, Format, Info, Kind, Level};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::symlink, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::Mutex,
};

#[derive(Parser)]
#[command(version, about = "Convert or compress a picture, video, sound file or document. The original is never changed.")]
struct Args {
    input: PathBuf,
    /// Format of the result
    #[arg(long, value_enum)]
    to: Format,
    /// Pictures: 1 to 100
    #[arg(long, default_value_t = 80, value_parser = clap::value_parser!(u8).range(1..=100))]
    quality: u8,
    /// Video, sound and PDF
    #[arg(long, value_enum, default_value = "balanced")]
    level: Level,
    /// Video: keep the result under this many megabytes
    #[arg(long, value_name = "MB", value_parser = clap::value_parser!(u32).range(1..=100_000))]
    fit: Option<u32>,
    /// Pictures and videos: longest side in pixels. Never enlarges
    #[arg(long, value_name = "PIXELS", value_parser = clap::value_parser!(u32).range(16..=20_000))]
    resize: Option<u32>,
    /// Pictures: remove location, camera and other details
    #[arg(long)]
    strip: bool,
    /// Folder for the result [default: next to the original]
    #[arg(long)]
    output_dir: Option<PathBuf>,
    /// Only print how big the result would be
    #[arg(long)]
    estimate: bool,
}

#[derive(Default)]
struct State {
    child: Option<u32>,
    cancelled: bool,
}

static STATE: Mutex<State> = Mutex::new(State { child: None, cancelled: false });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Deletes the unfinished result and helper files however the job ends.
struct Workspace {
    temp: PathBuf,
    partial: PathBuf,
    /// Pictures that belong to a Markdown file
    media: PathBuf,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.partial);
        let _ = fs::remove_dir_all(&self.temp);
        let _ = fs::remove_dir_all(&self.media);
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    let handler = ctrlc::set_handler(|| {
        let mut s = state();
        s.cancelled = true;
        if let Some(pid) = s.child {
            // Not a polite request: a stuck FFmpeg ignores those, and the result is deleted anyway.
            // The whole group, because LibreOffice starts helpers of its own.
            let _ = Command::new("kill").args(["-KILL", "--", &format!("-{pid}")]).status();
        }
    });
    let result = handler.context("could not set up cancelling").and_then(|()| run(&args));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) if state().cancelled => ExitCode::from(130),
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// The reader may be gone: the panel can close while a job goes on.
fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

fn run(args: &Args) -> Result<()> {
    let input = fs::canonicalize(&args.input)
        .with_context(|| format!("could not open {}", args.input.display()))?;
    ensure!(input.is_file(), "{} is not a file", input.display());
    let before = fs::metadata(&input)?.len();
    ensure!(before > 0, "this file is empty");

    let pid = std::process::id();
    let temp = std::env::temp_dir().join(format!("teslerkit-convert-{pid}"));
    let folder = match &args.output_dir {
        _ if args.estimate => temp.clone(),
        Some(dir) => {
            fs::create_dir_all(dir)?;
            fs::canonicalize(dir)?
        }
        // Not the canonical path: a link's own folder is where the user is looking.
        None => std::path::absolute(&args.input)?.parent().context("no folder")?.to_owned(),
    };
    let extension = args.to.extension();
    let work = Workspace {
        partial: folder.join(format!(".teslerkit-{pid}.{extension}")),
        media: folder.join(format!(".teslerkit-{pid}-media")),
        temp,
    };
    fs::create_dir(&work.temp).context("could not create a temporary folder")?;
    // Made in advance, because the tools may only write to this one file in the user's folder.
    fs::File::create_new(&work.partial).map_err(|e| explain(&e.to_string()))?;

    match args.to.kind() {
        Kind::Image => image(&input, args, &work)?,
        Kind::Document => document::convert(&input, args.to, args.level, &work)?,
        _ => media(&input, args, &work)?,
    }
    ensure!(!state().cancelled, "cancelled");
    let after = fs::metadata(&work.partial).context("nothing was written")?.len();
    ensure!(after > 0, "nothing was written");
    if args.estimate {
        say(&format!("size {after}"));
        return Ok(());
    }
    let same = args.input.extension().is_some_and(|e| args.to.is(&e.to_string_lossy()));
    if same && after >= before {
        bail!("the result would not be smaller, so nothing was saved");
    }
    let stem = args.input.file_stem().context("no file name")?.to_string_lossy().into_owned();
    let media = document::keep_media(&work, &folder, &stem)?;
    let saved = keep(&work.partial, &folder, &stem, if same { " (smaller)" } else { "" }, extension);
    if let (Err(_), Some(media)) = (&saved, media) {
        let _ = fs::remove_dir_all(media);
    }
    let saved = saved?;
    say(&format!("saved {}", saved.display()));
    Ok(())
}

/// Moves the result to a free name. Never replaces a file, even one that appears meanwhile.
fn keep(partial: &Path, folder: &Path, stem: &str, suffix: &str, extension: &str) -> Result<PathBuf> {
    for n in 1..10_000 {
        let number = if n == 1 { String::new() } else { format!(" {n}") };
        let target = folder.join(format!("{stem}{suffix}{number}.{extension}"));
        match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(_) => {
                if let Err(e) = fs::rename(partial, &target) {
                    let _ = fs::remove_file(&target);
                    return Err(e).context("could not save the result");
                }
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).context("could not save the result"),
        }
    }
    bail!("too many files with this name")
}

fn image(input: &Path, args: &Args, work: &Workspace) -> Result<()> {
    // libvips reads brackets in names as options, so only give it names without any.
    let link = work.temp.join("input");
    symlink(input, &link)?;
    let made = work.temp.join(format!("out.{}", args.to.extension()));
    let mut cmd = program("vips", work, vec![input.to_owned()])?;
    // Both also turn the picture upright.
    let task = if args.resize.is_some() { "thumbnail" } else { "autorot" };
    cmd.current_dir(&work.temp).args([task, "input"]);
    cmd.arg(format!(
        "out.{}{}",
        args.to.extension(),
        media::vips_options(args.to, args.quality, args.strip)
    ));
    if let Some(side) = args.resize.map(|s| s.to_string()) {
        cmd.args([&side, "--height", &side, "--size", "down"]);
    }
    execute(cmd, |_| None)?;
    if made != work.partial {
        fs::copy(&made, &work.partial).map_err(|e| explain(&e.to_string()))?;
    }
    Ok(())
}

fn media(input: &Path, args: &Args, work: &Workspace) -> Result<()> {
    let info = media::probe(input)?;
    let h264 = h264(args.to)?;
    let Some(limit) = args.fit.filter(|_| args.to.kind() == Kind::Video && args.to != Format::Gif)
    else {
        let options = media::ffmpeg_args(args.to, args.level, &info, args.resize, None, h264)?;
        return ffmpeg(input, options, Some(&work.partial), &info, work, (0.0, 1.0));
    };
    let limit = limit as u64 * 1_000_000;
    let seconds = info.seconds.context("the length of this video is unknown")?;
    let mut target = limit;
    let mut tallest = u32::MAX;
    for _ in 0..5 {
        let mut plan = media::budget(target, &info, seconds)?;
        plan.height = plan.height.min(tallest);
        let options = |pass| media::ffmpeg_args(args.to, args.level, &info, args.resize, Some((plan, pass)), h264);
        if args.to != Format::Webm && h264 == H264::OpenH264 {
            ffmpeg(input, options(0)?, Some(&work.partial), &info, work, (0.0, 1.0))?;
        } else {
            // The first pass only measures. It is the quicker one.
            ffmpeg(input, options(1)?, None, &info, work, (0.0, 0.35))?;
            ffmpeg(input, options(2)?, Some(&work.partial), &info, work, (0.35, 0.65))?;
        }
        let size = fs::metadata(&work.partial)?.len();
        if size <= limit {
            return Ok(());
        }
        let smaller = media::HEIGHTS.into_iter().find(|h| *h < plan.height);
        match smaller {
            // Far too big means the encoder is at its lowest quality for this picture size.
            Some(height) if size > limit / 4 * 5 => tallest = height,
            // Near misses happen now and then; aim lower by as much as it overshot.
            _ => target = (target as f64 * limit as f64 / size as f64 * 0.97) as u64,
        }
    }
    bail!("could not make this video small enough")
}

/// The H.264 encoder to use. Only MP4 and MKV need one.
fn h264(to: Format) -> Result<H264> {
    if !matches!(to, Format::Mp4 | Format::Mkv) {
        return Ok(H264::X264);
    }
    let out = Command::new("ffmpeg").args(["-hide_banner", "-encoders"]).stdin(Stdio::null()).output()?;
    H264::choose(&String::from_utf8_lossy(&out.stdout))
        .context("FFmpeg on this computer cannot make MP4 or MKV videos. WebM works")
}

/// Runs FFmpeg, reporting progress within the (start, share) of the whole job.
fn ffmpeg(
    input: &Path,
    options: Vec<String>,
    output: Option<&Path>,
    info: &Info,
    work: &Workspace,
    part: (f64, f64),
) -> Result<()> {
    let mut cmd = program("ffmpeg", work, vec![input.to_owned()])?;
    cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-progress", "pipe:1", "-i"]);
    // Two-pass statistics are written to the current folder.
    cmd.arg(media::file_arg(input)?).args(options).current_dir(&work.temp);
    match output {
        Some(path) => cmd.arg(media::file_arg(path)?),
        None => cmd.args(["-f", "null", "-"]),
    };
    let (start, share) = part;
    execute(cmd, |line| {
        let done: f64 = line.strip_prefix("out_time_us=")?.parse().ok()?;
        Some(start + share * (done / 1e6 / info.seconds?).clamp(0.0, 1.0))
    })?;
    Ok(())
}

/// Lower priority, so the desktop stays responsive during long jobs. It can read only `read` and write
/// only the result and the job's temporary folder.
fn program(name: &str, work: &Workspace, read: Vec<PathBuf>) -> Result<Command> {
    let mut cmd = Command::new("nice");
    cmd.args(["-n", "10", name]).env("TMPDIR", &work.temp);
    let own = work.temp.clone();
    let mut write = vec![work.partial.clone(), work.temp.clone()];
    write.extend(work.media.exists().then(|| work.media.clone()));
    confine(&mut cmd, &Reach { read, write, local_sockets: name == "soffice" })?;
    // Some keep small files here, and would otherwise look for the user's.
    cmd.env("XDG_RUNTIME_DIR", own);
    Ok(cmd)
}

/// Runs a tool to its end. `progress` finds out from a line of output how far it is, from 0 to 1.
/// Returns what it printed as errors, since some tools report success in spite of them.
fn execute(mut cmd: Command, mut progress: impl FnMut(&str) -> Option<f64>) -> Result<String> {
    let mut child = {
        // Held while starting, so a cancel cannot slip in between and be missed.
        let mut s = state();
        ensure!(!s.cancelled, "cancelled");
        let child = cmd.process_group(0).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        s.child = Some(child.id());
        child
    };
    let mut errors = child.stderr.take().context("no error output")?;
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = errors.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let mut last = None;
    for line in BufReader::new(child.stdout.take().context("no output")?).lines().map_while(|l| l.ok()) {
        if let Some(done) = progress(&line) {
            let percent = (done * 100.0) as u32;
            if last != Some(percent) {
                say(&format!("progress {percent}"));
                last = Some(percent);
            }
        }
    }
    let status = child.wait()?;
    state().child = None;
    let errors = errors.join().unwrap_or_default();
    ensure!(!state().cancelled, "cancelled");
    if status.success() {
        return Ok(errors);
    }
    Err(explain(&errors))
}

/// Turns tool output into something a person can act on. The details go to the log.
fn explain(details: &str) -> anyhow::Error {
    eprintln!("{}", details.trim());
    let has = |text: &str| details.contains(text);
    if has("No space left") {
        anyhow!("the disk is full")
    } else if has("Permission denied") || has("Read-only file system") {
        anyhow!("no permission to save in this folder")
    } else if has("Unable to create encoder") && has("libopenh264") {
        anyhow!(teslerkit_session::openh264_help())
    } else if has("requires a password") {
        anyhow!("this file is protected by a password")
    } else if has("No such file or directory") && has("nice:") {
        anyhow!("a needed program is missing. Reinstalling TeslerKit should fix it")
    } else {
        anyhow!("this file is damaged or not supported")
    }
}
