//! The hotkey on Cinnamon, which keeps all keys with Super for itself. So this adds one of its
//! custom shortcuts, which the user can also see and change in its keyboard settings.
use anyhow::{ensure, Context, Result};
use std::process::Command;

const LIST: &str = "org.cinnamon.desktop.keybindings";
const ENTRY: &str = "org.cinnamon.desktop.keybindings.custom-keybinding:/org/cinnamon/desktop/keybindings/custom-keybindings/";
/// Where Cinnamon keeps its other shortcuts
const OTHERS: [&str; 4] = [
    "org.cinnamon.desktop.keybindings.wm",
    "org.cinnamon.desktop.keybindings.media-keys",
    "org.cinnamon.muffin.keybindings",
    "org.cinnamon",
];
/// Cinnamon's settings add this because a list only counts as changed if its length has.
const DUMMY: &str = "__dummy__";

fn gsettings(args: &[&str]) -> Result<String> {
    let result = Command::new("gsettings").args(args).output().context("gsettings is missing")?;
    ensure!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr).trim());
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

/// All texts in single quotes. The settings read here never contain quotes themselves.
fn quoted(text: &str) -> Vec<String> {
    text.split('\'').skip(1).step_by(2).map(str::to_owned).collect()
}

fn entries() -> Result<Vec<String>> {
    Ok(quoted(&gsettings(&["get", LIST, "custom-list"])?))
}

fn is_ours(entry: &str) -> bool {
    let command = gsettings(&["get", &format!("{ENTRY}{entry}/"), "command"]);
    command.is_ok_and(|c| c.contains("teslerkit-watcher"))
}

/// Cinnamon expects these names to be numbered.
fn free_name(taken: &[String]) -> String {
    (0..).map(|n| format!("custom{n}")).find(|n| !taken.contains(n)).unwrap()
}

/// The shortcut that opens TeslerKit now, which the user may have changed in Cinnamon's settings.
pub fn current() -> Option<String> {
    let entry = entries().ok()?.into_iter().find(|e| is_ours(e))?;
    quoted(&gsettings(&["get", &format!("{ENTRY}{entry}/"), "binding"]).ok()?).into_iter().next()
}

/// Every shortcut that does something else.
pub fn used() -> Result<Vec<String>> {
    let mut used = Vec::new();
    for schema in OTHERS {
        used.extend(quoted(&gsettings(&["list-recursively", schema])?));
    }
    for entry in entries()?.iter().filter(|e| *e != DUMMY && !is_ours(e)) {
        used.extend(quoted(&gsettings(&["get", &format!("{ENTRY}{entry}/"), "binding"])?));
    }
    Ok(used)
}

pub fn bind(keys: &str, command: &str) -> Result<()> {
    let mut list = entries()?;
    let name = list.iter().find(|e| is_ours(e)).cloned().unwrap_or_else(|| free_name(&list));
    let entry = format!("{ENTRY}{name}/");
    gsettings(&["set", &entry, "name", "Open or close TeslerKit"])?;
    gsettings(&["set", &entry, "command", command])?;
    gsettings(&["set", &entry, "binding", &format!("['{keys}']")])?;
    if !list.contains(&name) {
        list.push(name);
    }
    // Cinnamon only looks at the shortcuts again when the list changes.
    if list.iter().any(|e| e == DUMMY) {
        list.retain(|e| e != DUMMY);
    } else {
        list.push(DUMMY.into());
    }
    let list: Vec<String> = list.iter().map(|e| format!("'{e}'")).collect();
    gsettings(&["set", LIST, "custom-list", &format!("[{}]", list.join(", "))])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lists_and_finds_free_names() {
        assert!(quoted("@as []").is_empty());
        let list = quoted("['custom0', '__dummy__', 'custom2']");
        assert_eq!(list, ["custom0", "__dummy__", "custom2"]);
        assert_eq!(free_name(&list), "custom1");
    }
}
