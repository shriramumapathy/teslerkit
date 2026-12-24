//! Documents. The tools for them are large, so they are optional and looked up when needed:
//! LibreOffice for Office files, Pandoc for text documents, Ghostscript for smaller PDFs.
use crate::{
    confine, execute, explain,
    media::{Format, Level},
    program, Workspace,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::Command,
};

/// Nothing listens here, so tools that would fetch linked pictures from the web cannot.
const NOWHERE: &str = "http://127.0.0.1:9";

const OFFICE: &[&str] = &[
    "doc", "docx", "odt", "rtf", "txt", "xls", "xlsx", "ods", "csv", "ppt", "pptx", "odp",
];

/// Pandoc's name for a file type it can read.
fn reader(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "md" | "markdown" => "gfm+tex_math_dollars+footnotes+yaml_metadata_block",
        "html" | "htm" => "html",
        "docx" => "docx",
        "odt" => "odt",
        "epub" => "epub",
        "rtf" => "rtf",
        _ => return None,
    })
}

pub fn convert(input: &Path, to: Format, level: Level, work: &Workspace) -> Result<()> {
    let extension = input.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match (extension.as_str(), to) {
        ("pdf", Format::Pdf) => shrink_pdf(input, level, work),
        ("pdf", _) => bail!("a PDF can only be made smaller, not turned into another format"),
        (e, to) if to.is(e) => bail!("this file already has that format"),
        (e, Format::Pdf) if OFFICE.contains(&e) => office_to_pdf(input, e, work),
        (e, Format::Pdf) if reader(e).is_some() => {
            let step = work.temp.join("step.docx");
            pandoc(input, e, Format::Docx, &step, work)?;
            office_to_pdf(&step, "docx", work)
        }
        (e, to) if reader(e).is_some() => pandoc(input, e, to, &work.partial, work),
        _ => bail!("this type cannot be turned into {}", to.extension().to_uppercase()),
    }
}

fn need(command: &str, name: &str, package: &str) -> Result<()> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).any(|d| d.join(command).is_file());
    ensure!(found, "this needs {name}. Install it with: {}", teslerkit_session::install_command(package));
    Ok(())
}

fn offline(cmd: &mut Command) {
    for name in ["http_proxy", "https_proxy", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "all_proxy"] {
        cmd.env(name, NOWHERE);
    }
    cmd.env_remove("no_proxy").env_remove("NO_PROXY");
}

fn shrink_pdf(input: &Path, level: Level, work: &Workspace) -> Result<()> {
    need("gs", "Ghostscript", "ghostscript")?;
    // Ghostscript reads percent signs in names as page numbers, so use plain names.
    symlink(input, work.temp.join("input.pdf"))?;
    let mut cmd = program("gs", work, vec![input.to_owned()])?;
    cmd.current_dir(&work.temp).args(["-dSAFER", "-dBATCH", "-dNOPAUSE", "-sDEVICE=pdfwrite"]);
    cmd.arg("-dCompatibilityLevel=1.7");
    match level {
        Level::Original => cmd.args([
            "-dDownsampleColorImages=false",
            "-dDownsampleGrayImages=false",
            "-dDownsampleMonoImages=false",
            "-dAutoFilterColorImages=false",
            "-dAutoFilterGrayImages=false",
            "-dColorImageFilter=/FlateEncode",
            "-dGrayImageFilter=/FlateEncode",
            "-dPassThroughJPEGImages=true",
        ]),
        Level::High => cmd.arg("-dPDFSETTINGS=/printer"),
        Level::Balanced => cmd.arg("-dPDFSETTINGS=/ebook"),
        Level::Small => cmd.arg("-dPDFSETTINGS=/screen"),
    };
    cmd.args(["-sOutputFile=out.pdf", "input.pdf"]);
    let (mut pages, mut page) = (0.0, 0.0);
    let mut doubtful = false;
    let errors = execute(cmd, |line| {
        doubtful |= line.contains("Output may be incorrect");
        if let Some(n) = line.strip_prefix("Processing pages 1 through ") {
            pages = n.trim_end_matches('.').parse().unwrap_or(0.0);
        }
        page = line.strip_prefix("Page ")?.parse().ok()?;
        (pages > 0.0).then(|| (page - 1.0) / pages)
    })?;
    // Ghostscript reports success even when it wrote an empty or incomplete file.
    let locked = errors.contains("requires a password");
    doubtful |= errors.contains("Output may be incorrect");
    ensure!(!locked, "this file is protected by a password");
    ensure!(!doubtful && pages > 0.0 && page == pages, "this file is damaged or not supported");
    take(&work.temp.join("out.pdf"), &work.partial)
}

/// A private profile lets this run while the user has LibreOffice open, and keeps macros and
/// linked content off whatever the user's own settings are.
const PROFILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="DisableMacrosExecution" oor:op="fuse"><value>true</value></prop></item>
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="DisableActiveContent" oor:op="fuse"><value>true</value></prop></item>
<item oor:path="/org.openoffice.Office.Common/Security/Scripting"><prop oor:name="BlockUntrustedRefererLinks" oor:op="fuse"><value>true</value></prop></item>
<item oor:path="/org.openoffice.Inet/Settings"><prop oor:name="ooInetProxyType" oor:op="fuse"><value>2</value></prop></item>
<item oor:path="/org.openoffice.Inet/Settings"><prop oor:name="ooInetHTTPProxyName" oor:op="fuse"><value>127.0.0.1</value></prop></item>
<item oor:path="/org.openoffice.Inet/Settings"><prop oor:name="ooInetHTTPProxyPort" oor:op="fuse"><value>9</value></prop></item>
<item oor:path="/org.openoffice.Inet/Settings"><prop oor:name="ooInetHTTPSProxyName" oor:op="fuse"><value>127.0.0.1</value></prop></item>
<item oor:path="/org.openoffice.Inet/Settings"><prop oor:name="ooInetHTTPSProxyPort" oor:op="fuse"><value>9</value></prop></item>
</oor:items>
"#;

fn office_to_pdf(input: &Path, extension: &str, work: &Workspace) -> Result<()> {
    need("soffice", "LibreOffice", "libreoffice")?;
    let user = work.temp.join("profile/user");
    fs::create_dir_all(&user)?;
    fs::write(user.join("registrymodifications.xcu"), PROFILE)?;
    symlink(input, work.temp.join(format!("input.{extension}")))?;
    let profile = work.temp.join("profile");
    let run = || {
        let mut cmd = program("soffice", work, vec![input.to_owned()])?;
        offline(&mut cmd);
        cmd.current_dir(&work.temp)
            .arg(format!("-env:UserInstallation=file://{}", profile.display()))
            .args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir", "."])
            .arg(format!("input.{extension}"));
        let done = execute(cmd, |_| None);
        confine::tidy_sockets();
        done
    };
    // With a new profile it wants to restart once, which fails while its old socket is in the way.
    run().or_else(|_| run())?;
    // LibreOffice reports success even when it could not open the file.
    let made = work.temp.join("input.pdf");
    ensure!(made.exists(), "this file is damaged, protected by a password or not supported");
    take(&made, &work.partial)
}

fn pandoc(input: &Path, extension: &str, to: Format, output: &Path, work: &Workspace) -> Result<()> {
    need("pandoc", "Pandoc", "pandoc")?;
    let from = reader(extension).context("this type cannot be read")?;
    let folder = work.partial.parent().context("no folder")?;
    let title = input.file_stem().unwrap_or_default().to_string_lossy().replace(['\n', '\r'], " ");
    if to == Format::Md {
        fs::create_dir(&work.media)?;
    }
    let mut read = vec![input.to_owned()];
    read.extend(confine::surroundings(input));
    let mut cmd = program("pandoc", work, read)?;
    offline(&mut cmd);
    cmd.current_dir(folder).args(["--standalone", "--from", from]);
    let mut beside = std::ffi::OsString::from("--resource-path=");
    beside.push(input.parent().context("no folder")?);
    cmd.arg(beside);
    match to {
        Format::Html => {
            cmd.args(["--to", "html5", "--embed-resources", "--variable"]);
            cmd.arg(format!("pagetitle={title}"));
        }
        Format::Epub => {
            // Used only if the document does not name its own title.
            let file = work.temp.join("title.yaml");
            fs::write(&file, format!("title: '{}'\n", title.replace('\'', "''")))?;
            cmd.args(["--to", "epub3", "--metadata-file"]).arg(file);
        }
        Format::Md => {
            // Markdown cannot hold pictures, so they go in a folder that is renamed at the end.
            let media = work.media.file_name().context("no folder")?.to_string_lossy().into_owned();
            cmd.args(["--to", "gfm", "--wrap=none"]).arg(format!("--extract-media={media}"));
        }
        _ => {
            cmd.args(["--to", "docx"]);
        }
    }
    cmd.arg("--output").arg(output).arg("--").arg(input);
    execute(cmd, |_| None)?;
    Ok(())
}

fn take(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to).map_err(|e| explain(&e.to_string()))?;
    Ok(())
}

/// Gives the pictures of a Markdown file a lasting folder and points the text at it.
pub fn keep_media(work: &Workspace, folder: &Path, stem: &str) -> Result<Option<PathBuf>> {
    // Fails if there are pictures in it.
    let _ = fs::remove_dir(&work.media);
    if !work.media.exists() {
        return Ok(None);
    }
    let old = work.media.file_name().context("no folder")?.to_string_lossy().into_owned();
    // Kept simple, so the name needs no escaping inside a link.
    let safe: String =
        stem.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).collect();
    for n in 1..10_000 {
        let number = if n == 1 { String::new() } else { format!("-{n}") };
        let name = format!("{safe}-pictures{number}");
        let target = folder.join(&name);
        match fs::create_dir(&target) {
            Ok(()) => {
                // Replaces the empty folder made just now, never one with something in it.
                fs::rename(&work.media, &target)?;
                let text = fs::read_to_string(&work.partial)?;
                fs::write(&work.partial, text.replace(&old, &name))?;
                return Ok(Some(target));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e).context("could not save the pictures"),
        }
    }
    bail!("too many files with this name")
}
