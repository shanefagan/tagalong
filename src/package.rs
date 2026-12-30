//! The system's own package manager: which files are for it, what is in them, and handing them over.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

use crate::brings::{Contents, DEVICE, UNNAMED, tidy, wants_text};
use crate::follow::sha256_of;
use crate::github::Asset;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Pacman,
    Deb,
    Rpm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub name: String,
    pub version: String,
    pub arch: String,
    pub needs: Vec<String>,
}

/// A program of the system. sudo may leave a user's own folders in the PATH, and root starts nothing from there.
fn tool(name: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(name);
    if is_root() {
        command.env("PATH", "/usr/bin:/usr/sbin:/bin:/sbin");
    }
    command
}

fn run<S: AsRef<OsStr>>(argv: &[S]) -> Result<Option<String>> {
    let program = argv[0].as_ref();
    let out = tool(program)
        .args(&argv[1..])
        .env("LC_ALL", "C")
        .output()
        .with_context(|| format!("{} can't be started", program.display()))?;
    Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// What the package manager knows. The tests have one made of a list.
pub trait System {
    fn read(&self, file: &Path) -> Result<Meta>;
    fn installed(&self, name: &str) -> Result<Option<String>>;
    /// Whether version `a` is newer than `b`, as this package manager sees it.
    fn newer(&self, a: &str, b: &str) -> Result<bool>;
    /// What is in a package file.
    fn contents(&self, file: &Path) -> Result<Contents>;
    /// The same for a package that is installed.
    fn installed_contents(&self, name: &str, version: &str) -> Result<Contents>;
}

/// Names and versions come from files, and end up in commands.
fn plain(text: &str) -> Result<&str> {
    let fine = |c: char| c.is_ascii_alphanumeric() || "@._+-~^:".contains(c);
    ensure!(
        !text.is_empty() && !text.starts_with('-') && text.chars().all(fine),
        "{text:?} is no name or version of a package"
    );
    Ok(text)
}

/// The name of what a dependency asks for: `libc6 (>= 2.39)` or `blocker-core=0.40.1` without the rest.
fn bare(need: &str) -> String {
    need.trim().split([' ', '=', '<', '>', '(', ':', '|']).next().unwrap_or_default().to_string()
}

impl Family {
    pub fn detect() -> Result<Self> {
        ensure!(
            !Path::new("/run/ostree-booted").exists(),
            "this system is an image (Silverblue, Bazzite…), where packages are layered. That isn't supported yet"
        );
        let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        Self::from_os_release(&text).context("this distribution isn't known: pacman, apt, dnf and zypper are supported")
    }

    pub fn from_os_release(text: &str) -> Option<Self> {
        let value = |key: &str| {
            let line = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
            line.unwrap_or_default().trim_matches(['"', '\'']).to_lowercase()
        };
        let ids = format!("{} {}", value("ID"), value("ID_LIKE"));
        ids.split_whitespace().find_map(|id| match id {
            "arch" | "cachyos" | "manjaro" | "endeavouros" => Some(Self::Pacman),
            "debian" | "ubuntu" => Some(Self::Deb),
            "fedora" | "rhel" | "suse" | "opensuse" | "opensuse-tumbleweed" => Some(Self::Rpm),
            _ => None,
        })
    }

    pub fn words(self) -> &'static str {
        match self {
            Self::Pacman => "Arch package",
            Self::Deb => ".deb",
            Self::Rpm => ".rpm",
        }
    }

    fn is_for(self, name: &str) -> bool {
        let debug = ["-debuginfo-", "-debugsource-", "-debug-", "-dbgsym_", "-dbg_"].iter().any(|x| name.contains(x));
        !debug
            && match self {
                Self::Pacman => name.ends_with(".pkg.tar.zst") || name.ends_with(".pkg.tar.xz"),
                Self::Deb => name.ends_with(".deb"),
                Self::Rpm => name.ends_with(".rpm") && !name.ends_with(".src.rpm"),
            }
    }

    /// The release's files that this system can install.
    pub fn choose<'a>(self, assets: &'a [Asset], machine: &str) -> Vec<&'a Asset> {
        const MACHINES: [(&str, &[&str]); 5] = [
            ("x86_64", &["x86_64", "amd64", "x86-64", "x64"]),
            ("aarch64", &["aarch64", "arm64"]),
            ("riscv64", &["riscv64"]),
            ("x86", &["i686", "i386"]),
            ("arm", &["armv7h", "armv7hl", "armhf", "armv7"]),
        ];
        // as a word of its own: box64 isn't for x64
        let has = |name: &str, word: &str| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
            name.match_indices(word)
                .any(|(at, _)| edge(name[..at].chars().next_back()) && edge(name[at + word.len()..].chars().next()))
        };
        let other = |name: &str| {
            let mut named = MACHINES.iter().filter(|(_, words)| words.iter().any(|w| has(name, w))).peekable();
            named.peek().is_some() && !named.any(|(m, _)| *m == machine)
        };
        assets.iter().filter(|a| self.is_for(&a.name) && !other(&a.name.to_lowercase())).collect()
    }

    /// How likely it is that something with this name has packages for this system; the likeliest is 0.
    pub fn guess_at(self, name: &str, machine: &str) -> u8 {
        let name = name.to_lowercase();
        let words: Vec<&str> = name.split(|c: char| !c.is_ascii_alphanumeric()).collect();
        let has = |any: &[&str]| any.iter().any(|w| words.contains(w));
        let arm = has(&["arm", "arm64", "aarch64", "armv7", "armhf"]);
        let intel = has(&["x86", "x64", "amd64"]);
        let other = if machine == "aarch64" { intel && !arm } else { arm && !intel };
        let of = |family| {
            has(match family {
                Self::Pacman => &["arch", "archlinux", "pacman"],
                Self::Deb => &["deb", "debs", "debian", "ubuntu"],
                Self::Rpm => &["rpm", "rpms", "fedora", "suse", "opensuse", "rhel"],
            })
        };
        let theirs = [Self::Pacman, Self::Deb, Self::Rpm].into_iter().any(of);
        match (other, of(self)) {
            (true, _) => 3,
            (_, true) => 0,
            _ if theirs => 2, // or the name of the machine that it was built on
            _ => 1,
        }
    }

    /// The package's name as the file is usually called; the file itself has the last word.
    pub fn guess(self, file: &str) -> Option<&str> {
        match self {
            Self::Pacman => file.rsplitn(4, '-').nth(3),
            Self::Deb => file.split_once('_').map(|(name, _)| name),
            Self::Rpm => {
                let (nvr, _arch) = file.strip_suffix(".rpm")?.rsplit_once('.')?;
                nvr.rsplitn(3, '-').nth(2)
            }
        }
    }

    /// What installs exactly these files, whatever is there now.
    pub fn install(self, files: &[(&Path, Than)], zypper: bool) -> Vec<Vec<String>> {
        let is = |than: Than| files.iter().any(|(_, t)| *t == than);
        let with = |argv: &[&str], some: &dyn Fn(Than) -> bool| -> Vec<String> {
            let these = files.iter().filter(|(_, t)| some(*t)).map(|(file, _)| file.display().to_string());
            argv.iter().map(|a| a.to_string()).chain(these).collect()
        };
        let all = |argv: &[&str]| vec![with(argv, &|_| true)];
        match self {
            Self::Pacman => all(&["pacman", "-U"]),
            Self::Deb if is(Than::Newer) => all(&["apt-get", "install", "--reinstall", "--allow-downgrades"]),
            Self::Deb if is(Than::Same) => all(&["apt-get", "install", "--reinstall"]),
            Self::Deb => all(&["apt-get", "install"]),
            Self::Rpm if zypper && (is(Than::Same) || is(Than::Newer)) => {
                all(&["zypper", "install", "--allow-unsigned-rpm", "--force", "--oldpackage"])
            }
            Self::Rpm if zypper => all(&["zypper", "install", "--allow-unsigned-rpm"]),
            // has a command for each
            Self::Rpm => [(Than::Older, "install"), (Than::Same, "reinstall"), (Than::Newer, "downgrade")]
                .into_iter()
                .filter(|(than, _)| is(*than))
                .map(|(than, what)| with(&["dnf", what], &|t| t == than))
                .collect(),
        }
    }
}

/// What is installed, next to a file: an older version or nothing, the same, or a newer one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Than {
    Older,
    Same,
    Newer,
}

impl System for Family {
    fn read(&self, file: &Path) -> Result<Meta> {
        let path = file.as_os_str();
        let broken = || format!("{} is no working {}", file.display(), self.words());
        let (name, version, arch, needs) = match *self {
            Self::Pacman => {
                let info =
                    run(&["bsdtar".as_ref(), "-xOf".as_ref(), path, ".PKGINFO".as_ref()])?.with_context(broken)?;
                let all = |key: &str| -> Vec<String> {
                    info.lines()
                        .filter_map(|l| l.split_once(" = "))
                        .filter(|(k, _)| k.trim() == key)
                        .map(|(_, v)| v.trim().to_string())
                        .collect()
                };
                let one = |key: &str| all(key).into_iter().next().unwrap_or_default();
                (one("pkgname"), one("pkgver"), one("arch"), all("depend"))
            }
            Self::Deb => {
                let field = |key: &str| -> Result<String> {
                    let out = run(&["dpkg-deb".as_ref(), "-f".as_ref(), path, key.as_ref()])?.with_context(broken)?;
                    Ok(out.trim().to_string())
                };
                let needs = [field("Depends")?, field("Pre-Depends")?].join(",");
                let needs = needs.split(',').filter(|x| !x.trim().is_empty()).map(str::to_string).collect();
                (field("Package")?, field("Version")?, field("Architecture")?, needs)
            }
            Self::Rpm => {
                let ask = |what: &[&str]| {
                    let mut argv: Vec<&OsStr> = vec!["rpm".as_ref(), "-qp".as_ref(), "--nosignature".as_ref()];
                    argv.extend(what.iter().map(OsStr::new));
                    argv.push(path);
                    run(&argv)?.with_context(broken)
                };
                let out = ask(&["--qf", "%{NAME}\n%{EVR}\n%{ARCH}\n"])?;
                let mut lines = out.lines().map(str::to_string);
                let mut next = || lines.next().unwrap_or_default();
                let needs = ask(&["--requires"])?.lines().map(str::to_string).collect();
                (next(), next(), next(), needs)
            }
        };
        plain(&name).with_context(broken)?;
        plain(&version).with_context(broken)?;
        Ok(Meta { name, version, arch, needs: needs.iter().map(|n| bare(n)).collect() })
    }

    fn installed(&self, name: &str) -> Result<Option<String>> {
        let name = plain(name)?;
        Ok(match *self {
            Self::Pacman => {
                run(&["pacman", "-Q", "--", name])?.and_then(|o| Some(o.split_whitespace().nth(1)?.to_string()))
            }
            Self::Deb => run(&["dpkg-query", "-W", "-f", "${db:Status-Status} ${Version}", name])?
                .and_then(|o| Some(o.strip_prefix("installed ")?.to_string())),
            Self::Rpm => {
                run(&["rpm", "-q", "--qf", "%{EVR}\n", name])?.and_then(|o| Some(o.lines().next()?.to_string()))
            }
        })
    }

    fn newer(&self, a: &str, b: &str) -> Result<bool> {
        let (a, b) = (plain(a)?, plain(b)?);
        Ok(match *self {
            Self::Pacman => run(&["vercmp", a, b])?.is_some_and(|o| o.trim() == "1"),
            Self::Deb => run(&["dpkg", "--compare-versions", a, "gt", b])?.is_some(),
            Self::Rpm => {
                let ask = format!("%{{lua: print(rpm.vercmp('{a}', '{b}'))}}");
                run(&["rpm", "--eval", &ask])?.is_some_and(|o| o.trim() == "1")
            }
        })
    }

    fn contents(&self, file: &Path) -> Result<Contents> {
        let mut out = Contents { script: self.script(file)?, ..Contents::default() };
        for (name, mode, caps) in self.list(file)? {
            let path = tidy(&name);
            if path.starts_with('.') {
                continue; // the package's own notes
            }
            if wants_text(&path) {
                out.texts.insert(path.clone(), self.text(file, &name)?);
            }
            if !caps.is_empty() {
                out.caps.insert(path.clone(), caps);
            }
            out.files.insert(path, mode);
        }
        Ok(out)
    }

    fn installed_contents(&self, name: &str, version: &str) -> Result<Contents> {
        let (name, version) = (plain(name)?, plain(version)?);
        let read = |path: String| std::fs::read_to_string(path).unwrap_or_default();
        let (files, script) = match *self {
            Self::Pacman => {
                (run(&["pacman", "-Qlq", "--", name])?, read(format!("/var/lib/pacman/local/{name}-{version}/install")))
            }
            Self::Deb => {
                let list = run(&["dpkg-query", "-L", name])?;
                let arch = run(&["dpkg-query", "-W", "-f", "${Architecture}", name])?.unwrap_or_default();
                let part = |p: &str| {
                    let text = read(format!("/var/lib/dpkg/info/{name}.{p}"));
                    if text.is_empty() { read(format!("/var/lib/dpkg/info/{name}:{arch}.{p}")) } else { text }
                };
                (list, DEB_SCRIPTS.iter().map(|p| part(p)).collect())
            }
            Self::Rpm => {
                let ask = [&["rpm", "-q"][..], &RPM_SCRIPTS, &[name]].concat();
                (run(&["rpm", "-ql", name])?, run(&ask)?.unwrap_or_default())
            }
        };
        let mut out = Contents { script, ..Contents::default() };
        for file in files.with_context(|| format!("the files of {name} can't be listed"))?.lines() {
            let Ok(meta) = std::fs::symlink_metadata(file) else { continue };
            if meta.is_dir() {
                continue;
            }
            let path = tidy(file);
            if wants_text(&path) {
                // a link is empty in the package too
                let text = if meta.is_symlink() { String::new() } else { read(file.to_string()) };
                out.texts.insert(path.clone(), text);
            }
            let device = if is_device(meta.mode()) { DEVICE } else { 0 };
            out.files.insert(path, meta.mode() & 0o7777 | device);
        }
        Ok(out)
    }
}

/// The files in an Arch package that have some of root's rights of their own. bsdtar doesn't show them.
fn with_rights(file: &Path) -> Result<BTreeSet<String>> {
    let argv = ["--xattrs", "--xattrs-include=security.capability", "-tvvf"].map(OsStr::new);
    let argv: Vec<&OsStr> = [OsStr::new("tar")].into_iter().chain(argv).chain([file.as_os_str()]).collect();
    let out = run(&argv)?.with_context(|| format!("the files in {} can't be listed", file.display()))?;
    let (mut last, mut found) = (None, BTreeSet::new());
    for line in out.lines() {
        match line.starts_with("  ") {
            true if line.ends_with(" security.capability") => found.extend(last.take().map(unescape)),
            true => {}
            false => last = name_in(line).map(|name| name.trim_start_matches("./")),
        }
    }
    Ok(found)
}

/// Runs `first | second` and returns what comes out.
fn pipe(first: &mut Command, second: &mut Command) -> Result<Option<String>> {
    let program = first.get_program().to_owned();
    let mut one = first
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("{} can't be started", program.display()))?;
    let from = one.stdout.take().context("no output")?;
    let out = second.env("LC_ALL", "C").stdin(from).stderr(Stdio::null()).output()?;
    one.wait()?;
    Ok(out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Whether a mode is that of a file that stands for a device, for blocks or for characters.
fn is_device(mode: u32) -> bool {
    [0o060_000, 0o020_000].contains(&(mode & 0o170_000))
}

/// `-rwsr-xr-x` as bits.
fn bits(text: &str) -> u32 {
    let letters: Vec<char> = text.chars().skip(1).take(9).collect();
    let mut mode = 0;
    for (i, c) in letters.iter().enumerate() {
        let bit = 0o400 >> i;
        match c {
            '-' => {}
            's' | 't' => mode |= bit | (0o4000 >> (i / 3)),
            'S' | 'T' => mode |= 0o4000 >> (i / 3),
            _ => mode |= bit,
        }
    }
    mode
}

/// A name for bsdtar, which takes `[a]` for `a`.
fn literally(name: &str) -> String {
    name.chars().fold(String::new(), |out, c| if "*?[]\\".contains(c) { out + "\\" } else { out } + &c.to_string())
}

/// The name in a line of `tar -tv`, which has five words before it:
/// `-rw-r--r-- root/root 506 2026-12-22 00:00 ./etc/default/x -> target`.
fn name_in(line: &str) -> Option<&str> {
    let mut rest = line;
    for _ in 0..5 {
        rest = rest.trim_start().split_once(' ')?.1;
    }
    let other = if line.starts_with('h') { " link to " } else { " -> " };
    rest.trim_start().split(other).next()
}

/// mtree and tar write unusual characters in a name as `\040`.
fn unescape(name: &str) -> String {
    let (mut out, mut rest) = (Vec::new(), name.as_bytes());
    while let [first, more @ ..] = rest {
        let code = more.get(..3).and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        if let (b'\\', Some(byte)) = (first, code) {
            out.push(byte);
            rest = &more[3..];
        } else {
            out.push(*first);
            rest = more;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Family {
    /// Paths as they are in the file, with their permission bits and rights.
    fn list(self, file: &Path) -> Result<Vec<(String, u32, String)>> {
        let path = file.as_os_str();
        let failed = || format!("the files in {} can't be listed", file.display());
        Ok(match self {
            Self::Pacman => {
                let from = format!("@{}", file.display());
                let argv = ["bsdtar", "-cf", "-", "--format=mtree", "--options=!all,mode,type", &from];
                let out = run(&argv)?.with_context(failed)?;
                let word = |l: &str, key: &str| l.split(' ').find_map(|w| w.strip_prefix(key).map(str::to_string));
                let with_rights = with_rights(file)?;
                out.lines()
                    .filter(|l| l.starts_with("./") && !l.ends_with("type=dir"))
                    .filter_map(|l| {
                        let device = l.ends_with("type=block") || l.ends_with("type=char");
                        let mode = u32::from_str_radix(&word(l, "mode=")?, 8).ok()? | if device { DEVICE } else { 0 };
                        let name = unescape(l.split(' ').next()?);
                        let some = with_rights.contains(name.trim_start_matches("./"));
                        Some((name, mode, if some { UNNAMED.into() } else { String::new() }))
                    })
                    .collect()
            }
            Self::Deb => {
                let out = run(&["dpkg-deb".as_ref(), "-c".as_ref(), path])?.with_context(failed)?;
                let line = |l: &str| {
                    let name = name_in(l)?;
                    let device = if l.starts_with(['b', 'c']) { DEVICE } else { 0 };
                    (!l.starts_with('d')).then(|| (unescape(name), bits(l) | device, String::new()))
                };
                out.lines().filter_map(line).collect()
            }
            Self::Rpm => {
                let ask = "[%{FILEMODES:octal} %{FILECAPS} /%{FILENAMES}\\n]";
                let argv: [&OsStr; 6] =
                    ["rpm".as_ref(), "-qp".as_ref(), "--nosignature".as_ref(), "--qf".as_ref(), ask.as_ref(), path];
                let out = run(&argv)?.with_context(failed)?;
                let line = |l: &str| {
                    let (mode, rest) = l.split_once(' ')?;
                    let (caps, name) = rest.split_once(" //")?;
                    let mode = u32::from_str_radix(mode, 8).ok()?;
                    let caps = if caps == "(none)" { "" } else { caps };
                    let device = if is_device(mode) { DEVICE } else { 0 };
                    (mode & 0o170_000 != 0o040_000)
                        .then(|| (name.to_string(), mode & 0o7777 | device, caps.to_string()))
                };
                out.lines().filter_map(line).collect()
            }
        })
    }

    /// The text of one file in a package.
    fn text(self, file: &Path, name: &str) -> Result<String> {
        let out = match self {
            Self::Pacman => {
                run(&["bsdtar".as_ref(), "-xOf".as_ref(), file.as_os_str(), "--".as_ref(), literally(name).as_ref()])?
            }
            Self::Deb => pipe(tool("dpkg-deb").arg("--fsys-tarfile").arg(file), tool("tar").args(["-xO", "--", name]))?,
            Self::Rpm => pipe(
                tool("rpm2archive").arg("-n").stdin(std::fs::File::open(file)?),
                tool("tar").args(["-xO", "--"]).arg(format!("./{name}")),
            )?,
        };
        out.with_context(|| format!("{name} in {} can't be read", file.display()))
    }

    fn script(self, file: &Path) -> Result<String> {
        Ok(match self {
            Self::Pacman => {
                run(&["bsdtar".as_ref(), "-xOf".as_ref(), file.as_os_str(), ".INSTALL".as_ref()])?.unwrap_or_default()
            }
            Self::Deb => {
                let mut all = String::new();
                for part in DEB_SCRIPTS {
                    let argv: [&OsStr; 4] = ["dpkg-deb".as_ref(), "-I".as_ref(), file.as_os_str(), part.as_ref()];
                    all += &run(&argv)?.unwrap_or_default();
                }
                all
            }
            Self::Rpm => {
                let ask = [&["rpm", "-qp", "--nosignature"][..], &RPM_SCRIPTS].concat();
                let argv: Vec<&OsStr> = ask.iter().map(OsStr::new).chain([file.as_os_str()]).collect();
                run(&argv)?.context("its scripts can't be read")?
            }
        })
    }
}

/// Those that run when it comes or goes itself, and those that run when others do.
const RPM_SCRIPTS: [&str; 3] = ["--scripts", "--triggers", "--filetriggers"];
const DEB_SCRIPTS: [&str; 5] = ["preinst", "postinst", "prerm", "postrm", "config"];

/// The version in a tag: `v0.40.1`, `release-1.2`, `box64-0.3`, `x/v2.0-rc.1`.
pub fn tag_version(tag: &str) -> &str {
    let starts = |at: &usize| {
        let before = &tag[..*at];
        let before = before.strip_suffix(['v', 'V']).unwrap_or(before);
        !before.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '.')
    };
    let digits = || tag.match_indices(|c: char| c.is_ascii_digit()).map(|(at, _)| at);
    // `release1.2` has none that starts a word
    digits().find(starts).or_else(|| digits().next()).map_or(tag, |at| &tag[at..])
}

/// What comes before the version in a tag, without a `v`: a repository may release several things.
pub fn tag_prefix(tag: &str) -> &str {
    let before = tag.strip_suffix(tag_version(tag)).unwrap_or_default();
    before.strip_suffix(['v', 'V']).unwrap_or(before)
}

/// Whether a version says that it isn't finished: `2.0-rc.1`, `2.0b3`, `27.0.0-alpha.0.5`. Maintainers forget to tell the
/// server, or call one the latest.
pub fn is_unfinished(version: &str) -> bool {
    let words = ["alpha", "beta", "rc", "pre", "preview", "dev", "nightly", "snapshot", "canary"];
    let version = version.to_lowercase();
    let mut letters = version.split(|c: char| !c.is_ascii_alphabetic());
    // Python's 1.0a1 and 1.0b2, but not OpenSSL's 1.1.1b or a build like 1.2-b1234
    let short = version
        .as_bytes()
        .windows(3)
        .any(|w| w[0].is_ascii_digit() && matches!(w[1], b'a' | b'b') && w[2].is_ascii_digit());
    short || letters.any(|w| words.contains(&w))
}

/// Whether two versions are the same one: packages may not have `1.2-rc.1`, and say `1.2~rc1` or `1.2_rc1` instead.
pub fn is_same(a: &str, b: &str) -> bool {
    let kind = |c: char| (c.is_ascii_digit(), c.is_alphabetic());
    let parts = |v: &str| -> Vec<String> {
        let chars: Vec<char> = v.chars().collect();
        let words = chars.chunk_by(|a, b| kind(*a) == kind(*b)).filter(|w| w[0].is_alphanumeric());
        words.map(|w| w.iter().collect()).collect()
    };
    parts(a) == parts(b)
}

/// Whether a version belongs to a series: 1.9.5 and 1.9 to `1.9`, but not 1.91.
pub fn is_in_series(version: &str, series: &str) -> bool {
    version.strip_prefix(series).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// The first two numbers of a version.
pub fn series(version: &str) -> String {
    let numbers = version.split(|c: char| !c.is_ascii_digit() && c != '.').next().unwrap_or_default();
    numbers.split('.').take(2).collect::<Vec<_>>().join(".")
}

/// The numbers at the start of a version: `0.5.0.r12.gabcdef` and `0.5.0-dev3` come before or after 0.5.0, depending on
/// who counts, and are both 0.5.0 here.
pub fn numbers(version: &str) -> &str {
    let is_number = |w: &&str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_digit());
    let long: usize = version.split('.').take_while(is_number).map(|w| w.len() + 1).sum();
    let rest = version[long.min(version.len())..].bytes().take_while(u8::is_ascii_digit).count();
    version[..(long + rest).min(version.len())].trim_end_matches('.')
}

/// Whether it is the date of a release, as in `2024.1`.
pub fn is_date(version: &str) -> bool {
    let first = version.split(|c: char| !c.is_ascii_digit()).next().unwrap_or_default();
    first.parse::<u64>().is_ok_and(|n| n >= 1900)
}

/// A package's version without the packager's part: `1:0.40.1-1` is `0.40.1`.
pub fn upstream(version: &str) -> &str {
    let version = version.split_once(':').map_or(version, |(_, v)| v);
    version.rsplit_once('-').map_or(version, |(v, _)| v)
}

/// Starts this program again as root to install the files. What was checked belongs to the user, who (or
/// whose programs) could still change it; so root takes its own copy and compares it.
pub fn hand_over(files: &[(String, std::path::PathBuf)]) -> Result<bool> {
    let mut command = if is_root() {
        Command::new(std::env::current_exe()?)
    } else {
        let tool =
            ["sudo", "doas", "run0"].into_iter().find(|x| in_path(x)).context("sudo is needed to install packages")?;
        let mut c = Command::new(tool);
        c.arg(std::env::current_exe()?);
        c
    };
    command.arg("install-checked");
    for (sha256, path) in files {
        command.arg(format!("{sha256}={}", path.display()));
    }
    Ok(command.status()?.success())
}

fn is_root() -> bool {
    std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0)
}

fn in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// The root half of `hand_over`.
pub fn install_checked(files: &[String]) -> Result<bool> {
    ensure!(is_root(), "this part of tagalong runs as root; use tagalong add or tagalong update");
    let family = Family::detect()?;
    // One at a time, as with the package manager itself: it would take the other one's files away
    let lock = std::fs::File::create("/run/tagalong.lock")?;
    lock.lock()?;
    let place = Path::new("/var/cache/tagalong");
    let _ = std::fs::remove_dir_all(place);
    std::fs::create_dir_all(place)?;
    let done = (|| {
        let mut copies = Vec::new();
        for file in files {
            let (sha256, from) = file.split_once('=').context("a file without its checksum")?;
            let from = Path::new(from);
            let to = place.join(from.file_name().context("not a file")?);
            copy_checked(from, &to, sha256)?;
            copies.push(to);
        }
        let mut these = Vec::new();
        for file in &copies {
            let meta = family.read(file)?;
            let than = match family.installed(&meta.name)? {
                Some(have) if have == meta.version => Than::Same,
                Some(have) if family.newer(&have, &meta.version)? => Than::Newer,
                _ => Than::Older,
            };
            these.push((file.as_path(), than));
        }
        let zypper = !Path::new("/usr/bin/dnf").exists() && Path::new("/usr/bin/zypper").exists();
        for argv in family.install(&these, zypper) {
            let status = tool(&argv[0]).args(&argv[1..]).env_remove("TAGALONG").status()?;
            if !went_well(status.code(), argv[0] == "zypper") {
                return Ok(false);
            }
        }
        Ok(true)
    })();
    let _ = std::fs::remove_dir_all(place);
    done
}

/// zypper has more to say than yes and no: it installed the package, and you should restart something (102, 103), or
/// a repository couldn't be reached meanwhile (106).
pub fn went_well(code: Option<i32>, zypper: bool) -> bool {
    matches!((code, zypper), (Some(0), _) | (Some(102 | 103 | 106), true))
}

/// The copy is compared, and not what it was made from: that could change in between.
pub fn copy_checked(from: &Path, to: &Path, sha256: &str) -> Result<()> {
    // A pipe with nothing in it would keep root waiting
    const DONT_WAIT: i32 = 0o4000;
    let mut file = std::fs::File::options().read(true).custom_flags(DONT_WAIT).open(from)?;
    ensure!(file.metadata()?.is_file(), "{} isn't a file any more", from.display());
    std::io::copy(&mut file, &mut std::fs::File::create_new(to)?)?;
    ensure!(sha256_of(to)? == sha256, "{} changed after it was checked", from.display());
    Ok(())
}
