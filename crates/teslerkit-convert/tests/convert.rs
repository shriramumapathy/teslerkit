//! Runs the real program on real files. Needs ffmpeg and libvips-tools.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("teslerkit-it-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn make(path: &Path, args: &str) {
    let ok = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args.split_whitespace())
        .arg(path)
        .status()
        .unwrap();
    assert!(ok.success());
}

const CLIP: &str = "-f lavfi -i testsrc2=size=321x241:rate=25:duration=2 -f lavfi -i sine=duration=2 \
                    -pix_fmt yuv444p -c:v libx264 -preset ultrafast -c:a aac";

fn convert(input: &Path, args: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_teslerkit-convert"))
        .arg(input)
        .args(args.split_whitespace())
        .output()
        .unwrap()
}

fn saved(out: &Output) -> PathBuf {
    let text = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    text.lines().last().and_then(|l| l.strip_prefix("saved ")).unwrap_or_else(|| panic!("{errors}")).into()
}

fn probe(path: &Path) -> String {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=codec_name,width,height,pix_fmt", "-of", "csv=p=0"])
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{path:?}");
    String::from_utf8(out.stdout).unwrap().replace('\n', " ")
}

#[test]
fn every_picture_format() {
    let d = Dir::new("images");
    // Brackets, spaces and a leading dash all mean something to the tools underneath.
    let png = d.0.join("-a [Q=1] é.png");
    make(&png, "-f lavfi -i testsrc2=size=320x200:duration=1 -frames:v 1 -update 1");
    let original = fs::read(&png).unwrap();
    for to in ["jpg", "webp", "avif", "png"] {
        let out = saved(&convert(&png, &format!("--to {to} --quality 60")));
        assert!(out.to_string_lossy().ends_with(to), "{out:?}");
        assert!(out != png && probe(&out).contains("320,200"), "{out:?} {}", probe(&out));
    }
    assert_eq!(fs::read(&png).unwrap(), original);
    assert_eq!(d.names().len(), 5, "{:?}", d.names());
    // The same again gets a new name instead of replacing the first result.
    assert!(saved(&convert(&png, "--to jpg")).to_string_lossy().ends_with(" 2.jpg"));
}

#[test]
fn heic_and_transparency() {
    let d = Dir::new("heic");
    let png = d.0.join("clear.png");
    make(&png, "-f lavfi -i color=red@0.0:size=64x64,format=rgba -frames:v 1 -update 1");
    let jpg = saved(&convert(&png, "--to jpg"));
    let pixel = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(&jpg)
        .args(["-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .output()
        .unwrap();
    assert!(pixel.stdout[0] > 250 && pixel.stdout[1] > 250, "transparent became {:?}", &pixel.stdout[..3]);
    let heic = d.0.join("phone.heic");
    if Command::new("heif-enc").arg(&jpg).arg("-o").arg(&heic).output().is_ok_and(|o| o.status.success()) {
        assert!(probe(&saved(&convert(&heic, "--to jpg"))).contains("64,64"));
    }
}

#[test]
fn estimate_leaves_nothing_behind() {
    let d = Dir::new("estimate");
    let png = d.0.join("a.png");
    make(&png, "-f lavfi -i testsrc2=size=320x200:duration=1 -frames:v 1 -update 1");
    let out = convert(&png, "--to webp --estimate");
    let text = String::from_utf8(out.stdout).unwrap();
    let size: u64 = text.trim().strip_prefix("size ").unwrap().parse().unwrap();
    assert_eq!(d.names(), ["a.png"]);
    assert_eq!(fs::metadata(saved(&convert(&png, "--to webp"))).unwrap().len(), size);
}

#[test]
fn every_video_and_sound_format() {
    let d = Dir::new("video");
    let mkv = d.0.join("concat:%d|1.mkv");
    make(Path::new(&format!("file:{}", mkv.display())), CLIP);
    for (to, codecs) in [
        ("mp4", ["h264", "aac"]),
        ("webm", ["vp9", "opus"]),
        ("mkv", ["h264", "aac"]),
        ("gif", ["gif", ""]),
        ("mp3", ["mp3", ""]),
        ("wav", ["pcm_s16le", ""]),
        ("flac", ["flac", ""]),
    ] {
        let out = convert(&mkv, &format!("--to {to} --level small"));
        assert!(String::from_utf8_lossy(&out.stdout).contains("progress "), "{to}");
        let file = saved(&out);
        let found = probe(Path::new(&format!("file:{}", file.display())));
        assert!(codecs.iter().all(|c| found.contains(c)), "{to}: {found}");
        if to == "mp4" {
            // Odd sizes and 4:4:4 colour do not play in most places.
            assert!(found.contains("320,240,yuv420p") || found.contains("322,240,yuv420p"), "{found}");
        }
    }
    let flac = d.0.join("concat:%d|1.flac");
    let mp3 = saved(&convert(&flac, "--to mp3"));
    assert!(probe(Path::new(&format!("file:{}", mp3.display()))).contains("mp3"));
}

#[test]
fn fits_under_the_limit() {
    let d = Dir::new("fit");
    // Moving noise is the worst case for an encoder.
    for (to, noise, limit) in [("mp4", 40, 2u64), ("webm", 12, 1)] {
        let clip = d.0.join(format!("{noise}.mkv"));
        make(
            &clip,
            &format!(
                "-f lavfi -i testsrc2=size=854x480:rate=30:duration=8,noise=alls={noise}:allf=t -f lavfi \
                 -i sine=duration=8 -c:v libx264 -preset ultrafast -crf 16 -pix_fmt yuv420p -c:a aac"
            ),
        );
        let limit_bytes = limit * 1_000_000;
        assert!(fs::metadata(&clip).unwrap().len() > 2 * limit_bytes);
        let out = saved(&convert(&clip, &format!("--to {to} --fit {limit}")));
        let size = fs::metadata(&out).unwrap().len();
        assert!(size <= limit_bytes && size > limit_bytes * 6 / 10, "{to}: {size}");
    }
}

#[test]
fn failures_are_clear_and_leave_nothing() {
    let d = Dir::new("bad");
    let bad = d.0.join("bad.mp4");
    fs::write(&bad, b"this is not a video").unwrap();
    let silent = d.0.join("silent.mp4");
    make(&silent, "-f lavfi -i testsrc2=size=64x64:duration=1 -pix_fmt yuv420p");
    let small = d.0.join("small.jpg");
    make(&small, "-f lavfi -i testsrc2=size=64x64:duration=1 -frames:v 1 -update 1 -q:v 31");
    let before = d.names();
    for (file, args, expect) in [
        (&bad, "--to webm", "damaged"),
        (&bad, "--to jpg", "damaged"),
        (&silent, "--to mp3", "no sound"),
        (&small, "--to jpg --quality 100", "would not be smaller"),
        (&d.0.join("missing.mp4"), "--to gif", "could not open"),
    ] {
        let out = convert(file, args);
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && text.contains(expect), "{args}: {text}");
    }
    assert_eq!(d.names(), before);
}

#[test]
fn cancelling_leaves_nothing() {
    let d = Dir::new("cancel");
    let mp4 = d.0.join("long.mp4");
    make(&mp4, "-f lavfi -i testsrc2=size=1280x720:rate=30:duration=60 -c:v libx264 -preset ultrafast -pix_fmt yuv420p");
    let mut job = Command::new(env!("CARGO_BIN_EXE_teslerkit-convert"))
        .arg(&mp4)
        .args(["--to", "webm"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(d.names().len(), 2, "it should be working by now");
    Command::new("kill").arg(job.id().to_string()).status().unwrap();
    assert_eq!(job.wait().unwrap().code(), Some(130));
    assert_eq!(d.names(), ["long.mp4"]);
    assert!(!std::env::temp_dir().join(format!("teslerkit-convert-{}", job.id())).exists());
}

#[test]
fn resizing_keeps_the_shape_and_never_enlarges() {
    let dir = Dir::new("resize");
    let (wide, tall) = (dir.0.join("wide.png"), dir.0.join("tall.png"));
    make(&wide, "-f lavfi -i testsrc2=size=1200x600 -frames:v 1 -update 1");
    make(&tall, "-f lavfi -i testsrc2=size=300x900 -frames:v 1 -update 1");
    let size = |file: &Path, args: &str| probe(&saved(&convert(file, args)));
    assert!(size(&wide, "--to webp --resize 400").contains(",400,200,"));
    assert!(size(&tall, "--to jpg --resize 300").contains(",100,300,"));
    assert!(size(&tall, "--to jpg --resize 5000").contains(",300,900,"));
    let clip = dir.0.join("clip.mp4");
    make(&clip, CLIP);
    // "original" would otherwise copy the video untouched.
    assert!(size(&clip, "--to mkv --level original --resize 160").contains("h264,160,120,"));
    assert!(size(&clip, "--to webm --resize 160 --fit 1").contains("vp9,160,120,"));
    assert!(size(&clip, "--to gif --resize 160").contains("gif,160,"));
    assert!(size(&clip, "--to mp4 --resize 4000").contains("h264,320,240,"));
}
