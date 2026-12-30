//! Which versions there are, and staying with one: what you have, all of 1.9, or only 1.9.5.
//!
//! In `repos.toml` that is the `series`: `1.9`, or `=1.9.5`. A version that you choose passes the same checks as any
//! other. Only that it is older than what you have is no reason to refuse it, since it's you who asks for it.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};

use crate::commands::{Session, given_up, install, show};
use crate::follow::{Checked, Desk, repo_name};
use crate::github::Release;
use crate::keys;
use crate::package::{is_date, is_in_series, is_same, is_unfinished, numbers, tag_prefix, tag_version, upstream};
use crate::proof::Level;
use crate::store::Followed;
use crate::words::plain;

/// The first tagalong that knows what this is. Whoever goes back to an older one needs another way out of it.
const SINCE: &str = "0.9.0";

/// As many versions as fit on a screen.
const SOME: usize = 20;

/// What you stay with, in words.
pub fn words(series: &str) -> String {
    series.strip_prefix('=').map_or_else(|| format!("stays with {series}"), |only| format!("stays at {only}"))
}

/// What a version is sorted by: its numbers, whether it's finished, and what is left.
fn order(version: &str) -> (Vec<u64>, bool, Vec<(u64, String)>) {
    let numbers = numbers(version);
    let rest = version[numbers.len()..].split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
    (
        numbers.split('.').map(|n| n.parse().unwrap_or(u64::MAX)).collect(),
        !is_unfinished(version),
        rest.map(|w| (w.trim_start_matches(|c: char| c.is_ascii_alphabetic()).parse().unwrap_or(0), w.into()))
            .collect(),
    )
}

/// A version that you chose, before it is installed.
pub struct Chosen {
    /// What you follow from then on.
    pub with: Followed,
    pub tag: String,
    /// None: you have it already.
    pub packages: Option<Vec<Checked>>,
}

impl Desk<'_> {
    /// The last releases, the highest version first. If a repository releases several things, only those count that are
    /// named like the one that the server calls the latest.
    pub fn versions(&self, repo: &str) -> Result<Vec<Release>> {
        let mut all = self.forge.history(repo)?;
        if let Some(latest) = self.forge.latest_tag(repo)? {
            let dated = is_date(tag_version(&latest));
            all.retain(|r| {
                tag_prefix(&r.tag_name) == tag_prefix(&latest) && is_date(tag_version(&r.tag_name)) == dated
            });
        }
        all.retain(|r| plain(&r.tag_name) == r.tag_name);
        all.sort_by_cached_key(|r| std::cmp::Reverse(order(tag_version(&r.tag_name))));
        Ok(all)
    }

    /// The tag of exactly this version, which may be older than those that are listed.
    pub fn exactly(&self, repo: &str, version: &str) -> Result<Option<String>> {
        let all = self.versions(repo)?;
        if let Some(it) = all.iter().find(|r| is_same(tag_version(&r.tag_name), version)) {
            return Ok(Some(it.tag_name.clone()));
        }
        let Some(like) = all.first().map(|r| r.tag_name.as_str()) else { return Ok(None) };
        let tag = format!("{}{version}", like.strip_suffix(tag_version(like)).unwrap_or_default());
        Ok(self.forge.release(repo, &tag)?.filter(|r| !r.draft).map(|r| r.tag_name))
    }
}

impl Session<'_> {
    pub fn versions_json(&self, repo: &str) -> Result<Value> {
        let followed = self.store.find(repo);
        let name = followed.as_ref().map_or_else(|_| repo_name(repo), |f| Ok(f.repo.clone()))?;
        let followed = followed.ok();
        let tried = followed.map(|f| self.desk.tried(f)).transpose()?.flatten().is_some();
        let have = followed.map(|f| self.desk.have(f)).transpose()?.flatten().filter(|_| !tried);
        let one = |r: &Release| {
            let version = tag_version(&r.tag_name);
            json!({
                "version": version, "tag": r.tag_name, "day": r.day(),
                "finished": !r.prerelease && !is_unfinished(version),
                "installed": have.as_ref().is_some_and(|(have, _)| is_same(upstream(have), version)),
                "for_this_system": self.desk.files(&name, r).is_ok(),
            })
        };
        let versions: Vec<Value> = self.desk.versions(&name)?.iter().map(one).collect();
        Ok(json!({"repo": name, "series": followed.and_then(|f| f.series.clone()), "versions": versions}))
    }

    pub fn versions(&self, repo: &str, all: bool, json: bool) -> Result<u8> {
        let found = self.versions_json(repo)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&found)?);
            return Ok(0);
        }
        let (name, series) = (found["repo"].as_str().unwrap_or_default(), found["series"].as_str());
        let versions = found["versions"].as_array().map(Vec::as_slice).unwrap_or_default();
        ensure!(!versions.is_empty(), "{name} has no release");
        println!("{name}{}", series.map(|s| format!(" {}", words(s))).unwrap_or_default());
        let some = if all { versions.len() } else { SOME.min(versions.len()) };
        let wide = versions[..some].iter().filter_map(|v| v["version"].as_str()).map(str::len).max().unwrap_or(0);
        for v in &versions[..some] {
            let notes = [
                (v["installed"] == true, "you have this one"),
                (v["finished"] == false, "not finished"),
                (v["for_this_system"] == false, "nothing for your system"),
            ];
            let notes: Vec<&str> = notes.iter().filter(|(is, _)| *is).map(|(_, words)| *words).collect();
            let word = |key: &str| v[key].as_str().unwrap_or_default();
            println!(
                "{}",
                format!("  {:<wide$}  {:<10}  {}", word("version"), word("day"), notes.join(", ")).trim_end()
            );
        }
        if some < versions.len() {
            println!("  and {} older ones: --all", versions.len() - some);
        }
        Ok(0)
    }

    /// Stays with a version, and installs it if that isn't what you have.
    pub fn pin(&mut self, repo: &str, version: Option<&str>, only: bool, dry_run: bool) -> Result<u8> {
        let f = self.store.find(repo)?.clone();
        let chosen = self.choose(&f, version, only, dry_run)?;
        let series = chosen.with.series.clone().unwrap_or_default();
        if dry_run {
            println!("Checked, nothing is changed.");
            return Ok(0);
        }
        if let Some(packages) = &chosen.packages
            && !install(packages, &self.desk, false)?
        {
            return Ok(1);
        }
        let level = chosen.packages.iter().flatten().map(|p| p.level).min();
        self.store.put(Followed { trying: None, ..chosen.with }, None)?;
        if let Some(level) = level {
            self.store.proved(&f.repo, level)?;
        }
        let more = match series.starts_with('=') {
            true => String::new(),
            false => format!(": {} now, and what is still to come in it", plain(tag_version(&chosen.tag))),
        };
        println!("{} {}{more}. To go on with the newest: {}", f.short(), words(&series), self.way_on(&f, &chosen.tag)?);
        Ok(0)
    }

    pub fn way_on(&self, f: &Followed, tag: &str) -> Result<String> {
        let too_old = f.packages.iter().any(|p| p == "tagalong") && self.desk.system.newer(SINCE, tag_version(tag))?;
        Ok(if too_old {
            format!("tagalong add https://{} (this one doesn't know unpin)", f.repo)
        } else {
            format!("tagalong unpin {}", f.short())
        })
    }

    /// Finds what somebody means by a version, and checks it.
    pub fn choose(&self, f: &Followed, version: Option<&str>, only: bool, dry_run: bool) -> Result<Chosen> {
        let short = f.short();
        let (have, _) = self.desk.have(f)?.with_context(|| {
            let series = version.map(|v| format!(" --series {v}")).unwrap_or_default();
            format!("nothing of it is installed. To install it: tagalong add https://{}{series}", f.repo)
        })?;
        let tried = self.desk.tried(f)?;
        let Some(version) = version else {
            if let Some(t) = tried {
                bail!("what you have isn't a release. Say which one you want: tagalong pin {short} {}", t.after);
            }
            let version = upstream(&have);
            let with = Followed { series: Some(format!("={version}")), ..f.clone() };
            return Ok(Chosen { with, tag: version.into(), packages: None });
        };
        let version = version.trim_start_matches(['v', 'V']);
        ensure!(
            version.starts_with(|c: char| c.is_ascii_digit()) && plain(version) == version,
            "{version:?} is no version. One looks like 1.9.5, or 1.9 for all of 1.9"
        );
        // 1.9 is all of 1.9, if there is more in it than that one
        let others = |r: &Release| {
            let its = tag_version(&r.tag_name);
            is_in_series(its, version) && !is_same(its, version) && !r.prerelease && !is_unfinished(its)
        };
        let all = !only && self.desk.versions(&f.repo)?.iter().any(others);
        let series = if all { version.to_string() } else { format!("={version}") };
        let (tag, _) = self.desk.newest(&f.repo, None, Some(&series))?.with_context(|| {
            format!("there is no release {}. To see which there are: tagalong versions {short}", plain(version))
        })?;
        let with = Followed { series: Some(series), ..f.clone() };
        println!(
            "{} {}{}",
            f.repo,
            plain(&tag),
            if all { format!(", the newest of {version}") } else { String::new() }
        );
        let packages = if tried.is_none() && is_same(upstream(&have), tag_version(&tag)) {
            println!("  You have that one.");
            None
        } else {
            Some(self.check_chosen(&with, &tag, dry_run)?)
        };
        Ok(Chosen { with, tag, packages })
    }

    fn check_chosen(&self, with: &Followed, tag: &str, dry_run: bool) -> Result<Vec<Checked>> {
        let fresh = with.key.as_deref().map(|id| self.renew(&with.repo, &with.account(), id)).transpose()?;
        let key = fresh.as_ref().map(|k| k.armored.as_str()).unwrap_or_default();
        // The maintainer may have signed less at that time. Then you are asked, and nothing at all is still too little
        let least =
            if with.key.is_some() && Level::Release.is_less_than(with.proof) { Level::Release } else { with.proof };
        let (packages, _) =
            self.desk.newest_packages(&Followed { proof: least, ..with.clone() }, key, None).map_err(|e| {
                let revoked = with.key.as_deref().and_then(|id| keys::revoked(key, id));
                revoked.map_or(e, |r| anyhow!(given_up(&with.repo, &r)))
            })?;
        let (mut more, mut older) = (false, None);
        for p in &packages {
            println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
            if p.level.is_less_than(with.proof) {
                println!("    ⚠ that proves less than what you have, which is {}", with.proof.words());
                more = true;
            }
            // Where only the tag is signed, somebody could have put another version there
            let says = upstream(&p.meta.version);
            ensure!(
                numbers(says) == numbers(tag_version(tag)),
                "{} says it is version {}, and not {}",
                p.meta.name,
                p.meta.version,
                tag_version(tag)
            );
            more |= show(&self.desk, p);
            if let Some(have) = self.desk.system.installed(&p.meta.name)?
                && self.desk.system.newer(&have, &p.meta.version)?
            {
                older = Some(have);
            }
        }
        if let Some(have) = older {
            println!("  · older than the {have} you have, so what was fixed since then comes back");
        }
        self.agree(packages, more, dry_run)
    }

    /// Goes on with the newest version.
    pub fn unpin(&mut self, repo: &str) -> Result<u8> {
        let f = self.store.find(repo)?.clone();
        let short = f.short();
        if f.series.is_none() {
            println!("{short} isn't pinned.");
            return Ok(0);
        }
        let free = Followed { series: None, ..f.clone() };
        self.store.put(free.clone(), None)?;
        println!("{short} gets the newest version again.");
        // It's done, whether or not somebody answers now
        if let Ok(Some((newest, _))) = self.desk.newer(&free) {
            println!("That is {newest}. To install it: tagalong update {short}");
        }
        Ok(0)
    }
}
