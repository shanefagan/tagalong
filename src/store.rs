//! The repositories you follow, and the key you trust for each.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::follow::repo_name;
use crate::forges::{GITHUB, owner as owner_of, split};
use crate::keys;
use crate::proof::Level;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Followed {
    pub repo: String,
    /// GitHub's number for it: a name can be given up and taken by somebody else.
    pub id: u64,
    /// Questions about it need a token.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    pub packages: Vec<String>,
    /// You stay with these versions: `1.9`, or only with `=1.9.5`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    /// The fingerprint of the key that signs its tags. None: you allowed it without a signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Whose key it is, as the key says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
    /// The account in which the key was found, if it was in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// How well its files could be checked so far. Less than that isn't accepted later.
    pub proof: Level,
    /// You have something that isn't released yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trying: Option<Trying>,
}

/// What `tagalong try` installed. It has the version of the last release, or of the next one, so the version alone
/// doesn't say whether a release is newer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trying {
    pub commit: String,
    pub branch: String,
    /// The version of the package. If another one is installed, this is over.
    pub version: String,
    /// The version of the newest release then. A newer one replaces it.
    pub after: String,
}

impl Followed {
    /// Where to look for the key.
    pub fn account(&self) -> String {
        self.account.clone().unwrap_or_else(|| owner_of(&self.repo))
    }

    /// The end of its address, which is enough for the commands.
    pub fn short(&self) -> &str {
        self.repo.rsplit('/').next().unwrap_or_default()
    }

    /// The version, if you stay with a single one.
    pub fn only(&self) -> Option<&str> {
        self.series.as_deref()?.strip_prefix('=')
    }

    /// Nothing newer will do, as long as you stay with a single version.
    pub fn is_free(&self) -> Result<()> {
        let Some(only) = self.only() else { return Ok(()) };
        bail!("you stay at {only}. If you want something newer, first: tagalong unpin {}", self.short())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "repo")]
    repos: Vec<Followed>,
}

pub struct Store {
    dir: PathBuf,
    pub repos: Vec<Followed>,
}

fn base(var: &str, home: &str) -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(var).map(PathBuf::from).filter(|d| d.is_absolute()) {
        return Ok(dir.join("tagalong"));
    }
    Ok(PathBuf::from(std::env::var_os("HOME").context("HOME isn't set")?).join(home).join("tagalong"))
}

pub fn config_dir() -> Result<PathBuf> {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn cache_dir() -> Result<PathBuf> {
    base("XDG_CACHE_HOME", ".cache")
}

/// Writes next to the file and renames, so that a crash leaves the old one.
pub fn write(path: &Path, text: &str) -> Result<()> {
    let new = path.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path).with_context(|| format!("{} can't be written", path.display()))
}

impl Store {
    pub fn open() -> Result<Self> {
        Self::at(config_dir()?)
    }

    pub fn at(dir: PathBuf) -> Result<Self> {
        let path = dir.join("repos.toml");
        let repos = match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml::from_str::<File>(&text).with_context(|| format!("{} can't be understood", path.display()))?.repos
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("{} can't be read", path.display())),
        };
        // 0.1 only knew GitHub, and left that out
        let mut repos: Vec<Followed> = repos;
        for r in repos.iter_mut().filter(|r| !split(&r.repo).0.contains('.')) {
            r.repo = format!("{GITHUB}/{}", r.repo);
        }
        Ok(Self { dir, repos })
    }

    pub fn save(&self) -> Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let text = toml::to_string(&File { repos: self.repos.clone() })?;
        write(&self.dir.join("repos.toml"), &format!("# Written by tagalong add and remove.\n\n{text}"))
    }

    pub fn get(&self, repo: &str) -> Option<&Followed> {
        self.repos.iter().find(|r| r.repo.eq_ignore_ascii_case(repo))
    }

    /// One that you follow, by its address or the end of it, as long as that fits only one.
    pub fn find(&self, text: &str) -> Result<&Followed> {
        if let Some(it) = repo_name(text).ok().and_then(|name| self.get(&name)) {
            return Ok(it);
        }
        let end = format!("/{}", text.to_lowercase());
        let fits: Vec<&Followed> = self.repos.iter().filter(|r| r.repo.to_lowercase().ends_with(&end)).collect();
        match fits[..] {
            [it] => Ok(it),
            [] => bail!("you don't follow {text}"),
            _ => bail!("{text} could be {}", fits.iter().map(|r| r.repo.as_str()).collect::<Vec<_>>().join(" or ")),
        }
    }

    pub fn put(&mut self, new: Followed, key: Option<&str>) -> Result<()> {
        if let (Some(id), Some(armored)) = (&new.key, key) {
            self.keep_key(id, armored)?;
        }
        self.repos.retain(|r| !r.repo.eq_ignore_ascii_case(&new.repo));
        self.repos.push(new);
        self.repos.sort_by_key(|r| r.repo.to_lowercase());
        self.save()
    }

    /// Remembers what you try, or that you don't any more.
    pub fn try_out(&mut self, repo: &str, what: Option<Trying>) -> Result<()> {
        if let Some(f) = self.repos.iter_mut().find(|f| f.repo == repo) {
            f.trying = what;
        }
        self.save()
    }

    /// What was installed proves this much. From now on nothing less will do.
    pub fn proved(&mut self, repo: &str, level: Level) -> Result<()> {
        let mut better = false;
        for f in self.repos.iter_mut().filter(|f| f.repo == repo && f.key.is_some()) {
            better = f.proof != level && !level.is_less_than(f.proof);
            if better {
                f.proof = level;
            }
        }
        if better { self.save() } else { Ok(()) }
    }

    /// Keeps a key, and what is known about it already: once it is revoked, no other copy of it changes that.
    pub fn keep_key(&self, id: &str, armored: &str) -> Result<()> {
        let keys = self.dir.join("keys");
        std::fs::create_dir_all(&keys)?;
        let known = self.key(id).ok().and_then(|known| keys::renewed(armored, id, &[known]).ok());
        write(&keys.join(format!("{id}.asc")), known.as_deref().unwrap_or(armored))
    }

    /// The key itself, as you accepted it, with what its owner changed since.
    pub fn key(&self, id: &str) -> Result<String> {
        let path = self.dir.join("keys").join(format!("{id}.asc"));
        std::fs::read_to_string(&path).with_context(|| format!("the key {} can't be read", path.display()))
    }

    /// The repositories of this owner for which you trust a key, and its fingerprint.
    pub fn trusted(&self, owner: &str) -> Vec<(&str, &str)> {
        let theirs = |f: &&Followed| owner_of(&f.repo).eq_ignore_ascii_case(owner);
        self.repos.iter().filter(theirs).filter_map(|f| Some((f.repo.as_str(), f.key.as_deref()?))).collect()
    }

    pub fn remove(&mut self, repo: &str) -> Result<bool> {
        let before = self.repos.len();
        self.repos.retain(|r| !r.repo.eq_ignore_ascii_case(repo));
        if self.repos.len() == before {
            return Ok(false);
        }
        self.save()?;
        Ok(true)
    }
}
