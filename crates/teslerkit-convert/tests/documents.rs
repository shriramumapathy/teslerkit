//! Runs the real program on real documents. Needs LibreOffice, Pandoc, Ghostscript and poppler.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("teslerkit-doc-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path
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

fn command(input: &Path, args: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_teslerkit-convert"));
    cmd.arg(input).args(args.split_whitespace());
    cmd
}

fn saved(out: &Output) -> PathBuf {
    let text = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    text.lines().last().and_then(|l| l.strip_prefix("saved ")).unwrap_or_else(|| panic!("{errors}")).into()
}

fn convert(input: &Path, args: &str) -> PathBuf {
    saved(&command(input, args).output().unwrap())
}

fn error(input: &Path, args: &str) -> String {
    let out = command(input, args).output().unwrap();
    assert!(!out.status.success());
    String::from_utf8(out.stderr).unwrap().lines().last().unwrap().to_owned()
}

fn run(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{program}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn pdf_text(path: &Path) -> String {
    run("pdftotext", &[path.to_str().unwrap(), "-"])
}

fn picture(path: &Path, filter: &str) {
    run("ffmpeg", &["-v", "error", "-f", "lavfi", "-i", filter, "-frames:v", "1", "-update", "1", path.to_str().unwrap()]);
}

const TEXT: &str = "# Résumé\n\nHello **world**.\n\n![Dot](dot.png)\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";

#[test]
fn text_documents() {
    let dir = Dir::new("text");
    picture(&dir.0.join("dot.png"), "color=red:size=60x60");
    let md = dir.write("My: notes [1] 100%.md", TEXT);
    let docx = convert(&md, "--to docx");
    let html = convert(&md, "--to html");
    let page = fs::read_to_string(&html).unwrap();
    assert!(page.contains("Résumé") && page.contains("<table") && page.contains("data:image/png"));
    let epub = convert(&md, "--to epub");
    for (file, to) in [(&docx, "html"), (&docx, "epub"), (&html, "docx"), (&epub, "docx"), (&epub, "html")] {
        convert(file, &format!("--to {to}"));
    }
    for file in [&md, &docx, &html, &epub] {
        let text = pdf_text(&convert(file, "--to pdf"));
        assert!(text.contains("Résumé") && text.contains("Hello world"), "{file:?}: {text}");
    }
    assert!(error(&md, "--to md").contains("already has that format"));
    assert_eq!(fs::read_to_string(&md).unwrap(), TEXT);
    assert!(!dir.names().iter().any(|n| n.starts_with('.')), "{:?}", dir.names());
}

#[test]
fn markdown_keeps_its_pictures() {
    let dir = Dir::new("pictures");
    picture(&dir.0.join("dot.png"), "color=red:size=60x60");
    let docx = convert(&dir.write("In.md", TEXT), "--to docx");
    let named = dir.0.join("My report (final).docx");
    fs::rename(docx, &named).unwrap();
    for expected in ["My-report--final--pictures", "My-report--final--pictures-2"] {
        let text = fs::read_to_string(convert(&named, "--to md")).unwrap();
        let start = text.find(expected).unwrap_or_else(|| panic!("{text}"));
        let link: String = text[start..].chars().take_while(|c| !"\")> ".contains(*c)).collect();
        assert!(dir.0.join(&link).is_file(), "{link}");
    }
    assert!(!dir.names().iter().any(|n| n.starts_with('.')), "{:?}", dir.names());
}

/// A document from a stranger must not carry the user's own files into the result.
#[test]
fn cannot_reach_other_files() {
    let dir = Dir::new("reach");
    fs::create_dir(dir.0.join("mail")).unwrap();
    let secret = dir.write("secret.svg", "<svg xmlns='http://www.w3.org/2000/svg'><!--TOPSECRET--></svg>");
    let page = format!("<p>Hello</p><img src='../secret.svg'><img src='{}'>", secret.display());
    let page = dir.write("mail/page.html", page);
    let result = Command::new(env!("CARGO_BIN_EXE_teslerkit-convert")).arg(&page).args(["--to", "epub"]).output();
    // Either it refuses, or the picture is missing. Never the contents.
    if result.unwrap().status.success() {
        let book = dir.0.join("mail/page.epub");
        let all = run("unzip", &["-p", book.to_str().unwrap()]);
        assert!(all.contains("Hello") && !all.contains("TOPSECRET"), "{all}");
    }

    // The same for a page lying in the home folder itself.
    fs::create_dir(dir.0.join("home")).unwrap();
    fs::create_dir(dir.0.join("home/.keys")).unwrap();
    dir.write("home/.keys/id.svg", "<svg xmlns='http://www.w3.org/2000/svg'><!--TOPSECRET--></svg>");
    dir.write("home/near.svg", "<svg xmlns='http://www.w3.org/2000/svg'><!--NEARBY--></svg>");
    let good = dir.write("home/good.html", "<p>Hello</p><img src='near.svg'>");
    let bad = dir.write("home/bad.html", "<p>Hello</p><img src='.keys/id.svg'>");
    for (page, name) in [(good, "good"), (bad, "bad")] {
        let mut cmd = command(&page, "--to epub");
        let done = cmd.env("HOME", dir.0.join("home")).output().unwrap().status.success();
        let book = dir.0.join(format!("home/{name}.epub"));
        let all = if done { run("unzip", &["-p", book.to_str().unwrap()]) } else { String::new() };
        assert!(!all.contains("TOPSECRET"));
        assert_eq!(all.contains("NEARBY"), name == "good");
    }
}

#[test]
fn office_files_become_pdf() {
    let dir = Dir::new("office");
    let csv = dir.write("Table.csv", "name,amount\nTea,3\n");
    assert!(pdf_text(&convert(&csv, "--to pdf")).contains("Tea"));
    // LibreOffice makes the other test files itself.
    let profile = format!("-env:UserInstallation=file://{}/p", dir.0.display());
    for (from, to) in [("Table.csv", "xlsx"), ("Table.csv", "xls"), ("Table.csv", "ods")] {
        let (from, out) = (dir.0.join(from), dir.0.to_str().unwrap());
        run("soffice", &[&profile, "--headless", "--convert-to", to, "--outdir", out, from.to_str().unwrap()]);
        assert!(pdf_text(&convert(&dir.0.join(format!("Table.{to}")), "--to pdf")).contains("Tea"), "{to}");
    }
    let slides = dir.write("Talk.md", "# First slide\n\nHello slides\n");
    let pptx = dir.0.join("Talk.pptx");
    run("pandoc", &[slides.to_str().unwrap(), "-o", pptx.to_str().unwrap()]);
    assert!(pdf_text(&convert(&pptx, "--to pdf")).contains("Hello slides"));
}

#[test]
fn makes_pdfs_smaller() {
    let dir = Dir::new("pdf");
    let photo = dir.0.join("dot.png");
    picture(&photo, "mandelbrot=size=2400x1800");
    let text = "Words stay words\n\n![x](dot.png)\n".repeat(3);
    let pdf = convert(&dir.write("a.md", text), "--to pdf");
    let before = fs::metadata(&pdf).unwrap().len();
    let out = command(&pdf, "--to pdf --level small").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("progress "));
    let small = saved(&out);
    let after = fs::metadata(&small).unwrap().len();
    assert!(after * 2 < before, "{before} -> {after}");
    assert!(pdf_text(&small).contains("Words stay words"));
    assert!(small.ends_with("a (smaller).pdf"));
}

#[test]
fn never_goes_online() {
    let dir = Dir::new("offline");
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/spy.png", server.local_addr().unwrap());
    let visits = Arc::new(AtomicUsize::new(0));
    let count = visits.clone();
    // Hangs up at once, so that a tool that does connect fails the test instead of waiting.
    std::thread::spawn(move || {
        for _ in server.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    let md = dir.write("a.md", format!("Hello\n\n![x]({url})\n"));
    let html = dir.write("b.html", format!("<p>Hello</p><img src='{url}'>"));
    // An Office file whose picture is only a link.
    let fodt = format!(
        "<?xml version='1.0'?><office:document xmlns:office='urn:oasis:names:tc:opendocument:xmlns:office:1.0' \
         xmlns:text='urn:oasis:names:tc:opendocument:xmlns:text:1.0' xmlns:draw='urn:oasis:names:tc:opendocument:xmlns:drawing:1.0' \
         xmlns:svg='urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0' xmlns:xlink='http://www.w3.org/1999/xlink' \
         office:version='1.2' office:mimetype='application/vnd.oasis.opendocument.text'><office:body><office:text>\
         <text:p>Hello<draw:frame svg:width='5cm' svg:height='5cm'><draw:image xlink:href='{url}' xlink:type='simple'/>\
         </draw:frame></text:p></office:text></office:body></office:document>"
    );
    let odt = dir.write("c.odt", fodt);
    for (file, to) in [(&md, "docx"), (&md, "html"), (&md, "pdf"), (&html, "epub"), (&html, "pdf"), (&odt, "pdf")] {
        let out = command(file, &format!("--to {to}")).output().unwrap();
        assert!(out.status.success(), "{file:?} {to}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(visits.load(Ordering::SeqCst), 0, "{file:?} to {to} went online");
    }
}

#[test]
fn failures_are_clear_and_leave_nothing() {
    let dir = Dir::new("bad");
    let bad = dir.write("bad.pdf", "not a pdf");
    let docx = dir.write("bad.docx", [0x50, 0x4b, 3, 4, 0, 0, 1, 2, 3]);
    assert!(error(&bad, "--to pdf").contains("damaged"));
    assert!(error(&bad, "--to docx").contains("only be made smaller"));
    assert!(error(&docx, "--to md").contains("damaged"));
    let zip = dir.write("a.zip", "x");
    assert!(error(&zip, "--to pdf").contains("cannot be turned into PDF"));
    let md = dir.write("a.md", "Hello");
    run("pandoc", &[md.to_str().unwrap(), "-o", dir.0.join("ok.docx").to_str().unwrap()]);
    let plain = convert(&dir.0.join("ok.docx"), "--to pdf");
    let locked = dir.0.join("locked.pdf");
    run("gs", &["-q", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite", "-sOwnerPassword=a", "-sUserPassword=b",
        "-dEncryptionR=3", "-dKeyLength=128", "-o", locked.to_str().unwrap(), plain.to_str().unwrap()]);
    let text = error(&locked, "--to pdf");
    assert!(text.contains("password"), "{text}");
    // Without the tool, say which one to install.
    let real = std::env::temp_dir().join(format!("teslerkit-path-{}", std::process::id()));
    fs::create_dir_all(&real).unwrap();
    let out = command(&md, "--to docx").env("PATH", &real).output().unwrap();
    let _ = fs::remove_dir(&real);
    assert!(String::from_utf8_lossy(&out.stderr).contains("sudo apt install pandoc"));
    assert!(!dir.names().iter().any(|n| n.starts_with('.')), "{:?}", dir.names());
}

#[test]
fn cancelling_stops_libreoffice_too() {
    let dir = Dir::new("cancel");
    let rows: String = (0..200_000).map(|n| format!("{n},some words here,{n}\n")).collect();
    let csv = dir.write("big.csv", rows);
    let mut child = command(&csv, "--to pdf").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let mark = format!("teslerkit-convert-{}", child.id());
    let running = || Command::new("pgrep").args(["-f", &format!("soffice.bin.*{mark}")]).output().unwrap().status.success();
    let start = Instant::now();
    while !running() {
        assert!(start.elapsed() < Duration::from_secs(20), "LibreOffice did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Command::new("kill").arg(child.id().to_string()).status().unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(130));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!running(), "LibreOffice is still running");
    assert_eq!(dir.names(), ["big.csv"]);
    assert!(!std::env::temp_dir().join(mark).exists());
}
