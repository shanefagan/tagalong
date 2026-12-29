//! What gets no updates any more, as far as that can be known: a project that its maintainer archived, or a series of
//! versions that the project has left behind. Otherwise it would only be quiet, and look like all is well.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::follow::Desk;
use crate::github::seconds;
use crate::package::tag_version;
use crate::store::{Followed, write};
use crate::words::{day, plain};

const DAY: u64 = 86400;
/// A series that had nothing for so long, while the project went on, may be over. Nobody says so in a way that
/// a program could read.
const QUIET: u64 = 180 * DAY;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "what")]
pub enum Over {
    /// Its maintainer closed the whole project.
    Archived,
    /// It isn't over, but you stay with a single version and there is a newer one.
    Pinned { newest: String },
    Series {
        /// The version of the last release in it, and its day. None: it is too long ago to be found.
        last: Option<String>,
        since: Option<String>,
        /// The newest version of all.
        newest: String,
    },
}

impl Over {
    pub fn words(&self, f: &Followed) -> String {
        let series = f.series.as_deref().unwrap_or_default();
        let (last, since, newest) = match self {
            Over::Archived => {
                return "its maintainer archived it. What you have goes on working, but nobody mends it any more"
                    .into();
            }
            Over::Pinned { newest } => {
                let only = f.only().unwrap_or_default();
                return format!("you stay at {only}, and there is {newest}. To go on: tagalong unpin {}", f.short());
            }
            Over::Series { last, since, newest } => (last, since, newest),
        };
        let last = match (last, since) {
            (Some(last), Some(since)) => format!("the last release of {series} is {last}, from {since}"),
            _ => format!("{series} had no release for a long time"),
        };
        format!(
            "{last}, and the newest version is {newest}. If you are done with {series}: tagalong unpin {}",
            f.short()
        )
    }
}

impl Desk<'_> {
    pub fn over(&self, f: &Followed) -> Result<Option<Over>> {
        let repo = self.forge.repo(&f.repo)?;
        if repo.archived && repo.id == f.id {
            return Ok(Some(Over::Archived));
        }
        let Some(series) = &f.series else { return Ok(None) };
        let Some((newest, _)) = self.newest(&f.repo, None, None)? else { return Ok(None) };
        let version = |tag: &str| plain(tag_version(tag));
        if let Some(only) = f.only() {
            let newer = self.system.newer(tag_version(&newest), only)?;
            return Ok(newer.then(|| Over::Pinned { newest: version(&newest) }));
        }
        let (last, since) = match self.newest(&f.repo, None, Some(series))? {
            None => (None, None),
            Some((last, _)) => {
                let since = self.forge.release(&f.repo, &last)?.and_then(|r| r.day());
                let quiet = since.as_ref().is_some_and(|since| *since < day(seconds() - QUIET));
                if !quiet || !self.system.newer(tag_version(&newest), tag_version(&last))? {
                    return Ok(None);
                }
                (Some(version(&last)), since)
            }
        };
        Ok(Some(Over::Series { last, since, newest: version(&newest) }))
    }
}

/// What was found out about something you follow. It is asked once a week.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Note {
    asked: u64,
    series: Option<String>,
    over: Option<Over>,
    told: bool,
}

/// What is known, in a file that may go at any time.
pub struct Notes {
    path: PathBuf,
    all: BTreeMap<String, Note>,
}

impl Notes {
    pub fn at(path: PathBuf) -> Self {
        let all = std::fs::read(&path).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        Self { path, all }
    }

    /// What was known the last time it was asked.
    pub fn known(&self, f: &Followed) -> Option<&Over> {
        self.all.get(&f.repo).filter(|n| n.series == f.series)?.over.as_ref()
    }

    /// Asks if it's time to. If that doesn't work, it isn't worth a complaint, and is tried again the next time.
    pub fn look(&mut self, desk: &Desk, f: &Followed) -> Option<&Over> {
        let old = self.all.get(&f.repo).filter(|n| n.series == f.series);
        if old.is_none_or(|n| seconds().abs_diff(n.asked) > 7 * DAY)
            && let Ok(over) = desk.over(f)
        {
            let told = old.is_some_and(|n| n.told && n.over == over);
            let note = Note { asked: seconds(), series: f.series.clone(), over, told };
            self.all.insert(f.repo.clone(), note);
        }
        self.known(f)
    }

    /// Whether you haven't been told yet. From now on you have.
    pub fn is_news(&mut self, f: &Followed) -> bool {
        self.all.get_mut(&f.repo).is_some_and(|n| !std::mem::replace(&mut n.told, true))
    }

    /// Forgets what isn't followed any more.
    pub fn save(&mut self, repos: &[Followed]) {
        self.all.retain(|repo, _| repos.iter().any(|f| f.repo == *repo));
        let text = serde_json::to_string(&self.all).unwrap_or_default();
        let _ = self.path.parent().map(std::fs::create_dir_all);
        let _ = write(&self.path, &text);
    }
}
