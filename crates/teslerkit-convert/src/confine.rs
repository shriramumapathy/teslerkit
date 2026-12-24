//! Shuts a conversion tool in. These tools read files from strangers, so a flaw in one of them must
//! not give a file access to anything else. Landlock limits which files the tool can reach, and a
//! seccomp filter keeps it off the network. Neither needs special rights, and neither can be undone.
use anyhow::{Context, Result};
use landlock::{
    path_beneath_rules, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope, ABI,
};
use std::{
    fs, io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::{fs::{FileTypeExt, MetadataExt}, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::Command,
};

/// Programs, libraries, fonts and settings. Nothing personal, apart from the user's own fonts.
const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/lib",
    "/lib64",
    "/etc",
    "/opt",
    "/proc",
    "/sys/devices/system",
    "/var/cache/fontconfig",
    "/var/lib/ghostscript",
    "/var/lib/libreoffice",
    "/var/spool/libreoffice",
];
const DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/full", "/dev/random", "/dev/urandom"];
const FONTS: &[&str] = &[".fonts", ".local/share/fonts", ".config/fontconfig", ".cache/fontconfig"];

/// What a tool may reach besides the system.
#[derive(Default)]
pub struct Reach {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// LibreOffice talks to its own helper through a local socket. Never the network.
    pub local_sockets: bool,
}

/// Applies to the program that `cmd` starts and to everything that program starts.
pub fn confine(cmd: &mut Command, reach: &Reach) -> Result<()> {
    // Ways to talk to the rest of the desktop, which no conversion needs.
    for name in ["DISPLAY", "WAYLAND_DISPLAY", "DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR", "SSH_AUTH_SOCK"] {
        cmd.env_remove(name);
    }
    let rules = file_rules(reach).context("could not shut in the conversion tool")?;
    let filter = socket_filter(reach.local_sockets);
    // SAFETY: only makes system calls, on memory that was prepared before the fork.
    unsafe {
        cmd.pre_exec(move || {
            check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
            if let Some(rules) = &rules {
                check(libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), 0))?;
            }
            let program =
                libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr() as *mut libc::sock_filter };
            check(libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program).into())
        });
    }
    Ok(())
}

fn check(result: libc::c_long) -> io::Result<()> {
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// None if the kernel has no Landlock. Older versions of it get the part they know.
fn file_rules(reach: &Reach) -> Result<Option<OwnedFd>> {
    let known = ABI::V6;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let fonts = FONTS.iter().filter(|_| home.is_absolute()).map(|f| home.join(f));
    let read: Vec<_> = SYSTEM.iter().map(PathBuf::from).chain(fonts).chain(reach.read.iter().cloned()).collect();
    let write: Vec<_> = DEVICES.iter().map(PathBuf::from).chain(reach.write.iter().cloned()).collect();
    let rules = Ruleset::default()
        .handle_access(AccessFs::from_all(known))?
        .handle_access(AccessNet::from_all(known))?
        .scope(Scope::from_all(known))?
        .create()?
        .add_rules(path_beneath_rules(read, AccessFs::from_read(known)))?
        .add_rules(path_beneath_rules(write, AccessFs::from_all(known)))?
        // LibreOffice insists on making its socket here. It may not read or delete anything in it.
        .add_rules(path_beneath_rules(reach.local_sockets.then_some("/tmp"), AccessFs::MakeSock))?;
    Ok(rules.into())
}

#[cfg(target_arch = "x86_64")]
const MACHINE: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const MACHINE: u32 = 0xC000_00B7;

/// Refuses every socket but local ones, and those too unless they are needed.
fn socket_filter(local: bool) -> Vec<libc::sock_filter> {
    const LOAD: u32 = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    const EQUAL: u32 = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    const AT_LEAST: u32 = libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K;
    const RETURN: u32 = libc::BPF_RET | libc::BPF_K;
    let step = |code: u32, k: u32, jt: u8, jf: u8| libc::sock_filter { code: code as u16, jt, jf, k };
    let refuse = libc::SECCOMP_RET_ERRNO | libc::EACCES as u32;
    // The jumps count how many steps to skip. The last two steps are "refuse" and "allow".
    vec![
        step(LOAD, 4, 0, 0), // which machine the call is for
        step(EQUAL, MACHINE, 1, 0),
        step(RETURN, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
        step(LOAD, 0, 0, 0),                                       // which call
        step(AT_LEAST, 0x4000_0000, 5, 0),                         // another way to number the same calls
        step(EQUAL, libc::SYS_io_uring_setup as u32, 4, 0),        // could open sockets out of sight
        step(EQUAL, libc::SYS_socket as u32, 0, 4),
        step(LOAD, 16, 0, 0), // its first argument, the kind of socket
        step(EQUAL, libc::AF_UNIX as u32, 0, 1),
        step(RETURN, if local { libc::SECCOMP_RET_ALLOW } else { refuse }, 0, 0),
        step(RETURN, refuse, 0, 0),
        step(RETURN, libc::SECCOMP_RET_ALLOW, 0, 0),
    ]
}

/// What a text document may show besides itself: the pictures around it. That is its whole folder,
/// unless this would open up the user's home.
pub fn surroundings(document: &Path) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let Some(folder) = document.parent() else { return Vec::new() };
    let home = fs::canonicalize(&home).unwrap_or(home);
    if !home.starts_with(folder) {
        return vec![folder.to_owned()];
    }
    let stem = document.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let picture = |p: &Path| {
        let e = p.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        ["png", "jpg", "jpeg", "gif", "svg", "webp", "bmp", "tif", "tiff", "avif"].contains(&e.as_str())
    };
    let entries = fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    entries
        .filter(|p| match p.symlink_metadata() {
            Ok(m) if m.is_file() => picture(p),
            // Browsers save the pictures of "page.html" in "page_files".
            Ok(m) if m.is_dir() => p.file_name().is_some_and(|n| {
                let name = n.to_string_lossy();
                name == format!("{stem}_files") || name == format!("{stem}-pictures")
            }),
            _ => false,
        })
        .collect()
}

/// Removes the sockets that LibreOffice could not delete itself: ours, and no longer in use.
pub fn tidy_sockets() {
    // SAFETY: always succeeds and touches no memory.
    let me = unsafe { libc::getuid() };
    let ours: Vec<_> = fs::read_dir("/tmp")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("OSL_PIPE_{me}_")))
        .filter(|e| e.metadata().is_ok_and(|m| m.file_type().is_socket() && m.uid() == me))
        .map(|e| e.path())
        .collect();
    // Read after the folder. Otherwise a socket made in between would look abandoned.
    let Ok(open) = fs::read_to_string("/proc/net/unix") else { return };
    for path in ours {
        if !open.lines().any(|l| l.ends_with(&*path.to_string_lossy())) {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, os::unix::net::UnixListener};

    fn works(script: &str, reach: &Reach) -> bool {
        let mut cmd = Command::new("bash");
        cmd.args(["-c", script]);
        confine(&mut cmd, reach).unwrap();
        cmd.output().unwrap().status.success()
    }

    #[test]
    fn reaches_only_what_it_was_given() {
        let dir = std::env::temp_dir().join(format!("teslerkit-confine-{}", std::process::id()));
        fs::create_dir_all(dir.join("own")).unwrap();
        for name in ["input", "output", "secret"] {
            fs::write(dir.join(name), "x").unwrap();
        }
        let at = |name: &str| dir.join(name).to_str().unwrap().to_owned();
        let reach =
            Reach { read: vec![dir.join("input")], write: vec![dir.join("output"), dir.join("own")], local_sockets: false };
        let run = |script: String| works(&script, &reach);
        assert!(run(format!("read a < {}", at("input"))) || run(format!("cat {}", at("input"))));
        assert!(run(format!("echo y > {}", at("output"))));
        assert!(run(format!("echo y > {}", at("own/new"))));
        assert!(!run(format!("cat {}", at("secret"))));
        assert!(!run(format!("echo y > {}", at("input"))));
        assert!(!run(format!("echo y > {}", at("new"))));
        assert!(!run(format!("rm {}", at("output"))));
        // Programs that it starts are shut in too.
        assert!(!run(format!("bash -c 'bash -c \"cat {}\"'", at("secret"))));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn has_no_network() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        let script = format!("exec 3<>/dev/tcp/127.0.0.1/{port}");
        assert!(Command::new("bash").args(["-c", &script]).status().unwrap().success());
        let udp = format!("exec 3<>/dev/udp/127.0.0.1/{port}");
        for local_sockets in [false, true] {
            let reach = Reach { local_sockets, ..Default::default() };
            assert!(!works(&script, &reach) && !works(&udp, &reach));
        }
    }

    #[test]
    fn local_sockets_only_where_needed() {
        let path = std::env::temp_dir().join(format!("teslerkit-socket-{}", std::process::id()));
        let _door = UnixListener::bind(&path).unwrap();
        let script = format!(
            "python3 -c 'import socket; socket.socket(socket.AF_UNIX).connect(\"{}\")'",
            path.display()
        );
        assert!(works(&script, &Reach { local_sockets: true, ..Default::default() }));
        assert!(!works(&script, &Reach::default()));
        fs::remove_file(&path).unwrap();
    }
}
