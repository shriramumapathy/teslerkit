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
    format!("sudo {} install {package}", if is_fedora(&release) { "dnf" } else { "apt" })
}

fn is_fedora(release: &str) -> bool {
    release
        .lines()
        .filter_map(|line| line.strip_prefix("ID=").or(line.strip_prefix("ID_LIKE=")))
        .flat_map(|names| names.trim_matches('"').split(' '))
        .any(|name| name == "fedora")
}

#[cfg(test)]
mod tests {
    use super::{decide, is_fedora};

    #[test]
    fn recognises_fedora_and_its_relatives() {
        assert!(is_fedora("NAME=\"Fedora Linux\"\nID=fedora\n"));
        assert!(is_fedora("ID=nobara\nID_LIKE=\"rhel centos fedora\""));
        assert!(!is_fedora("ID=ubuntu\nID_LIKE=debian\nHOME_URL=fedora"));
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
