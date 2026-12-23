//! The hotkey and the floating panel on every desktop but GNOME and KDE. Sway and Hyprland take
//! commands for these through a socket. Their config files are never changed.
use crate::cinnamon;
use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{Arc, Mutex},
};

const PANEL: &str = "dev.teslerkit.Panel";
const TOGGLE: &str = "/usr/bin/teslerkit-watcher --toggle";
/// The first is the same as on other desktops, but reloads the config in Sway's default setup.
const DEFAULTS: [&str; 3] = ["<Super><Shift>c", "<Super><Shift>v", "<Super><Alt>c"];

#[derive(Clone, Debug)]
pub enum Wm {
    Sway(PathBuf),
    /// The folder with its sockets
    Hyprland(PathBuf),
    X11(Arc<crate::x11::Hotkey>),
    Cinnamon,
}

/// Keys that belong together, such as Super+Shift+C.
#[derive(Clone, Debug, PartialEq)]
struct Keys {
    /// The values are the bits of X11, which Hyprland uses too.
    modifiers: u32,
    key: String,
}

/// In GTK's notation, Sway's and Hyprland's, with Hyprland's bit
const MODIFIERS: [(&str, &str, &str, u32); 4] = [
    ("<Super>", "Mod4", "SUPER", 64),
    ("<Control>", "Control", "CTRL", 4),
    ("<Alt>", "Mod1", "ALT", 8),
    ("<Shift>", "Shift", "SHIFT", 1),
];

impl Keys {
    fn from_gtk(text: &str) -> Option<Self> {
        // An older name that settings may still use
        let text = text.replace("<Primary>", "<Control>");
        let (mut rest, mut modifiers) = (text.as_str(), 0);
        while let Some(m) = MODIFIERS.iter().find(|m| rest.starts_with(m.0)) {
            modifiers |= m.3;
            rest = &rest[m.0.len()..];
        }
        // This ends up in a command, so nothing but a key name may pass.
        let named = !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        (modifiers != 0 && named).then(|| Self { modifiers, key: rest.into() })
    }

    /// Reads what follows `bindsym` in a Sway config.
    fn from_sway(text: &str) -> Self {
        let mut keys = Self { modifiers: 0, key: String::new() };
        for part in text.split('+') {
            let same = |name: &str| part.eq_ignore_ascii_case(name);
            match MODIFIERS.iter().find(|m| same(m.1) || same(m.2)) {
                Some(m) => keys.modifiers |= m.3,
                None => keys.key = part.into(),
            }
        }
        keys
    }

    fn join(&self, separator: &str, name: impl Fn(&(&'static str, &'static str, &'static str, u32)) -> &'static str) -> String {
        MODIFIERS.iter().filter(|m| self.modifiers & m.3 != 0).map(name).collect::<Vec<_>>().join(separator)
    }

    fn sway(&self) -> String {
        format!("{}+{}", self.join("+", |m| m.1), self.key)
    }

    /// Its documentation writes letters in capitals, and removing a key needs the same spelling.
    fn hyprland_key(&self) -> String {
        if self.key.len() == 1 { self.key.to_uppercase() } else { self.key.clone() }
    }

    fn same(&self, other: &Self) -> bool {
        self.modifiers == other.modifiers && self.key.eq_ignore_ascii_case(&other.key)
    }
}

/// Whether a Sway config uses the keys. Knows variables, which nearly every config has.
fn used_in_sway_config(config: &str, keys: &Keys) -> bool {
    let mut variables: Vec<(String, String)> = Vec::new();
    for line in config.lines() {
        let mut line = line.trim().to_owned();
        // The longest name first, or $mod would eat the start of $modifier.
        variables.sort_by_key(|v| std::cmp::Reverse(v.0.len()));
        let is_set = line.starts_with("set ");
        if !is_set {
            for (name, value) in &variables {
                line = line.replace(name.as_str(), value);
            }
        }
        let mut words = line.split_whitespace();
        match words.next() {
            Some("set") => {
                if let Some(name) = words.next() {
                    let value = words.collect::<Vec<_>>().join(" ");
                    variables.retain(|v| v.0 != name);
                    variables.push((name.into(), value));
                }
            }
            Some("bindsym") => {
                let combination = words.find(|w| !w.starts_with("--"));
                if combination.is_some_and(|c| Keys::from_sway(c).same(keys)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

impl Wm {
    pub fn detect() -> Option<Self> {
        let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
        let is = |name: &str| desktop.split(':').any(|d| d == name);
        if is("kde") {
            return None;
        }
        let sway = env::var_os("SWAYSOCK").map(|s| Self::Sway(s.into()));
        let hyprland = env::var_os("HYPRLAND_INSTANCE_SIGNATURE").and_then(|signature| {
            let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?);
            Some(Self::Hyprland(runtime.join("hypr").join(signature)))
        });
        // Either may run in a window of the other, and then both are set.
        if is("sway") { sway.or(hyprland) } else { hyprland.or(sway) }
    }

    fn floating_panel(&self) -> Result<()> {
        let class = format!("^{}$", PANEL.replace('.', "[.]"));
        match self {
            // Windows float there already.
            Self::X11(_) | Self::Cinnamon => Ok(()),
            Self::Sway(_) => {
                // One at a time: here, what follows a comma would apply to the window in front.
                for effect in ["floating enable", "sticky enable"] {
                    self.sway_command(&format!("for_window [app_id=\"{class}\"] {effect}"))?;
                }
                Ok(())
            }
            Self::Hyprland(_) => self.hyprland_first(&[
                format!("eval hl.window_rule({{ name = \"teslerkit\", match = {{ class = \"{class}\" }}, float = true, pin = true, center = true }})"),
                format!("[[BATCH]]keyword windowrule match:class {class}, float on;keyword windowrule match:class {class}, pin on"),
                format!("[[BATCH]]keyword windowrulev2 float,class:{class};keyword windowrulev2 pin,class:{class}"),
            ]),
        }
    }

    fn is_used(&self, keys: &Keys) -> Result<bool> {
        Ok(match self {
            // The only way to find out is to take them. If that works, they are bound already.
            Self::X11(hotkey) => !hotkey.reserve(keys.modifiers, &keys.key)?,
            Self::Cinnamon => cinnamon::used()?.iter().filter_map(|k| Keys::from_gtk(k)).any(|k| k.same(keys)),
            Self::Sway(_) => {
                let config: Value = serde_json::from_slice(&self.sway(9, "")?)?;
                used_in_sway_config(config["config"].as_str().unwrap_or_default(), keys)
            }
            Self::Hyprland(_) => {
                let binds: Value = serde_json::from_str(&self.hyprland("j/binds")?)?;
                binds.as_array().context("no list of keys")?.iter().any(|b| {
                    let key = b["key"].as_str().unwrap_or_default().to_owned();
                    let modifiers = b["modmask"].as_u64().unwrap_or_default() as u32;
                    Keys { modifiers, key }.same(keys)
                })
            }
        })
    }

    fn bind(&self, keys: &Keys) -> Result<()> {
        match self {
            Self::X11(_) => Ok(()),
            Self::Cinnamon => cinnamon::bind(&(keys.join("", |m| m.0) + &keys.key), TOGGLE),
            Self::Sway(_) => self.sway_command(&format!("bindsym {} exec {TOGGLE}", keys.sway())),
            Self::Hyprland(_) => {
                let modifiers = keys.join(" + ", |m| m.2);
                self.hyprland_first(&[
                    format!("eval hl.bind(\"{modifiers} + {}\", hl.dsp.exec_cmd(\"{TOGGLE}\"))", keys.hyprland_key()),
                    format!("keyword bind {},{},exec,{TOGGLE}", keys.join(" ", |m| m.2), keys.hyprland_key()),
                ])
            }
        }
    }

    fn unbind(&self, keys: &Keys) -> Result<()> {
        match self {
            Self::X11(hotkey) => hotkey.release(keys.modifiers, &keys.key),
            // The new keys have replaced them.
            Self::Cinnamon => Ok(()),
            Self::Sway(_) => self.sway_command(&format!("unbindsym {}", keys.sway())),
            Self::Hyprland(_) => {
                let modifiers = keys.join(" + ", |m| m.2);
                self.hyprland_first(&[
                    format!("eval hl.unbind(\"{modifiers} + {}\")", keys.hyprland_key()),
                    format!("keyword unbind {},{}", keys.join(" ", |m| m.2), keys.hyprland_key()),
                ])
            }
        }
    }

    /// Calls `then` each time the user reloads the config, which drops everything set here.
    fn on_reload(&self, then: impl Fn()) -> Result<()> {
        match self {
            Self::X11(hotkey) => hotkey.serve(then),
            // It remembers the shortcut itself.
            Self::Cinnamon => Ok(()),
            Self::Sway(socket) => {
                let mut stream = UnixStream::connect(socket)?;
                sway_send(&mut stream, 2, "[\"workspace\"]")?;
                loop {
                    let event: Value = serde_json::from_slice(&sway_receive(&mut stream)?)?;
                    if event["change"] == "reload" {
                        then();
                    }
                }
            }
            Self::Hyprland(folder) => {
                for line in BufReader::new(UnixStream::connect(folder.join(".socket2.sock"))?).split(b'\n') {
                    if line?.starts_with(b"configreloaded>>") {
                        then();
                    }
                }
                bail!("Hyprland closed the connection")
            }
        }
    }

    fn sway(&self, kind: u32, text: &str) -> Result<Vec<u8>> {
        let Self::Sway(socket) = self else { bail!("not Sway") };
        let mut stream = UnixStream::connect(socket).context("could not reach Sway")?;
        sway_send(&mut stream, kind, text)?;
        sway_receive(&mut stream)
    }

    fn sway_command(&self, text: &str) -> Result<()> {
        let reply: Value = serde_json::from_slice(&self.sway(0, text)?)?;
        let done = reply.as_array().is_some_and(|all| all.iter().all(|r| r["success"] == true));
        ensure!(done, "Sway refused \"{text}\": {reply}");
        Ok(())
    }

    fn hyprland(&self, text: &str) -> Result<String> {
        let Self::Hyprland(folder) = self else { bail!("not Hyprland") };
        let mut stream =
            UnixStream::connect(folder.join(".socket.sock")).context("could not reach Hyprland")?;
        stream.write_all(text.as_bytes())?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply)?;
        Ok(reply)
    }

    /// The wording depends on the version and on the kind of config: Lua or the older one.
    fn hyprland_first(&self, wordings: &[String]) -> Result<()> {
        let mut replies = Vec::new();
        for text in wordings {
            let reply = self.hyprland(text)?;
            // A batch answers once for each command.
            if reply.split_whitespace().all(|w| w == "ok") && !reply.trim().is_empty() {
                return Ok(());
            }
            replies.push(reply.trim().to_owned());
        }
        bail!("Hyprland refused: {}", replies.join(" / "))
    }
}

fn sway_send(stream: &mut UnixStream, kind: u32, text: &str) -> Result<()> {
    let mut message = b"i3-ipc".to_vec();
    message.extend((text.len() as u32).to_ne_bytes());
    message.extend(kind.to_ne_bytes());
    message.extend(text.as_bytes());
    Ok(stream.write_all(&message)?)
}

fn sway_receive(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut head = [0; 14];
    stream.read_exact(&mut head)?;
    ensure!(head.starts_with(b"i3-ipc"), "unexpected answer from Sway");
    let mut body = vec![0; u32::from_ne_bytes(head[6..10].try_into()?) as usize];
    stream.read_exact(&mut body)?;
    Ok(body)
}

/// The hotkey. The user's own choice is kept in a small file.
pub struct Shortcut {
    wm: Wm,
    active: Mutex<Option<String>>,
}

fn choice_file() -> Option<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?;
    Some(config.join("teslerkit/shortcut"))
}

impl Shortcut {
    pub fn new(wm: Wm) -> Self {
        Self { wm, active: Mutex::default() }
    }

    pub fn current(&self) -> Option<String> {
        self.active.lock().unwrap().clone()
    }

    /// Sets everything up, and again after each reload.
    pub fn serve(&self) -> Result<()> {
        self.set_up();
        self.wm.on_reload(|| self.set_up())
    }

    fn set_up(&self) {
        if let Err(e) = self.wm.floating_panel() {
            eprintln!("The panel will not float: {e:#}");
        }
        let chosen = match self.wm {
            Wm::Cinnamon => cinnamon::current(),
            _ => choice_file().and_then(|f| fs::read_to_string(f).ok()),
        };
        let wishes = chosen.iter().map(|c| c.trim()).chain(DEFAULTS);
        let mut active = self.active.lock().unwrap();
        *active = None;
        for wish in wishes {
            match self.try_keys(wish) {
                Ok(true) => {
                    *active = Some(wish.to_owned());
                    return;
                }
                Ok(false) => eprintln!("{wish} is already used for something else"),
                Err(e) => eprintln!("Could not set the shortcut {wish}: {e:#}"),
            }
        }
        eprintln!("No shortcut is set. Bind your own keys to: {TOGGLE}");
    }

    /// Returns false if the user has given these keys another job.
    fn try_keys(&self, wish: &str) -> Result<bool> {
        let keys = Keys::from_gtk(wish).context("not a shortcut")?;
        if self.wm.is_used(&keys)? {
            return Ok(false);
        }
        self.wm.bind(&keys)?;
        Ok(true)
    }

    pub fn change(&self, wish: &str) -> bool {
        let mut active = self.active.lock().unwrap();
        if active.as_deref() == Some(wish) {
            return true;
        }
        match self.try_keys(wish) {
            Ok(true) => {}
            Ok(false) => return false,
            Err(e) => {
                eprintln!("Could not set the shortcut {wish}: {e:#}");
                return false;
            }
        }
        if let Some(old) = active.replace(wish.to_owned()).as_deref().and_then(Keys::from_gtk) {
            if let Err(e) = self.wm.unbind(&old) {
                eprintln!("The old shortcut still works too: {e:#}");
            }
        }
        if let Some(file) = choice_file() {
            let saved = file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&file, wish));
            if let Err(e) = saved {
                eprintln!("The shortcut is lost at the next login: {e}");
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_keys() {
        let keys = Keys::from_gtk("<Shift><Super>c").unwrap();
        assert_eq!((keys.sway().as_str(), keys.modifiers), ("Mod4+Shift+c", 65));
        assert_eq!(keys.join(" + ", |m| m.2), "SUPER + SHIFT");
        for bad in ["c", "<Super>", "<Super>c; exec rm", "<Super>\"", "<Hyper>c"] {
            assert_eq!(Keys::from_gtk(bad), None, "{bad}");
        }
    }

    #[test]
    fn finds_used_keys_in_a_sway_config() {
        let config = "set $mod Mod4\n  bindsym $mod+Shift+c reload\nset $modifier Mod1\n\
                      bindsym --locked $modifier+x exec foo\n# bindsym $mod+Shift+v exec bar";
        let used = |k: &str| used_in_sway_config(config, &Keys::from_gtk(k).unwrap());
        assert!(used("<Super><Shift>c") && used("<Alt>x"));
        assert!(!used("<Super><Shift>v") && !used("<Super>c") && !used("<Super>x"));
    }

    /// Stands in for Hyprland, which cannot run without a graphics card.
    fn fake_hyprland(name: &str, answer: fn(&str) -> &'static str) -> (Wm, std::sync::mpsc::Receiver<String>) {
        let folder = env::temp_dir().join(format!("tk-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let socket = folder.join(".socket.sock");
        let _ = fs::remove_file(&socket);
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        let (heard, all) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buffer = [0; 4096];
                let length = stream.read(&mut buffer).unwrap();
                let text = String::from_utf8_lossy(&buffer[..length]).into_owned();
                stream.write_all(answer(&text).as_bytes()).unwrap();
                let _ = heard.send(text);
            }
        });
        (Wm::Hyprland(folder), all)
    }

    const BINDS: &str = r#"[{"modmask": 65, "key": "C", "dispatcher": "exec"}]"#;

    #[test]
    fn takes_the_next_free_shortcut_on_hyprland() {
        let (wm, heard) = fake_hyprland("lua", |t| if t == "j/binds" { BINDS } else { "ok" });
        let shortcut = Shortcut::new(wm);
        assert!(!shortcut.try_keys("<Super><Shift>c").unwrap());
        assert!(shortcut.try_keys("<Super><Shift>v").unwrap());
        let last = heard.try_iter().last().unwrap();
        assert_eq!(
            last,
            "eval hl.bind(\"SUPER + SHIFT + V\", hl.dsp.exec_cmd(\"/usr/bin/teslerkit-watcher --toggle\"))"
        );
    }

    #[test]
    fn speaks_the_older_language_when_lua_is_refused() {
        let (wm, heard) = fake_hyprland("old", |t| match t {
            _ if t.starts_with("eval") => "error: not a Lua config",
            _ if t.starts_with("[[BATCH]]") => "ok\n\n\nok",
            _ => "ok",
        });
        wm.floating_panel().unwrap();
        wm.bind(&Keys::from_gtk("<Control><Alt>k").unwrap()).unwrap();
        let last = heard.try_iter().last().unwrap();
        assert_eq!(last, "keyword bind CTRL ALT,K,exec,/usr/bin/teslerkit-watcher --toggle");

        let (wm, _heard) = fake_hyprland("none", |_| "unknown request");
        assert!(wm.floating_panel().is_err());
    }
}
