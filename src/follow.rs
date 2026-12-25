//! Following a repository: which packages, whether they may be trusted, whether they are newer.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::brings::{Brings, Finding};
use crate::github::{Asset, Forge, Release, Repo, TagRef};
use crate::package::{Family, Meta, System, tag_version, upstream};
use crate::proof::{self, Level, Signer, TagCheck, Trust};
use crate::store::Followed;

/// A package whose file was checked, ready to be handed over.
#[derive(Debug, Clone)]
pub struct Checked {
    pub meta: Meta,
    pub path: PathBuf,
    pub sha256: String,
    pub level: Level,
}

pub struct Desk<'a> {
    pub forge: &'a dyn Forge,
    pub family: Family,
    pub system: &'a dyn System,
    pub machine: &'a str,
    pub downloads: PathBuf,
    pub fetch_trust: Box<dyn Fn() -> Result<Trust> + 'a>,
    pub trust: OnceCell<Trust>,
}

/// What a checked package brings, next to what is installed.
pub struct Look {
    pub all: Brings,
    /// Only for an update: what the installed version doesn't have.
    pub new: Option<Vec<Finding>>,
    pub script_changed: bool,
}

/// What `add` found out about a repository's newest release.
pub struct Offer {
    pub repo: Repo,
    pub tag: String,
    pub signer: Option<Signer>,
    /// Why nobody can be named, if so.
    pub unsigned: String,
    pub packages: Vec<Checked>,
}

impl Offer {
    pub fn level(&self) -> Level {
        self.packages.iter().map(|p| p.level).min().unwrap_or(Level::Checksum)
    }
}

fn no_release(repo: &Repo) -> String {
    let hint = if repo.private { ", or the token may not read its contents" } else { "" };
    format!("{} has no release{hint}", repo.full_name)
}

/// `owner/name`, also from an address.
pub fn repo_name(text: &str) -> Result<String> {
    let name = text.trim().trim_end_matches('/').trim_end_matches(".git");
    let name = name.split_once("github.com/").map_or(name, |(_, rest)| rest);
    let parts: Vec<&str> = name.split('/').collect();
    let fine = |p: &str| {
        !p.is_empty() && !p.starts_with('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    ensure!(
        parts.len() >= 2 && parts[..2].iter().all(|p| fine(p)),
        "{text:?} is no repository; it looks like owner/name"
    );
    Ok(format!("{}/{}", parts[0], parts[1]))
}

impl Desk<'_> {
    fn trust(&self) -> Result<&Trust> {
        if self.trust.get().is_none() {
            let _ = self.trust.set((self.fetch_trust)()?);
        }
        Ok(self.trust.get().expect("just set"))
    }

    fn files<'r>(&self, repo: &str, release: &'r Release) -> Result<Vec<&'r Asset>> {
        let files = self.family.choose(&release.assets, self.machine);
        if files.is_empty() {
            let mut kinds: Vec<&str> = [Family::Pacman, Family::Deb, Family::Rpm]
                .into_iter()
                .filter(|f| !f.choose(&release.assets, self.machine).is_empty())
                .map(Family::words)
                .collect();
            if release.assets.iter().any(|a| a.name.ends_with(".tar.gz") || a.name.ends_with(".tar.xz")) {
                kinds.push("archive");
            }
            let has =
                if kinds.is_empty() { "nothing to install".into() } else { format!("only: {}", kinds.join(", ")) };
            bail!("{repo} {} has no {} for {}. It has {has}", release.tag_name, self.family.words(), self.machine);
        }
        Ok(files)
    }

    /// Downloads a file unless it is there, and compares it with the checksums there are.
    fn fetch(&self, repo: &str, release: &Release, asset: &Asset) -> Result<(PathBuf, String)> {
        let fine = |s: &str| !s.contains(['/', '\0', '\n']) && !s.starts_with(['.', '-']);
        ensure!(fine(&asset.name), "{:?} is no name for a file", asset.name);
        let dir = self.downloads.join(repo.replace('/', "_")).join(release.tag_name.replace('/', "_"));
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&dir)?;
        let path = dir.join(&asset.name);
        let sums = release.assets.iter().find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS"));
        ensure!(
            sums.is_some() || asset.sha256().is_some(),
            "there is no checksum for {} to compare it with",
            asset.name
        );

        let sha256 = match std::fs::read(&path).map(|d| hex::encode(Sha256::digest(d))) {
            Ok(have) if asset.sha256() == Some(have.as_str()) => have,
            _ => {
                let part = dir.join("download.part");
                let sha256 = self.forge.download(repo, asset, &mut std::fs::File::create(&part)?)?;
                std::fs::rename(&part, &path)?;
                sha256
            }
        };
        if let Some(said) = asset.sha256() {
            ensure!(sha256 == said, "{} isn't the file that was uploaded: its checksum is another one", asset.name);
        }
        if let Some(sums) = sums {
            let mut text = Vec::new();
            self.forge.download(repo, sums, &mut text)?;
            let text = String::from_utf8_lossy(&text).into_owned();
            let line = |l: &str| {
                l.split_once(char::is_whitespace)
                    .map(|(h, n)| (h.to_lowercase(), n.trim().trim_start_matches('*').to_string()))
            };
            if let Some((said, _)) = text.lines().filter_map(line).find(|(_, n)| *n == asset.name) {
                ensure!(sha256 == said, "{} doesn't match the release's SHA256SUMS", asset.name);
            }
        }
        Ok((path, sha256))
    }

    fn check(&self, repo: &Repo, release: &Release, signed: &TagCheck, asset: &Asset) -> Result<Checked> {
        let (path, sha256) = self.fetch(&repo.full_name, release, asset)?;
        let level = match signed {
            TagCheck::Unsigned(_) => Level::Checksum,
            TagCheck::Signed { .. } => {
                proof::check_file(self.forge, repo, &release.tag_name, signed, &asset.name, &sha256, self.trust()?)?
            }
        };
        let meta = self.system.read(&path)?;
        Ok(Checked { meta, path, sha256, level })
    }

    /// Checks the packages that `pick` names, and those from the same release that they need.
    fn collect(
        &self,
        repo: &Repo,
        release: &Release,
        signed: &TagCheck,
        pick: impl FnOnce(&[String]) -> Result<Vec<String>>,
    ) -> Result<Vec<Checked>> {
        let mut known: Vec<(String, &Asset, Option<Checked>)> = Vec::new();
        for asset in self.files(&repo.full_name, release)? {
            match self.family.guess(&asset.name) {
                Some(name) => known.push((name.to_string(), asset, None)),
                None => {
                    let done = self.check(repo, release, signed, asset)?;
                    known.push((done.meta.name.clone(), asset, Some(done)));
                }
            }
        }
        let names: Vec<String> = known.iter().map(|(n, ..)| n.clone()).collect();
        let mut todo = pick(&names)?;
        let mut out: Vec<Checked> = Vec::new();
        while let Some(name) = todo.pop() {
            if out.iter().any(|c| c.meta.name == name) {
                continue;
            }
            let Some((_, asset, done)) = known.iter().find(|(n, ..)| *n == name) else {
                bail!("{} {} has no package {name}. It has: {}", repo.full_name, release.tag_name, names.join(", "));
            };
            let done = match done {
                Some(done) => done.clone(),
                None => self.check(repo, release, signed, asset)?,
            };
            ensure!(done.meta.name == name, "{} is really the package {}", asset.name, done.meta.name);
            todo.extend(done.meta.needs.iter().filter(|n| names.contains(n)).cloned());
            out.push(done);
        }
        out.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Ok(out)
    }

    /// Looks at a repository's newest release. `key` is a fingerprint you got from the maintainer.
    pub fn offer(&self, name: &str, signer: Option<&str>, key: Option<&str>, packages: &[String]) -> Result<Offer> {
        let repo = self.forge.repo(name)?;
        let release = self.forge.latest(&repo.full_name)?.with_context(|| no_release(&repo))?;
        self.files(&repo.full_name, &release)?; // before anything else is asked
        let tag = self.forge.tag(&repo.full_name, &release.tag_name)?;
        let keys = match &tag {
            TagRef::Annotated(t) if !t.signature.is_empty() => self.forge.keys(signer.unwrap_or(&repo.owner.login))?,
            _ => String::new(),
        };
        let signed = proof::check_tag(&release.tag_name, &tag, &keys, key)?;
        let own = repo.full_name.split('/').nth(1).unwrap_or_default().to_lowercase();
        let packages = self.collect(&repo, &release, &signed, |names| {
            if !packages.is_empty() {
                return Ok(packages.to_vec());
            }
            let mut have = Vec::new();
            for n in names {
                if self.system.installed(n)?.is_some() {
                    have.push(n.clone());
                }
            }
            if !have.is_empty() {
                return Ok(have);
            }
            match names.iter().find(|n| n.to_lowercase() == own) {
                Some(n) => Ok(vec![n.clone()]),
                None if names.len() == 1 => Ok(names.to_vec()),
                None => bail!("{} has several packages: {}. Choose with --package", repo.full_name, names.join(", ")),
            }
        })?;
        let (signer, unsigned) = match signed {
            TagCheck::Signed { by, .. } if packages.iter().all(|p| p.level > Level::Checksum) => {
                (Some(by), String::new())
            }
            TagCheck::Signed { .. } => {
                let how =
                    if repo.private { "immutable releases do" } else { "immutable releases or build attestations do" };
                let why = "its tag is signed, but GitHub signed nothing that links the files to it";
                (None, format!("{why} ({how} that)"))
            }
            TagCheck::Unsigned(why) => (None, why),
        };
        Ok(Offer { repo, tag: release.tag_name, signer, unsigned, packages })
    }

    /// The version of the newest release and the one you have, if it is newer. Nothing is checked yet.
    pub fn newer(&self, f: &Followed) -> Result<Option<(String, String)>> {
        let Some(tag) = self.forge.latest_tag(&f.repo)? else { return Ok(None) };
        let mut have: Option<String> = None;
        for p in &f.packages {
            let Some(v) = self.system.installed(p)? else { continue };
            // the oldest decides: an update may have stopped halfway
            if have.as_deref().map_or(Ok(true), |h| self.system.newer(h, &v))? {
                have = Some(v);
            }
        }
        let version = tag_version(&tag);
        let newer = match &have {
            None => false, // removed by hand: it isn't brought back
            Some(have) => self.system.newer(version, upstream(have))?,
        };
        Ok(newer.then(|| (version.to_string(), have.unwrap_or_default())))
    }

    /// Checks a newer release as strictly as the first one.
    pub fn update(&self, f: &Followed, keys: &str) -> Result<Vec<Checked>> {
        let repo = &self.forge.repo(&f.repo)?;
        ensure!(
            repo.id == f.id,
            "{} is another repository now than the one you followed. If that's right, remove it and add it again",
            f.repo
        );
        let release = &self.forge.latest(&repo.full_name)?.with_context(|| no_release(repo))?;
        let signed = match &f.key {
            None => TagCheck::Unsigned(String::new()),
            Some(key) => {
                let tag = self.forge.tag(&repo.full_name, &release.tag_name)?;
                match proof::check_tag(&release.tag_name, &tag, keys, Some(key))? {
                    TagCheck::Unsigned(why) => bail!("{why}, but the releases before were signed with {key}"),
                    signed => signed,
                }
            }
        };
        let mut want = Vec::new();
        for p in &f.packages {
            if self.system.installed(p)?.is_some() {
                want.push(p.clone());
            }
        }
        let packages = self.collect(repo, release, &signed, |_| Ok(want))?;
        for p in &packages {
            ensure!(
                p.level >= f.proof,
                "{} {} is {}. Before, it was {}. If the maintainer changed that on purpose, add the repository again",
                p.meta.name,
                p.meta.version,
                p.level.words(),
                f.proof.words()
            );
        }
        self.only_newer(packages)
    }

    pub fn look(&self, p: &Checked) -> Result<Look> {
        let all = Brings::of(&self.system.contents(&p.path)?);
        let Some(have) = self.system.installed(&p.meta.name)? else {
            return Ok(Look { all, new: None, script_changed: false });
        };
        let old = Brings::of(&self.system.installed_contents(&p.meta.name, &have)?);
        Ok(Look { new: Some(all.since(&old)), script_changed: all.script_changed(&old), all })
    }

    /// Leaves out what is installed already, and refuses to go back.
    pub fn only_newer(&self, packages: Vec<Checked>) -> Result<Vec<Checked>> {
        let mut out = Vec::new();
        for p in packages {
            if let Some(have) = self.system.installed(&p.meta.name)? {
                ensure!(
                    !self.system.newer(&have, &p.meta.version)?,
                    "{} {} is older than the {have} you have",
                    p.meta.name,
                    p.meta.version
                );
                if have == p.meta.version {
                    continue;
                }
            }
            out.push(p);
        }
        Ok(out)
    }
}

pub fn clean(downloads: &Path) {
    let _ = std::fs::remove_dir_all(downloads);
}
