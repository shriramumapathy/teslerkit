//! What a file contains, and the FFmpeg and libvips arguments that turn it into something else.
use crate::confine::{confine, Reach};
use anyhow::{bail, Context, Result};
use std::{path::Path, process::Command};

#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Format {
    Png,
    Jpg,
    Webp,
    Avif,
    Mp4,
    Mkv,
    Webm,
    Gif,
    Mp3,
    Wav,
    Flac,
    Pdf,
    Docx,
    Html,
    Md,
    Epub,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Document,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
            Self::Avif => "avif",
            Self::Mp4 => "mp4",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Gif => "gif",
            Self::Mp3 => "mp3",
            Self::Wav => "wav",
            Self::Flac => "flac",
            Self::Pdf => "pdf",
            Self::Docx => "docx",
            Self::Html => "html",
            Self::Md => "md",
            Self::Epub => "epub",
        }
    }

    pub fn kind(self) -> Kind {
        match self {
            Self::Png | Self::Jpg | Self::Webp | Self::Avif => Kind::Image,
            Self::Mp4 | Self::Mkv | Self::Webm | Self::Gif => Kind::Video,
            Self::Mp3 | Self::Wav | Self::Flac => Kind::Audio,
            Self::Pdf | Self::Docx | Self::Html | Self::Md | Self::Epub => Kind::Document,
        }
    }

    /// Whether a file with this extension is already in this format.
    pub fn is(self, extension: &str) -> bool {
        let e = extension.to_ascii_lowercase();
        let other = match self {
            Self::Jpg => "jpeg",
            Self::Html => "htm",
            Self::Md => "markdown",
            _ => "",
        };
        e == self.extension() || e == other
    }
}

#[derive(Clone, Copy, Debug, PartialEq, clap::ValueEnum)]
pub enum Level {
    /// No visible loss. Streams that already fit are copied untouched
    Original,
    High,
    Balanced,
    Small,
}

#[derive(Debug, Default, Clone)]
pub struct Info {
    /// Codec of the picture
    pub video: Option<String>,
    /// Codec of the first sound track
    pub audio: Option<String>,
    pub seconds: Option<f64>,
}

/// FFmpeg would read names like "concat:a|b" as instructions; this makes it a plain file.
pub fn file_arg(path: &Path) -> Result<String> {
    Ok(format!("file:{}", path.to_str().context("the file name is not valid UTF-8")?))
}

fn ffprobe(args: &[&str], input: &Path) -> Result<String> {
    let mut cmd = Command::new("ffprobe");
    cmd.args(["-v", "error"]).args(args).arg(file_arg(input)?);
    confine(&mut cmd, &Reach { read: vec![input.to_owned()], ..Default::default() })?;
    let out = cmd.output().context("FFmpeg is not installed")?;
    if !out.status.success() {
        bail!("this file is damaged or not a video or sound file");
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn probe(path: &Path) -> Result<Info> {
    let entries = "stream=codec_type,codec_name:stream_disposition=attached_pic:format=duration";
    let text = ffprobe(&["-show_entries", entries, "-of", "compact=p=0"], path)?;
    let mut info = parse_probe(&text);
    if info.seconds.is_none() && info.video.is_some() {
        // Browsers record without writing the length, so look at the last picture instead.
        let args = ["-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0"];
        info.seconds = ffprobe(&args, path)?
            .lines()
            .filter_map(|l| l.trim_end_matches(',').parse::<f64>().ok())
            .reduce(f64::max)
            .filter(|s| *s > 0.0);
    }
    if info.video.is_none() && info.audio.is_none() {
        bail!("there is no picture or sound in this file");
    }
    Ok(info)
}

fn parse_probe(text: &str) -> Info {
    let mut info = Info::default();
    for line in text.lines() {
        let field = |name: &str| {
            line.split('|').filter_map(|p| p.split_once('=')).find(|p| p.0 == name).map(|p| p.1)
        };
        if let Some(d) = field("duration") {
            info.seconds = d.parse().ok().filter(|s: &f64| *s > 0.0);
        }
        let codec = field("codec_name").unwrap_or("unknown").to_owned();
        match field("codec_type") {
            // Album covers are stored as one-picture videos.
            Some("video") if info.video.is_none() && field("disposition:attached_pic") != Some("1") => {
                info.video = Some(codec);
            }
            Some("audio") if info.audio.is_none() => info.audio = Some(codec),
            _ => {}
        }
    }
    info
}

/// Bit rates that keep a file under a size limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    pub video_kbps: u32,
    pub audio_kbps: u32,
    /// Largest height that still looks reasonable at this rate
    pub height: u32,
}

pub const HEIGHTS: [u32; 6] = [2160, 1080, 720, 480, 360, 240];

pub fn budget(limit_bytes: u64, info: &Info, seconds: f64) -> Result<Budget> {
    // The container itself needs a little room too.
    let total = limit_bytes as f64 * 8.0 * 0.97 / seconds / 1000.0;
    let audio_kbps = match info.audio {
        None => 0,
        Some(_) if total > 1500.0 => 128,
        Some(_) if total > 400.0 => 96,
        Some(_) => 48,
    };
    let video = total - audio_kbps as f64;
    if video < 60.0 {
        let needed = (60.0 + audio_kbps as f64) * 1000.0 * seconds / 8.0 / 0.97 / 1e6;
        bail!("this video is too long to fit. Try at least {} MB", needed.ceil());
    }
    let height = match video as u32 {
        3000.. => 2160,
        1500.. => 1080,
        700.. => 720,
        300.. => 480,
        _ => 360,
    };
    Ok(Budget { video_kbps: video as u32, audio_kbps, height })
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_owned()).collect()
}

/// Keeps the shorter side at or below `side`, and both sides even, as the encoders require.
fn scale(side: u32) -> String {
    format!(
        "scale='if(gt(iw,ih),-2,trunc(min(iw,{side})/2)*2)':'if(gt(iw,ih),trunc(min(ih,{side})/2)*2,-2)'"
    )
}

/// A filter that keeps the longest side at or below `resize`.
fn longest(resize: Option<u32>) -> String {
    resize.map_or(String::new(), |r| {
        format!("scale='if(gt(iw,ih),min(iw,{r}),-2)':'if(gt(iw,ih),-2,min(ih,{r}))':flags=lanczos,")
    })
}

/// The program part that makes H.264 video. Fedora has no x264, only Cisco's OpenH264.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum H264 {
    X264,
    OpenH264,
}

impl H264 {
    /// Picks from FFmpeg's own list of what it can encode with.
    pub fn choose(encoders: &str) -> Option<Self> {
        let has = |name: &str| encoders.lines().any(|l| l.split_whitespace().nth(1) == Some(name));
        if has("libx264") {
            Some(Self::X264)
        } else {
            has("libopenh264").then_some(Self::OpenH264)
        }
    }
}

/// FFmpeg output arguments. `pass` is 1 or 2 when encoding to a size limit, or 0 if the encoder
/// cannot do it in two.
pub fn ffmpeg_args(
    format: Format,
    level: Level,
    info: &Info,
    resize: Option<u32>,
    fit: Option<(Budget, u8)>,
    h264: H264,
) -> Result<Vec<String>> {
    let mut a: Vec<String> = Vec::new();
    let mut add = |args: &[&str]| a.extend(strings(args));

    if format.kind() == Kind::Audio {
        if info.audio.is_none() {
            bail!("this video has no sound");
        }
        add(&["-map", "0:a:0"]);
        match format {
            Format::Mp3 => {
                let quality = match level {
                    Level::Original => "0",
                    Level::High => "2",
                    Level::Balanced => "4",
                    Level::Small => "7",
                };
                add(&["-c:a", "libmp3lame", "-q:a", quality]);
            }
            Format::Flac => add(&["-c:a", "flac"]),
            _ => add(&["-c:a", "pcm_s16le"]),
        }
        return Ok(a);
    }

    let video = info.video.as_ref().context("there is no picture in this file")?;
    add(&["-map", "0:V:0"]);
    if format == Format::Gif {
        let (width, fps) = match level {
            Level::Original => (960, 20),
            Level::High => (720, 15),
            Level::Balanced => (480, 12),
            Level::Small => (320, 10),
        };
        add(&[
            "-vf",
            &format!(
                "{}fps={fps},scale='min(iw,{width})':-1:flags=lanczos,split[a][b];\
                 [a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:diff_mode=rectangle",
                longest(resize)
            ),
            "-loop",
            "0",
        ]);
        return Ok(a);
    }

    let webm = format == Format::Webm;
    let fits = |codec: &str, list: &[&str]| {
        fit.is_none() && level == Level::Original && (format == Format::Mkv || list.contains(&codec))
    };
    let copy_video = resize.is_none()
        && fits(video, if webm { &["vp8", "vp9", "av1"] } else { &["h264", "hevc", "av1"] });
    if copy_video {
        add(&["-c:v", "copy"]);
        if format == Format::Mp4 && video == "hevc" {
            add(&["-tag:v", "hvc1"]);
        }
    } else {
        let side = fit.map_or(u32::MAX / 4, |f| f.0.height);
        // Both passes must drop and repeat the same frames. If they disagree, FFmpeg 6.1 hangs.
        add(&["-vf", &(longest(resize) + &scale(side)), "-pix_fmt", "yuv420p", "-fps_mode", "vfr"]);
        if webm {
            add(&["-c:v", "libvpx-vp9", "-row-mt", "1", "-deadline", "good", "-cpu-used", "4"]);
        } else if h264 == H264::X264 {
            add(&["-c:v", "libx264", "-preset", "medium"]);
        } else {
            add(&["-c:v", "libopenh264", "-g", "250"]);
        }
        match fit {
            Some((b, 0)) => {
                let rate = format!("{}k", b.video_kbps);
                add(&["-rc_mode", "bitrate", "-b:v", &rate, "-maxrate", &rate, "-allow_skip_frames", "1"])
            }
            Some((b, pass)) => {
                add(&["-b:v", &format!("{}k", b.video_kbps), "-pass", &pass.to_string()])
            }
            None if !webm && h264 == H264::OpenH264 => {
                let quality = match level {
                    Level::Original => "18",
                    Level::High => "22",
                    Level::Balanced => "27",
                    Level::Small => "32",
                };
                // It only respects a fixed quality in this mode, and only with room to spare.
                add(&["-rc_mode", "quality", "-b:v", "100M", "-qmin", quality, "-qmax", quality]);
            }
            None => {
                let crf = match (webm, level) {
                    (false, Level::Original) => "17",
                    (false, Level::High) => "21",
                    (false, Level::Balanced) => "26",
                    (false, Level::Small) => "31",
                    (true, Level::Original) => "20",
                    (true, Level::High) => "28",
                    (true, Level::Balanced) => "35",
                    (true, Level::Small) => "43",
                };
                add(&["-crf", crf]);
                if webm {
                    add(&["-b:v", "0"]);
                }
            }
        }
    }

    if fit.is_some_and(|f| f.1 == 1) {
        add(&["-an"]);
        return Ok(a);
    }
    if let Some(codec) = &info.audio {
        add(&["-map", "0:a:0"]);
        if fits(codec, if webm { &["opus", "vorbis"] } else { &["aac", "mp3"] }) {
            add(&["-c:a", "copy"]);
        } else {
            let kbps = fit.map_or(if level == Level::Small { 96 } else { 160 }, |f| f.0.audio_kbps);
            let codec = if webm { "libopus" } else { "aac" };
            // Opus only knows some channel layouts; stereo always works.
            add(&["-c:a", codec, "-ac", "2", "-b:a", &format!("{kbps}k")]);
        }
    }
    if format == Format::Mp4 {
        add(&["-movflags", "+faststart"]);
    }
    Ok(a)
}

/// libvips takes its options in brackets behind the output name.
pub fn vips_options(format: Format, quality: u8, strip: bool) -> String {
    let mut options = match format {
        // Below 100, PNG drops to 256 colours, which is what the PNG-shrinking websites do.
        Format::Png if quality < 100 => format!("compression=9,palette,Q={quality}"),
        Format::Png => "compression=9".into(),
        // JPG has no transparency, so put the picture on white instead of black.
        Format::Jpg => format!("Q={quality},optimize-coding,background=255"),
        Format::Avif => format!("Q={quality},effort=3"),
        _ => format!("Q={quality}"),
    };
    if strip {
        // The colour profile stays, or the colours would change.
        options.push_str(",keep=icc");
    }
    format!("[{options}]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_streams_and_ignores_album_covers() {
        let i = parse_probe(
            "codec_name=mp3|codec_type=audio|disposition:attached_pic=0\n\
             codec_name=mjpeg|codec_type=video|disposition:attached_pic=1\n\
             duration=12.5\n",
        );
        assert!(i.video.is_none());
        assert_eq!((i.audio.as_deref(), i.seconds), (Some("mp3"), Some(12.5)));
        assert_eq!(parse_probe("duration=N/A\n").seconds, None);
    }

    fn info(video: &str, audio: Option<&str>) -> Info {
        Info {
            video: Some(video.into()),
            audio: audio.map(Into::into),
            seconds: Some(60.0),
        }
    }

    #[test]
    fn copies_streams_only_when_they_fit() {
        let args = |f, l, i: &Info| ffmpeg_args(f, l, i, None, None, H264::X264).unwrap().join(" ");
        let phone = info("h264", Some("aac"));
        assert!(args(Format::Mp4, Level::Original, &phone).contains("-c:v copy"));
        assert!(args(Format::Mp4, Level::Balanced, &phone).contains("libx264"));
        assert!(args(Format::Webm, Level::Original, &phone).contains("vp9"));
        let mixed = args(Format::Mp4, Level::Original, &info("h264", Some("opus")));
        assert!(mixed.contains("-c:v copy") && mixed.contains("-c:a aac"), "{mixed}");
    }

    #[test]
    fn works_with_either_encoder() {
        let line = |name: &str| format!(" V....D {name}   something (codec h264)\n");
        let both = line("libopenh264") + &line("libx264");
        assert_eq!(H264::choose(&both), Some(H264::X264));
        assert_eq!(H264::choose(&line("libopenh264")), Some(H264::OpenH264));
        assert_eq!(H264::choose(&line("libx264rgb")), None);
        let i = info("h264", Some("aac"));
        let plan = budget(10_000_000, &i, 60.0).unwrap();
        let args = |fit| ffmpeg_args(Format::Mp4, Level::Small, &i, None, fit, H264::OpenH264).unwrap().join(" ");
        assert!(args(Some((plan, 0))).contains("-b:v") && !args(Some((plan, 0))).contains("-pass"));
        assert!(!args(None).contains("-crf"));
    }

    #[test]
    fn budget_stays_under_the_limit_or_says_what_would_fit() {
        let i = info("h264", Some("aac"));
        let b = budget(10_000_000, &i, 60.0).unwrap();
        assert!((b.video_kbps + b.audio_kbps) as f64 * 1000.0 / 8.0 * 60.0 < 10_000_000.0);
        let e = budget(1_000_000, &i, 3600.0).unwrap_err().to_string();
        assert!(e.contains("MB"), "{e}");
    }
}
