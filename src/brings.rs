//! What a package brings to a system, read from its files before it is installed: first of all what would
//! run as root. For an update, only what the installed version doesn't have.

use std::collections::{BTreeMap, BTreeSet};

/// Among a file's permission bits: it stands for a device.
pub const DEVICE: u32 = 0o20000;
/// Some of root's rights, but nobody knows which.
pub const UNNAMED: &str = "?";

/// The parts of a package that matter here.
#[derive(Debug, Default, Clone)]
pub struct Contents {
    /// Path without a leading slash, and its permission bits.
    pub files: BTreeMap<String, u32>,
    /// Files with some of root's rights of their own.
    pub caps: BTreeMap<String, String>,
    /// The text of the files that `wants_text` names.
    pub texts: BTreeMap<String, String>,
    /// What the package manager runs as root when the package comes, changes or goes.
    pub script: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub root: bool,
    key: String,
    pub words: String,
}

impl Finding {
    /// The first word of the key, such as `module` or `service`.
    pub fn kind(&self) -> &str {
        self.key.split(' ').next().unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone)]
pub struct Brings {
    pub findings: Vec<Finding>,
    pub apps: Vec<String>,
    /// The IDs of those, as the desktop knows them.
    pub app_ids: Vec<String>,
    pub commands: Vec<String>,
    pub script: String,
    /// What each service has of root's rights; `None` is all.
    rights: BTreeMap<String, Option<BTreeSet<String>>>,
    /// The limits that each service puts on itself.
    limits: BTreeMap<String, BTreeMap<String, String>>,
}

/// `./lib/systemd/x` and `/usr/lib/systemd/x` are the same place on every system today.
pub fn tidy(path: &str) -> String {
    let path = path.trim_start_matches("./").trim_matches('/');
    match path.split_once('/') {
        Some((top @ ("lib" | "bin" | "sbin" | "lib64"), rest)) => {
            format!("usr/{top}/{rest}").replacen("usr/sbin/", "usr/bin/", 1)
        }
        _ => path.replacen("usr/sbin/", "usr/bin/", 1),
    }
}

fn inside<'a>(path: &'a str, dir: &str, end: &str) -> Option<&'a str> {
    let (_, rest) = path.split_once(dir)?;
    rest.strip_suffix(end).filter(|name| !name.is_empty() && !name.contains('/'))
}

const UNITS: &str = "/systemd/system/";
const USER_UNITS: &str = "/systemd/user/";
const APPS: &str = "usr/share/applications/";
const ACTIONS: &str = "usr/share/polkit-1/actions/";
const BUS: &str = "usr/share/dbus-1/system-services/";
const TMPFILES: &str = "usr/lib/tmpfiles.d/";

pub fn wants_text(path: &str) -> bool {
    inside(path, UNITS, ".service").is_some()
        || path.starts_with(APPS) && path.ends_with(".desktop")
        || inside(path, ACTIONS, ".policy").is_some()
        || inside(path, BUS, ".service").is_some()
        || inside(path, TMPFILES, ".conf").is_some()
}

/// One section of an INI-like file as systemd reads it: a line that ends with a backslash goes on in the next one, and
/// what stands in another section doesn't count, whatever it says.
fn section(text: &str, name: &str) -> String {
    let mut out = String::new();
    let (mut inside, mut goes_on) = (false, false);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with(['#', ';']) || (line.is_empty() && !goes_on) {
            continue;
        }
        if !goes_on && line.starts_with('[') {
            inside = line == format!("[{name}]");
            continue;
        }
        let (part, more) = line.strip_suffix('\\').map_or((line, false), |part| (part, true));
        if inside {
            out += part;
            out.push(if more { ' ' } else { '\n' });
        }
        goes_on = more;
    }
    out
}

/// The last value of a key in a section. An empty one takes back those before it, as in systemd.
fn value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().rev().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('=')).map(str::trim)
}

fn is_on(value: Option<&str>) -> bool {
    matches!(value.unwrap_or_default().to_lowercase().as_str(), "yes" | "true" | "on" | "1")
}

/// Root's rights that need words, the ones that reach furthest first.
const RIGHTS: [(&str, &str); 28] = [
    ("CAP_SYS_ADMIN", "do nearly everything"),
    ("CAP_SYS_MODULE", "load kernel modules"),
    ("CAP_BPF", "run code in the kernel"),
    ("CAP_SYS_RAWIO", "reach the hardware directly"),
    ("CAP_DAC_OVERRIDE", "read and change every file"),
    ("CAP_DAC_READ_SEARCH", "read every file"),
    ("CAP_SYS_PTRACE", "look into other programs"),
    ("CAP_SETUID", "become any user"),
    ("CAP_SETGID", "join any group"),
    ("CAP_SETFCAP", "give root's rights to programs"),
    ("CAP_SETPCAP", "pass on its rights"),
    ("CAP_MAC_ADMIN", "change the rules of AppArmor or SELinux"),
    ("CAP_MAC_OVERRIDE", "ignore the rules of AppArmor or SELinux"),
    ("CAP_FOWNER", "change the permissions of every file"),
    ("CAP_CHOWN", "give files to other users"),
    ("CAP_MKNOD", "make device files"),
    ("CAP_NET_ADMIN", "change the network"),
    ("CAP_NET_RAW", "read network traffic"),
    ("CAP_NET_BIND_SERVICE", "listen on ports below 1024"),
    ("CAP_PERFMON", "watch the whole system"),
    ("CAP_SYSLOG", "read the kernel's log"),
    ("CAP_KILL", "stop any program"),
    ("CAP_SYS_BOOT", "restart the computer"),
    ("CAP_SYS_TIME", "set the clock"),
    ("CAP_SYS_NICE", "change priorities"),
    ("CAP_SYS_RESOURCE", "go past resource limits"),
    ("CAP_IPC_LOCK", "keep memory from being swapped out"),
    ("CAP_WAKE_ALARM", "wake the computer"),
];

/// Rights in words, the five that matter most.
fn rights<'a>(caps: impl IntoIterator<Item = &'a String>) -> String {
    let mut caps: Vec<String> = caps.into_iter().map(|c| c.trim().to_uppercase()).collect();
    let place = |c: &String| RIGHTS.iter().position(|(name, _)| name == c).unwrap_or(RIGHTS.len());
    caps.sort_by(|a, b| place(a).cmp(&place(b)).then(a.cmp(b)));
    caps.dedup();
    if caps.iter().any(|c| c == "CAP_DAC_OVERRIDE") {
        caps.retain(|c| c != "CAP_DAC_READ_SEARCH");
    }
    let more = caps.len().saturating_sub(5);
    let word = |c: &String| RIGHTS.iter().find(|(name, _)| name == c).map_or(c.clone(), |(_, words)| words.to_string());
    let some = caps.iter().take(5).map(word).collect::<Vec<_>>().join(", ");
    if more > 0 { format!("{some} and {more} more") } else { some }
}

fn list(words: impl IntoIterator<Item = String>) -> String {
    let unique: BTreeSet<String> = words.into_iter().collect();
    unique.into_iter().collect::<Vec<_>>().join(", ")
}

/// The rights in a setting that may stand there several times: they add up, and an empty one takes them back.
/// None if it isn't set, or says only what is left out.
fn caps(unit: &str, key: &str) -> Option<BTreeSet<String>> {
    let mut out = None;
    for line in unit.lines() {
        let Some((k, v)) = line.trim().split_once('=') else { continue };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        if v.starts_with('~') {
            return None;
        }
        let all = out.get_or_insert_with(BTreeSet::new);
        if v.is_empty() {
            all.clear();
        }
        all.extend(v.split_whitespace().map(str::to_uppercase));
    }
    out
}

/// What a service gets of root's rights. `None` is all of them.
fn given(unit: &str) -> Option<BTreeSet<String>> {
    let bound = caps(unit, "CapabilityBoundingSet");
    if !own_user(unit) || starts_as_root(unit) {
        return bound;
    }
    let extra = caps(unit, "AmbientCapabilities").unwrap_or_default();
    Some(match bound {
        Some(bound) => extra.intersection(&bound).cloned().collect(),
        None => extra,
    })
}

fn own_user(unit: &str) -> bool {
    is_on(value(unit, "DynamicUser")) || !matches!(value(unit, "User").unwrap_or_default(), "" | "root" | "0")
}

/// `ExecStart=+…` runs with all rights, whatever the unit says about its user.
fn starts_as_root(unit: &str) -> bool {
    unit.lines().filter_map(|l| l.trim().split_once('=')).any(|(key, command)| {
        let marks = command.trim_start().split(|c: char| !"@-:+!|".contains(c)).next().unwrap_or_default();
        key.starts_with("Exec") && marks.contains(['+', '!'])
    })
}

fn is_limit(key: &str) -> bool {
    ["Protect", "Private", "Restrict"].iter().any(|p| key.starts_with(p))
        || ["NoNewPrivileges", "MemoryDenyWriteExecute", "LockPersonality", "SystemCallFilter"].contains(&key)
        || ["IPAddressDeny", "InaccessiblePaths"].contains(&key)
}

fn finding(root: bool, key: impl Into<String>, words: impl Into<String>) -> Finding {
    Finding { root, key: key.into(), words: words.into() }
}

/// For a file without a text, such as a link to another one.
fn unclear(path: &str, what: &str) -> Finding {
    finding(true, format!("unclear {path}"), format!("{what} isn't clear (/{path})"))
}

fn service(name: &str, unit: &str) -> Finding {
    if !unit.lines().any(|l| l.trim_start().starts_with("Exec")) {
        // a link to another file, or one that starts nothing
        return finding(true, format!("service {name} unclear"), format!("what the service {name} starts isn't clear"));
    }
    let given = given(unit);
    if own_user(unit) && !starts_as_root(unit) {
        return match given {
            Some(caps) if !caps.is_empty() => {
                let words = format!("the service {name} has some of root's rights: {}", rights(&caps));
                finding(true, format!("service {name} rights"), words)
            }
            _ => finding(false, format!("service {name}"), format!("the service {name} runs as a user of its own")),
        };
    }
    let part = match given {
        Some(caps) if caps.is_empty() => ", without its special rights".to_string(),
        Some(caps) => format!(", with these of its rights: {}", rights(&caps)),
        None => String::new(),
    };
    let words = if own_user(unit) { "starts a part of itself as root" } else { "runs as root" };
    finding(true, format!("service {name} root"), format!("the service {name} {words}{part}"))
}

/// Places in the system where a file does something by being there.
fn place(path: &str) -> Option<Finding> {
    let is = |dirs: &[&str]| dirs.iter().find_map(|d| path.strip_prefix(d)).filter(|rest| !rest.is_empty());
    let root = |key: &str, words: &str| Some(finding(true, format!("{key} {path}"), format!("{words} ({path})")));
    if is(&["etc/sudoers.d/"]).is_some() || path == "etc/sudoers" {
        return root("sudo", "it changes who may use sudo");
    }
    if is(&["usr/share/polkit-1/rules.d/", "etc/polkit-1/rules.d/"]).is_some() {
        return root("polkit", "it changes what may be done as root without a password");
    }
    if is(&["usr/lib/udev/rules.d/", "etc/udev/rules.d/"]).is_some() {
        return root("udev", "it changes who may use devices");
    }
    if is(&["usr/lib/modules/", "usr/lib/dkms/"]).is_some() && path.contains(".ko")
        || path.starts_with("usr/src/") && path.ends_with("/dkms.conf")
    {
        return root("module", "it adds a kernel module");
    }
    if is(&["usr/lib/sysctl.d/", "etc/sysctl.d/", "usr/lib/modprobe.d/", "etc/modprobe.d/"]).is_some()
        || is(&["usr/lib/modules-load.d/", "etc/modules-load.d/"]).is_some()
    {
        return root("kernel", "it changes settings of the kernel");
    }
    if is(&["usr/share/libalpm/hooks/", "etc/pacman.d/hooks/", "etc/apt/apt.conf.d/", "etc/dnf/plugins/"]).is_some() {
        return root("hook", "it runs whenever packages are installed");
    }
    let sources = [
        "etc/apt/sources.list.d/",
        "etc/apt/trusted.gpg.d/",
        "etc/yum.repos.d/",
        "etc/pki/rpm-gpg/",
        "etc/zypp/repos.d/",
    ];
    if is(&sources).is_some() {
        return root("source", "it adds another source of packages");
    }
    if is(&["etc/ssh/sshd_config.d/"]).is_some() {
        return root("ssh", "it changes who may log in from outside");
    }
    if is(&["etc/pam.d/"]).is_some() || path.starts_with("usr/lib") && path.contains("/security/pam_") {
        return root("pam", "it takes part when somebody logs in");
    }
    let cron = ["etc/cron.d/", "etc/cron.hourly/", "etc/cron.daily/", "etc/cron.weekly/", "etc/cron.monthly/"];
    if is(&cron).is_some() || is(&["var/spool/cron/", "etc/logrotate.d/"]).is_some() || path == "etc/crontab" {
        return root("cron", "it runs as root on a schedule");
    }
    let start = [
        "usr/lib/systemd/system-generators/",
        "usr/lib/systemd/system-environment-generators/",
        "usr/lib/systemd/system-sleep/",
        "usr/lib/systemd/system-shutdown/",
    ];
    let boot =
        ["usr/lib/initcpio/", "usr/lib/dracut/modules.d/", "usr/share/initramfs-tools/", "etc/init.d/", "etc/grub.d/"];
    if is(&start).is_some() || is(&boot).is_some() {
        return root("boot", "it runs as root when the system starts, sleeps or stops");
    }
    if is(&["usr/lib/kernel/install.d/", "etc/kernel/install.d/", "etc/kernel/postinst.d/"]).is_some() {
        return root("kernels", "it runs as root when a kernel is installed");
    }
    if path.ends_with(".pth") && path.contains("/python") {
        return root("python", "it runs whenever a program in Python starts, also as root");
    }
    if is(&["usr/lib/NetworkManager/dispatcher.d/", "etc/NetworkManager/dispatcher.d/"]).is_some() {
        return root("network", "it runs as root when the network changes");
    }
    if is(&["usr/share/blocker/policy.d/", "usr/share/blocker/presets/", "etc/blocker/"]).is_some() {
        return root("blocker", "it changes what Blocker lets other apps do");
    }
    if let Some(app) = inside(path, "usr/share/blocker/apps/", ".yaml") {
        let words = format!("it brings a sandbox for {app}, which counts once you accept it in Blocker");
        return Some(finding(false, format!("sandbox {app}"), words));
    }
    if path == "etc/ld.so.preload" || is(&["etc/ld.so.conf.d/"]).is_some() {
        return root("loader", "it changes which libraries programs load");
    }
    let session = |words: String| Some(finding(false, format!("session {path}"), words));
    if let Some((name, _)) = path.split_once(UNITS).and_then(|(_, r)| r.split_once(".d/")) {
        let name = name.trim_end_matches(".service");
        return root(
            "changes",
            &if name == "service" {
                "it changes every service".into()
            } else {
                format!("it changes the service {name}")
            },
        );
    }
    if is(&["usr/lib/systemd/system-preset/", "etc/systemd/system-preset/"]).is_some() {
        return root("preset", "it changes which services start by themselves");
    }
    if path == "etc/environment" || is(&["etc/systemd/system.conf.d/", "usr/lib/systemd/system.conf.d/"]).is_some() {
        return root("environment", "it changes the environment of every program");
    }
    if let Some(name) = inside(path, USER_UNITS, ".service") {
        return session(format!("the service {} runs in your session", name.trim_end_matches('@')));
    }
    if let Some(name) = inside(path, "etc/xdg/autostart/", ".desktop") {
        return session(format!("{name} starts when you log in"));
    }
    let shells =
        ["etc/profile.d/", "etc/fish/conf.d/", "usr/share/fish/vendor_conf.d/", "etc/zsh/", "etc/bash.bashrc.d/"];
    if is(&shells).is_some() {
        return session(format!("it runs in every shell you open ({path})"));
    }
    let desktop = [
        "usr/lib/environment.d/",
        "usr/lib/systemd/user-environment-generators/",
        "usr/lib/systemd/user-generators/",
        "etc/X11/xinit/xinitrc.d/",
        "etc/X11/Xsession.d/",
    ];
    if is(&desktop).is_some() {
        return session(format!("it takes part when your session starts ({path})"));
    }
    None
}

/// Lines that do something.
fn code(script: &str) -> usize {
    script.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).count()
}

/// A program in a script that fetches something from the internet, past every check.
fn fetches(script: &str) -> Option<&'static str> {
    const TOOLS: [&str; 12] = [
        "curl",
        "wget",
        "npm",
        "npx",
        "bun",
        "pip",
        "pip3",
        "pipx",
        "git clone",
        "cargo install",
        "go install",
        "gem install",
    ];
    let commands = script.lines().map(str::trim).filter(|l| !l.starts_with('#'));
    let text = commands.collect::<Vec<_>>().join("\n");
    TOOLS.into_iter().find(|tool| {
        text.match_indices(tool).any(|(at, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && !"-_.".contains(c));
            edge(text[..at].chars().next_back()) && text[at + tool.len()..].starts_with([' ', '\t'])
        })
    })
}

impl Brings {
    pub fn of(c: &Contents) -> Self {
        let mut out = Self { script: c.script.trim().to_string(), ..Self::default() };
        let text = |path: &str| c.texts.get(path).map(String::as_str).unwrap_or_default();
        for (path, mode) in &c.files {
            if let Some(name) = inside(path, UNITS, ".service") {
                let unit = &section(text(path), "Service");
                out.findings.push(service(name, unit));
                let limits = unit.lines().filter_map(|l| l.trim().split_once('='));
                let limits = limits.filter(|(k, _)| is_limit(k)).map(|(k, v)| (k.to_string(), v.trim().to_string()));
                out.limits.insert(name.into(), limits.collect());
                out.rights.insert(name.into(), given(unit));
            } else if let Some(id) = inside(path, BUS, ".service") {
                let unit = &section(text(path), "D-BUS Service");
                if unit.is_empty() {
                    out.findings.push(unclear(path, "which program others can start"));
                } else if value(unit, "SystemdService").is_none() && matches!(value(unit, "User"), None | Some("root"))
                {
                    out.findings.push(finding(
                        true,
                        format!("dbus {id}"),
                        format!("other programs can start {id} as root"),
                    ));
                }
            } else if inside(path, ACTIONS, ".policy").is_some() {
                if text(path).trim().is_empty() {
                    out.findings.push(unclear(path, "what may be done as root"));
                }
                for id in free_actions(text(path)) {
                    let words = format!("programs in your session may do {id} as root without a password");
                    out.findings.push(finding(true, format!("polkit {id}"), words));
                }
            } else if inside(path, TMPFILES, ".conf").is_some() {
                if text(path).trim().is_empty() {
                    out.findings.push(unclear(path, "which files are made or changed when the system starts"));
                }
                for (place, words) in far_away(text(path)) {
                    out.findings.push(finding(true, format!("tmpfiles {place}"), words));
                }
            } else if let Some(app) = path.strip_prefix(APPS) {
                let entry = section(text(path), "Desktop Entry");
                let shown = !["NoDisplay", "Hidden"].iter().any(|key| is_on(value(&entry, key)));
                if let Some(id) = app.strip_suffix(".desktop").filter(|id| shown && !id.starts_with('-')) {
                    let name = entry.lines().find_map(|l| l.strip_prefix("Name="));
                    out.apps.push(name.unwrap_or(id).to_string());
                    out.app_ids.push(id.replace('/', "-")); // that is what the desktop calls one in a folder
                }
            } else if let Some(found) = place(path) {
                out.findings.push(found);
            } else if let Some(name) = path.strip_prefix("usr/bin/").filter(|n| !n.contains('/')) {
                out.commands.push(name.to_string());
            }
            if mode & 0o6000 != 0 && mode & 0o111 != 0 {
                let words = format!("/{path} runs as its owner (usually root), whoever starts it");
                out.findings.push(finding(true, format!("setuid {path}"), words));
            }
            if mode & DEVICE != 0 {
                let words = format!("/{path} stands for a device, so whoever may open it reaches the hardware");
                out.findings.push(finding(true, format!("device {path}"), words));
            }
            if c.caps.get(path).is_some_and(|caps| caps == UNNAMED) {
                out.findings.push(finding(true, format!("caps {path}"), format!("/{path} has some of root's rights")));
            } else if let Some(caps) = c.caps.get(path) {
                let given =
                    caps.split(['=', '+']).next().unwrap_or_default().split([',', ' ']).filter(|x| !x.is_empty());
                let words = format!(
                    "/{path} has some of root's rights: {}",
                    rights(given.map(str::to_string).collect::<Vec<_>>().iter())
                );
                out.findings.push(finding(true, format!("caps {path} {caps}"), words));
            }
        }
        if !out.script.is_empty() {
            let lines = match code(&out.script) {
                1 => "1 line".to_string(),
                n => format!("{n} lines"),
            };
            let words = format!("a script runs as root when it's installed, updated or removed ({lines})");
            out.findings.push(finding(true, "script", words));
            if let Some(tool) = fetches(&out.script) {
                let words =
                    format!("⚠ that script fetches something from the internet with {tool}, which nobody checks");
                out.findings.push(finding(true, format!("fetches {tool}"), words));
            }
        }
        out.findings.sort_by_key(|f| !f.root);
        out
    }

    /// What this version brings that `old` doesn't.
    pub fn since(&self, old: &Self) -> Vec<Finding> {
        let had: BTreeSet<&str> = old.findings.iter().map(|f| f.key.as_str()).collect();
        let mut new: Vec<Finding> = self.findings.iter().filter(|f| !had.contains(f.key.as_str())).cloned().collect();
        for (name, now) in &self.rights {
            let said = new.iter().any(|f| f.key.starts_with(&format!("service {name} ")));
            let Some(Some(before)) = old.rights.get(name).filter(|_| !said) else { continue };
            let words = match now {
                None => format!("the service {name} gets all of root's rights"),
                Some(now) if !now.is_subset(before) => {
                    format!("the service {name} gets more of root's rights: {}", rights(now.difference(before)))
                }
                Some(_) => continue,
            };
            new.push(finding(true, format!("more {name}"), words));
        }
        for (name, before) in &old.limits {
            let Some(now) = self.limits.get(name) else { continue };
            let off = |k: &str| now.get(k).is_none_or(|v| matches!(v.as_str(), "no" | "false" | "off" | "0"));
            let lost = before.iter().filter(|(k, v)| off(k) && !matches!(v.as_str(), "no" | "false" | "off" | "0"));
            let lost: Vec<String> = lost.map(|(k, _)| k.clone()).collect();
            if !lost.is_empty() {
                let words = format!("the service {name} gave up limits it had: {}", list(lost));
                new.push(finding(true, format!("limits {name}"), words));
            }
        }
        new
    }

    pub fn script_changed(&self, old: &Self) -> bool {
        !old.script.is_empty() && !self.script.is_empty() && old.script != self.script
    }
}

/// Files that systemd-tmpfiles makes or changes as root outside of the places that are meant for it.
fn far_away(lines: &str) -> Vec<(String, String)> {
    let usual = ["/run/", "/var/", "/tmp/", "/sys/", "/srv/", "%"];
    let place = |l: &str| {
        let mut words = l.split_whitespace();
        let (kind, path) = (words.next()?, words.next()?.trim_matches(['"', '\'']).to_string());
        let far = !kind.starts_with('#') && !usual.iter().any(|dir| path.starts_with(dir));
        let words = format!("it makes, changes or removes {path} as root when the system starts");
        (far || path.contains("..")).then_some((path, words))
    };
    lines.lines().filter_map(place).collect()
}

/// The actions in a polkit policy that need no password.
fn free_actions(policy: &str) -> Vec<String> {
    let mut parts = policy.split("<!--");
    let first = parts.next().unwrap_or_default().to_string();
    let policy = parts.fold(first, |all, part| all + part.split_once("-->").map_or("", |(_, rest)| rest));
    let blank = |text: &str| text.starts_with(char::is_whitespace);
    let mut out = Vec::new();
    for action in policy.split("<action").skip(1).filter(|a| blank(a)) {
        let action = action.split("</action").next().unwrap_or_default();
        // name="value" name='value'
        let words: Vec<&str> = action.split('>').next().unwrap_or_default().split(['"', '\'']).collect();
        let is_id = |name: &str| name.trim_end().strip_suffix('=').is_some_and(|n| n.trim() == "id");
        let id = words.chunks(2).find(|pair| is_id(pair[0])).and_then(|pair| pair.get(1)).unwrap_or(&"");
        let free = |tag: &str| {
            let start = format!("<{tag}");
            let found = action.split(&start).skip(1).filter(|rest| blank(rest) || rest.starts_with('>'));
            let mut values = found.filter_map(|rest| rest.split_once('>')?.1.split('<').next());
            // one that is written in a roundabout way has something to hide
            values.any(|v| v.trim() == "yes" || v.contains('&'))
        };
        if !id.is_empty() && ["allow_any", "allow_inactive", "allow_active"].iter().any(|t| free(t)) {
            out.push(id.to_string());
        }
    }
    out
}
