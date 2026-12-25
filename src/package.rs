//! The system's own package manager: which files are for it, what is in them, and handing them over.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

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

fn run<S: AsRef<OsStr>>(argv: &[S]) -> Result<Option<String>> {
    let program = argv[0].as_ref();
    let out = Command::new(program)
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
        let other = |name: &str| {
            let mine = MACHINES.iter().filter(|(m, _)| *m == machine).any(|(_, x)| x.iter().any(|t| name.contains(t)));
            !mine && MACHINES.iter().any(|(_, x)| x.iter().any(|t| name.contains(t)))
        };
        assets.iter().filter(|a| self.is_for(&a.name) && !other(&a.name.to_lowercase())).collect()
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

    fn install(self, files: &[&Path]) -> Command {
        let zypper = self == Self::Rpm && !Path::new("/usr/bin/dnf").exists() && Path::new("/usr/bin/zypper").exists();
        let argv: &[&str] = match self {
            Self::Pacman => &["pacman", "-U"],
            Self::Deb => &["apt-get", "install"],
            Self::Rpm if zypper => &["zypper", "install", "--allow-unsigned-rpm"],
            Self::Rpm => &["dnf", "install"],
        };
        let mut command = Command::new(argv[0]);
        command.args(&argv[1..]).args(files);
        command
    }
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
}

/// The version in a tag: `v0.40.1`, `release-1.2`, `chimp-0.10.2`.
pub fn tag_version(tag: &str) -> &str {
    tag.find(|c: char| c.is_ascii_digit()).map_or(tag, |at| &tag[at..])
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
    std::fs::metadata("/proc/self").is_ok_and(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
}

fn in_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
}

/// The root half of `hand_over`.
pub fn install_checked(files: &[String]) -> Result<bool> {
    ensure!(is_root(), "this part of tagalong runs as root; use tagalong add or tagalong update");
    let family = Family::detect()?;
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
        let paths: Vec<&Path> = copies.iter().map(|p| p.as_path()).collect();
        Ok(family.install(&paths).env_remove("TAGALONG").status()?.success())
    })();
    let _ = std::fs::remove_dir_all(place);
    done
}

pub fn copy_checked(from: &Path, to: &Path, sha256: &str) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::{Read, Write};
    let (mut source, mut target) = (std::fs::File::open(from)?, std::fs::File::create_new(to)?);
    let (mut hash, mut part) = (Sha256::new(), vec![0; 1 << 16]);
    loop {
        let n = source.read(&mut part)?;
        if n == 0 {
            break;
        }
        hash.update(&part[..n]);
        target.write_all(&part[..n])?;
    }
    if hex::encode(hash.finalize()) != sha256 {
        bail!("{} changed after it was checked", from.display());
    }
    Ok(())
}
