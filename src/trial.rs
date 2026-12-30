//! What lies between two releases: the packages that a workflow built from the newest commit.
//!
//! The key you trust has to have signed that commit. GitHub says which files were built from it, as it does with the
//! record of a build. A release still counts for more, because its maintainer meant others to have it. So this is
//! only installed when you ask for it, and the next release takes its place.

use std::io::Read;

use anyhow::{Context, Result, bail, ensure};

use crate::follow::{Checked, Desk, is_file_name, sha256_of};
use crate::github::{Asset, Commit, LARGEST};
use crate::keys::Signer;
use crate::package::Family;
use crate::proof::{Level, check_commit};
use crate::store::Followed;

/// The commit that is tried.
pub struct Newest {
    pub branch: String,
    pub commit: Commit,
    pub by: Signer,
    /// So many newer ones aren't signed with the key.
    pub passed_over: usize,
}

impl Desk<'_> {
    /// The newest commit on a branch that the key you trust signed. `keys` has that key, as it is now.
    pub fn newest_commit(&self, f: &Followed, keys: &str, branch: Option<&str>) -> Result<Newest> {
        let repo = self.same_repo(f)?;
        let branch = branch.unwrap_or(&repo.default_branch).to_string();
        let commits = self.forge.commits(&f.repo, &branch)?;
        let (mut why, many) = (None, commits.len());
        for (passed_over, commit) in commits.into_iter().enumerate() {
            match check_commit(&commit, keys) {
                Ok(Some(by)) if f.key.as_ref() == Some(&by.fingerprint) => {
                    return Ok(Newest { branch, commit, by, passed_over });
                }
                Ok(_) => {}
                Err(e) => why = why.or(Some(format!("; {e:#}"))),
            }
        }
        let why = why.unwrap_or_default();
        bail!("none of the last {many} commits on {branch} is signed with the key you trust for {}{why}", f.repo)
    }

    /// Checks the packages in the archives that a workflow kept.
    pub fn unpack(&self, f: &Followed, newest: &Newest, kept: &[Asset]) -> Result<Vec<Checked>> {
        let mut want = Vec::new();
        for p in &f.packages {
            if self.system.installed(p)?.is_some() {
                want.push(p.clone());
            }
        }
        if want.is_empty() {
            want.clone_from(&f.packages);
        }
        let mut likely: Vec<&Asset> = kept.iter().collect();
        likely.sort_by_key(|a| self.family.guess_at(&a.name, self.machine));
        let mut found: Vec<Checked> = Vec::new();
        for archive in likely {
            self.open(f, newest, archive, &mut found)?;
            let is_there = |name: &String| found.iter().any(|c| c.meta.name == *name);
            // One of ours may need another one of ours, which may be in an archive of its own
            let ours = |need: &&String| want.iter().any(|w| need.starts_with(w.as_str()));
            let needs = found.iter().filter(|c| want.contains(&c.meta.name)).flat_map(|c| &c.meta.needs);
            if want.iter().all(is_there) && needs.filter(ours).all(is_there) {
                break;
            }
        }
        let mut out: Vec<Checked> = Vec::new();
        while let Some(name) = want.pop() {
            if out.iter().any(|c| c.meta.name == name) {
                continue;
            }
            let one = found.iter().find(|c| c.meta.name == name).with_context(|| self.missing(&name, newest, kept))?;
            want.extend(one.meta.needs.iter().filter(|n| found.iter().any(|c| c.meta.name == **n)).cloned());
            out.push(one.clone());
        }
        out.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Ok(out)
    }

    fn missing(&self, package: &str, newest: &Newest, kept: &[Asset]) -> String {
        let short = newest.commit.short();
        if kept.is_empty() {
            return format!(
                "the workflows for {short} kept no files. They have to upload the packages with actions/upload-artifact"
            );
        }
        let mut names: Vec<&str> = kept.iter().map(|a| a.name.as_str()).collect();
        names.sort_unstable();
        let kind = if self.family == Family::Pacman { "Arch package" } else { self.family.words() };
        format!(
            "there is no {kind} of {package} for {} in what was built from {short}: {}",
            self.machine,
            names.join(", ")
        )
    }

    /// Takes the packages for this system out of one archive.
    fn open(&self, f: &Followed, newest: &Newest, archive: &Asset, found: &mut Vec<Checked>) -> Result<()> {
        let dir = self.folder(&f.repo, &newest.commit.sha)?;
        let zip = dir.join("archive.part");
        let said = archive.sha256().with_context(|| format!("GitHub has no checksum for {}", archive.name))?;
        let sha256 = self.forge.archive(&f.repo, archive, &mut std::fs::File::create(&zip)?)?;
        ensure!(sha256 == said, "{} isn't what the workflow kept: its checksum is another one", archive.name);
        let broken = || format!("{} can't be unpacked", archive.name);
        let mut files = zip::ZipArchive::new(std::fs::File::open(&zip)?).with_context(broken)?;
        let mut left = LARGEST; // for all of them
        for at in 0..files.len() {
            let file = files.by_index(at).with_context(broken)?;
            // it may be in a folder, whose name says nothing
            let name = file.name().with_context(broken)?.rsplit('/').next().unwrap_or_default().to_string();
            let as_asset = Asset { name: name.clone(), ..archive.clone() };
            let ours = !self.family.choose(std::slice::from_ref(&as_asset), self.machine).is_empty();
            let path = dir.join(&name);
            if !file.is_file() || !ours || found.iter().any(|c| c.path == path) {
                continue;
            }
            ensure!(is_file_name(&name), "{name:?} in {} is no name for a file", archive.name);
            let size = std::io::copy(&mut file.take(left + 1), &mut std::fs::File::create(&path)?);
            left = left.checked_sub(size.with_context(broken)?).with_context(|| format!("{name} is too large"))?;
            let (level, by) = (Level::Build, Some(newest.by.clone()));
            let (meta, sha256) = (self.system.read(&path)?, sha256_of(&path)?);
            found.push(Checked { meta, sha256, path, level, by, promised: None });
        }
        std::fs::remove_file(&zip)?;
        Ok(())
    }
}
