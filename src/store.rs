//! The repositories you follow, and the key you trust for each.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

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
    /// The fingerprint of the key that signs its tags. None: you allowed it without a signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Whose key it is, as the key says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
    /// How well its files could be checked so far. Less than that isn't accepted later.
    pub proof: Level,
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
fn write(path: &Path, text: &str) -> Result<()> {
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

    pub fn put(&mut self, new: Followed, key: Option<&str>) -> Result<()> {
        if let (Some(id), Some(armored)) = (&new.key, key) {
            let keys = self.dir.join("keys");
            std::fs::create_dir_all(&keys)?;
            write(&keys.join(format!("{id}.asc")), armored)?;
        }
        self.repos.retain(|r| !r.repo.eq_ignore_ascii_case(&new.repo));
        self.repos.push(new);
        self.repos.sort_by_key(|r| r.repo.to_lowercase());
        self.save()
    }

    /// The pinned key itself. GitHub isn't asked for it again.
    pub fn key(&self, id: &str) -> Result<String> {
        let path = self.dir.join("keys").join(format!("{id}.asc"));
        std::fs::read_to_string(&path).with_context(|| format!("the key {} can't be read", path.display()))
    }

    /// The repositories of this owner for which you trust a key, and its fingerprint.
    pub fn trusted(&self, owner: &str) -> Vec<(&str, &str)> {
        let theirs = |f: &&Followed| f.repo.split('/').next().is_some_and(|o| o.eq_ignore_ascii_case(owner));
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
