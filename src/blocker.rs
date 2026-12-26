//! Blocker keeps apps in sandboxes (github.com/shanefagan/blocker). If it is here, it can make one for an app
//! that just came, from what its package contains. tagalong only shows it: you accept it in Blocker.

use std::process::{Command, Stdio};

use serde_json::Value;

use crate::words::plain_lines;

/// `blockerctl recommend APP`, as JSON or as text. None without Blocker, or with one from before it could do this.
fn ask(app: &str, json: bool) -> Option<(bool, String)> {
    let mut c = Command::new("blockerctl");
    c.args(["recommend", app]).args(json.then_some("--json")).stdin(Stdio::null()).stderr(Stdio::null());
    let out = c.output().ok()?;
    let known = matches!(out.status.code(), Some(0 | 1)); // 64: it doesn't have the option
    known.then(|| (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

fn about(app: &str) -> Option<Value> {
    let (_, text) = ask(app, true)?;
    let list: Value = serde_json::from_str(&text).ok()?;
    list.get(0).filter(|x| x.is_object()).cloned()
}

/// What to say about one app. `text` is Blocker's own explanation, for people.
pub fn words(about: &Value, new: bool, text: impl FnOnce() -> Option<String>) -> Option<String> {
    let word = |key: &str| about[key].as_str().unwrap_or_default();
    let name = Some(word("app")).filter(|n| !n.is_empty()).unwrap_or(word("app_id"));
    let explained = |title: String| {
        let text = text()?;
        Some(std::iter::once(title.as_str()).chain(text.lines().skip(1)).collect::<Vec<_>>().join("\n"))
    };
    if about["wants"].as_object().is_some_and(|w| !w.is_empty()) {
        return explained(format!("⚠ {name}'s sandbox in Blocker:"));
    }
    if !new || about["in_use"] == true {
        return None; // you know already
    }
    if !word("against").is_empty() {
        return Some(format!("Blocker has no sandbox for {name}: {}", word("against")));
    }
    if word("preset").is_empty() {
        return None;
    }
    explained(format!("Blocker has a sandbox for {name}. {}", word("description")))
}

/// For the apps in the packages that were just installed. After an update, only if one wants more than before.
pub fn tell(apps: &[String], new: bool) {
    for app in apps {
        let Some(about) = about(app) else { continue };
        if let Some(words) = words(&about, new, || ask(app, false).filter(|(fine, _)| *fine).map(|(_, text)| text)) {
            println!("\n{}", plain_lines(&words));
        }
    }
}

pub fn is_here() -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).any(|dir| dir.join("blockerctl").is_file())
}
