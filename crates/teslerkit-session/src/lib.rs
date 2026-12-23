//! What several of the programs need to know about the desktop they run on.
use std::env;

/// Whether TeslerKit has to talk to X11 itself. That is so on XFCE, MATE, Cinnamon and other
/// X11 desktops, but not on GNOME and KDE, which have their own ways.
pub fn is_plain_x11() -> bool {
    decide(|name| env::var(name).ok().filter(|v| !v.is_empty()))
}

fn decide(get: impl Fn(&str) -> Option<String>) -> bool {
    let wayland = get("WAYLAND_DISPLAY").is_some()
        || get("XDG_SESSION_TYPE").is_some_and(|t| t == "wayland")
        || get("SWAYSOCK").is_some()
        || get("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    if wayland || get("DISPLAY").is_none() {
        return false;
    }
    let names = get("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    let mut names = names.split(':');
    // These two also call themselves GNOME, but cannot use its extensions.
    let lookalike = |n: &str| n == "budgie" || n.starts_with("gnome-flashback");
    names.clone().any(lookalike) || !names.any(|n| n == "gnome" || n == "kde")
}

/// Fedora first installs a stand-in for OpenH264 that cannot encode anything.
pub fn openh264_help() -> String {
    format!(
        "making H.264 video needs OpenH264, which is free from Cisco. Install it with: {}",
        install_command("--allowerasing openh264")
    )
}

/// The command that installs a package on this system.
pub fn install_command(package: &str) -> String {
    let release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    command_for(&release, package)
}

fn command_for(release: &str, package: &str) -> String {
    if is_like(release, "fedora") {
        return format!("sudo dnf install {package}");
    }
    if is_like(release, "arch") {
        let package = match package {
            "pandoc" => "pandoc-cli",
            "libreoffice" => "libreoffice-fresh",
            same => same,
        };
        return format!("sudo pacman -S {package}");
    }
    format!("sudo apt install {package}")
}

/// Whether the system is this one or was made from it.
fn is_like(release: &str, system: &str) -> bool {
    release
        .lines()
        .filter_map(|line| line.strip_prefix("ID=").or(line.strip_prefix("ID_LIKE=")))
        .flat_map(|names| names.trim_matches('"').split(' '))
        .any(|name| name == system)
}

#[cfg(test)]
mod tests {
    use super::{command_for, decide};

    #[test]
    fn names_the_right_install_command() {
        for (release, command) in [
            ("NAME=\"Fedora Linux\"\nID=fedora\n", "sudo dnf install pandoc"),
            ("ID=nobara\nID_LIKE=\"rhel centos fedora\"", "sudo dnf install pandoc"),
            ("ID=arch\nHOME_URL=\"https://archlinux.org/\"", "sudo pacman -S pandoc-cli"),
            ("ID=\"endeavouros\"\nID_LIKE=\"arch\"", "sudo pacman -S pandoc-cli"),
            ("ID=ubuntu\nID_LIKE=debian\nHOME_URL=fedora", "sudo apt install pandoc"),
        ] {
            assert_eq!(command_for(release, "pandoc"), command);
        }
    }

    #[test]
    fn tells_desktops_apart() {
        let on = |desktop: &str, more: &[(&str, &str)]| {
            let mut all = vec![("DISPLAY", ":0"), ("XDG_CURRENT_DESKTOP", desktop)];
            all.extend(more);
            decide(|name| all.iter().find(|v| v.0 == name).map(|v| v.1.to_owned()))
        };
        for desktop in ["XFCE", "MATE", "X-Cinnamon", "i3", "", "Budgie:GNOME", "GNOME-Flashback:GNOME"] {
            assert!(on(desktop, &[]), "{desktop}");
        }
        assert!(!on("ubuntu:GNOME", &[]) && !on("KDE", &[]));
        assert!(!on("X-Cinnamon", &[("WAYLAND_DISPLAY", "wayland-0")]));
        // A program started before the desktop has announced itself
        assert!(!on("", &[("SWAYSOCK", "/run/x")]) && !on("", &[("XDG_SESSION_TYPE", "wayland")]));
        assert!(!decide(|_| None));
    }
}
