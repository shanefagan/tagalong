//! What the commands do that have to do with repositories you follow, or might.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde_json::{Value, json};

use crate::brings::{Brings, Finding};
use crate::follow::{self, Ask, Checked, Desk, Fresh, Offer, repo_name};
use crate::github::{Building, Built, Commit, SignIn, short};
use crate::keys::{self, Revoked, Signer, key_in, tidy_fingerprint};
use crate::over::{Notes, Over};
use crate::package::{hand_over, is_unfinished, series, tag_version, upstream};
use crate::proof::Level;
use crate::store::{Followed, Store, Trying};
use crate::trial::Newest;
use crate::words::{day, plain, spaced};
use crate::{UPDATES, ask, blocker, complain, forges, pin};

pub struct Session<'a> {
    pub desk: Desk<'a>,
    pub store: Store,
    pub notes: Notes,
}

/// What `add` is told besides the address.
pub struct New {
    pub key: Option<String>,
    pub signer: Option<String>,
    pub packages: Vec<String>,
    pub series: Option<String>,
    pub allow_unsigned: bool,
    pub no_install: bool,
}

/// A key that you trusted.
pub struct GivenUp<'a> {
    pub revoked: Revoked,
    /// You haven't been told yet.
    pub new: bool,
    pub repos: Vec<&'a str>,
}

/// A key that the one you trust vouches for.
struct Next {
    key: Signer,
    since: String,
    fresh: Fresh,
}

/// What there is about everything you follow. The values are what programs get.
#[derive(Default)]
pub struct Found {
    updates: Vec<Value>,
    failed: Vec<Value>,
    revoked: Vec<Value>,
    pub over: Vec<(Followed, Over)>,
    /// Where only you can do something about it.
    turned_away: Vec<String>,
    /// The repositories with a key of which you haven't been told yet.
    revoked_now: Vec<String>,
}

impl Found {
    pub fn json(&self) -> Value {
        let over: Vec<_> = self.over.iter().map(|(f, over)| over_json(f, over)).collect();
        json!({"updates": self.updates, "failed": self.failed, "revoked": self.revoked, "over": over})
    }

    /// The exit status.
    pub fn status(&self) -> u8 {
        match (self.failed.len() + self.revoked.len(), self.updates.len()) {
            (0, 0) => 0,
            (0, _) => UPDATES,
            _ => 1,
        }
    }
}

const NOTHING: &str = "You follow nothing yet: tagalong add https://github.com/owner/name";

/// Findings as they are shown: whether something is about root, and the words. Drivers may have thousands of files of
/// the same kind, between which nobody would see the rest.
pub fn lines(findings: &[Finding]) -> Vec<(bool, String)> {
    const MOST: usize = 20;
    let (mut out, mut kinds) = (Vec::new(), Vec::<(&str, usize)>::new());
    for f in findings {
        let at = kinds.iter().position(|(kind, _)| *kind == f.kind()).unwrap_or_else(|| {
            kinds.push((f.kind(), 0));
            kinds.len() - 1
        });
        kinds[at].1 += 1;
        if kinds[at].1 <= MOST {
            out.push((f.root, plain(&f.words)));
        }
    }
    for (kind, n) in kinds.into_iter().filter(|(_, n)| *n > MOST) {
        let root = findings.iter().any(|f| f.root && f.kind() == kind);
        out.push((root, format!("and {} more like that ({kind}); tagalong look --json has all of them", n - MOST)));
    }
    out
}

/// Prints what a package brings, or what is new in an update. Returns whether that includes something new
/// that runs as root.
pub fn show(desk: &Desk, p: &Checked) -> bool {
    let look = match desk.look(p) {
        Ok(look) => look,
        Err(e) => {
            println!("  ⚠ What {} brings can't be read: {e:#}", p.meta.name);
            return true;
        }
    };
    let indent = "    ";
    if let Some(new) = &look.new {
        for line in lines(new) {
            println!("{indent}{} new: {}", if line.0 { "⚠" } else { "·" }, line.1);
        }
        if look.script_changed {
            println!("{indent}· the script that runs as root changed (tagalong look shows it)");
        }
        return new.iter().any(|f| f.root);
    }
    show_all(&look.all);
    false
}

/// Says so if a release promises a newer version than its package is.
fn says_more(p: &Checked) -> bool {
    let Some(promised) = &p.promised else { return false };
    println!(
        "  ⚠ Its release says {promised}, but this package is {}. If that isn't usual for this project, somebody may be \
         holding back a newer one: look at its page",
        upstream(&p.meta.version)
    );
    true
}

pub fn show_all(all: &Brings) {
    let indent = "    ";
    for (root, words) in lines(&all.findings) {
        println!("{indent}{} {words}", if root { "⚠" } else { "·" });
    }
    if !all.findings.iter().any(|f| f.root) {
        println!("{indent}· nothing in it runs as root by itself");
    }
    for (what, names) in [("app", &all.apps), ("command", &all.commands)] {
        let (some, more) =
            (names.iter().take(6).map(|n| plain(n)).collect::<Vec<_>>().join(", "), names.len().saturating_sub(6));
        match names.len() {
            0 => {}
            1 => println!("{indent}· {what}: {some}"),
            _ if more > 0 => println!("{indent}· {what}s: {some} and {more} more"),
            _ => println!("{indent}· {what}s: {some}"),
        }
    }
}

pub fn install(packages: &[Checked], desk: &Desk, new: bool) -> Result<bool> {
    let files: Vec<_> = packages.iter().map(|p| (p.sha256.clone(), p.path.clone())).collect();
    let done = hand_over(&files)?;
    if done {
        if blocker::is_here() {
            let contents = packages.iter().filter_map(|p| desk.system.contents(&p.path).ok());
            let apps: Vec<String> = contents.flat_map(|c| Brings::of(&c).app_ids).collect();
            blocker::tell(&apps, new);
        }
        follow::clean(&desk.downloads);
        let here = std::env::current_exe().unwrap_or_default();
        if packages.iter().any(|p| p.meta.name == "tagalong") && !here.starts_with("/usr/bin") {
            println!("tagalong is in /usr/bin now. This was another one, which isn't updated: {}", here.display());
            println!("If `just install` put it there, remove it with: cargo uninstall tagalong");
        }
    }
    Ok(done)
}

/// What `look` finds, for programs.
pub fn look_json(offer: &Offer, desk: &Desk) -> Result<Value> {
    let mut packages = Vec::new();
    for p in &offer.packages {
        let brings = Brings::of(&desk.system.contents(&p.path)?);
        let words = |root: bool| -> Vec<&str> {
            brings.findings.iter().filter(|f| f.root == root).map(|f| f.words.as_str()).collect()
        };
        packages.push(json!({
            "name": p.meta.name, "version": p.meta.version, "sha256": p.sha256, "proof": p.level,
            "as_root": words(true), "in_your_session": words(false), "apps": brings.apps,
            "commands": brings.commands, "script": brings.script,
        }));
    }
    let signer = offer.signer.as_ref().map(|s| json!({"fingerprint": s.fingerprint, "name": s.name}));
    Ok(json!({
        "repo": offer.repo.full_name, "archived": offer.repo.archived, "tag": offer.tag,
        "passed_over": offer.passed_over, "signer": signer,
        "why_unsigned": Some(&offer.unsigned).filter(|why| !why.is_empty()), "packages": packages,
    }))
}

/// Waits until a repository has a newer release, and says meanwhile what is happening. If there is one already, but
/// a workflow runs for an even newer tag, it waits for that.
fn wait_for(desk: &Desk, f: &Followed, most: Duration) -> Result<()> {
    f.is_free()?;
    let start = Instant::now();
    let (_, than) = desk.have(f)?.with_context(|| {
        format!("nothing of {0} is installed, so there is nothing to update: tagalong add https://{0}", f.repo)
    })?;
    let first = desk.newer(f)?.map(|(new, _)| new);
    let than = first.clone().unwrap_or(than);
    let newer = |tag: &str| desk.system.newer(tag_version(tag), &than).unwrap_or(false);
    let (mut said, mut failed, mut next, mut quiet) = (String::new(), None, Instant::now(), false);
    loop {
        // GitHub counts this question, so it is asked less often than whether there is a release
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_secs(60);
            // right after a push, it may not know the new tag yet
            let soon = Instant::now() + Duration::from_secs(15);
            let building = desk.forge.building(&f.repo, &newer).unwrap_or_else(|e| {
                complain(&e.context(format!("what runs for {} can't be seen", f.repo)));
                Building::Unknown
            });
            let now = match building {
                Building::Failed(tag, page) if failed.as_ref() == Some(&page) => {
                    bail!("there won't be a release of {} {tag}, because a workflow failed: {page}", f.repo)
                }
                Building::Failed(tag, page) => {
                    (failed, next) = (Some(page), soon);
                    format!("{} {tag}: a workflow failed. Looking whether there is a newer tag", f.repo)
                }
                Building::Running(tag, name) => format!("{} {tag}: {} is running", f.repo, plain(&name)),
                Building::Done(tag) => format!(
                    "{0} {tag}: it's built, and not published yet. If it waits for your signature: tagalong sign \
                     https://{0} {tag}",
                    f.repo
                ),
                Building::Unknown if first.is_some() => return Ok(()),
                Building::Nothing if first.is_some() && quiet => return Ok(()),
                Building::Nothing if first.is_some() => {
                    (quiet, next) = (true, soon);
                    format!("{} {than} is there. Looking whether a newer one is on its way", f.repo)
                }
                Building::Nothing if start.elapsed() > Duration::from_secs(180) => {
                    bail!("{} has nothing newer than {than}, and nothing runs for a newer tag", f.repo)
                }
                Building::Unknown | Building::Nothing => format!("{}: waiting for something newer than {than}", f.repo),
            };
            if now != said {
                println!("{now}");
                said = now;
            }
        }
        ensure!(start.elapsed() < most, "{} still has no newer release after {} minutes", f.repo, most.as_secs() / 60);
        std::thread::sleep(Duration::from_secs(10));
        if desk.newer(f)?.is_some_and(|(new, _)| first.as_ref() != Some(&new)) {
            return Ok(());
        }
    }
}

pub fn tell(title: &str, text: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["--app-name=tagalong", "--icon=system-software-update", "--hint=boolean:suppress-sound:true"])
        .args([title, text])
        .stderr(std::process::Stdio::null()) // without a desktop, there is nobody to tell
        .status();
}

/// What is odd about a release that is offered to you.
fn say_first(offer: &Offer, desk: &Desk) {
    if desk.makes_its_own(&offer.repo.full_name) {
        println!("  · an Arch package of the files in the maker's RPM");
    }
    if offer.repo.archived {
        println!("  ⚠ Its maintainer archived it: there won't be another release, and nobody mends this one");
    }
    let Some(other) = &offer.passed_over else { return };
    println!("  · {other} came out last, but {} is the newest version", offer.tag);
    let version = tag_version(other);
    if !is_unfinished(version) {
        let (repo, series) = (&offer.repo.full_name, series(version));
        println!("    To stay with the older one: tagalong add https://{repo} --series {series}");
    }
}

/// A commit in one line.
fn about(commit: &Commit) -> String {
    format!("{} of {}: {}", commit.short(), day(commit.made()), plain(commit.subject()))
}

fn say_what_is_over(over: &[(Followed, Over)]) {
    for (f, over) in over {
        println!("{}: {}", f.repo, over.words(f));
    }
}

fn over_json(f: &Followed, over: &Over) -> Value {
    let mut out = json!({"repo": f.repo, "series": f.series, "last": null, "since": null, "newest": null});
    if let (Some(out), Ok(Value::Object(more))) = (out.as_object_mut(), serde_json::to_value(over)) {
        out.extend(more);
    }
    out
}

/// Why nothing that this key signed is installed any more.
pub fn given_up(repo: &str, revoked: &Revoked) -> String {
    let (day, why) = (revoked.day(), revoked.why);
    format!(
        "its maintainer revoked the key you trust for it on {day}: {why}. If they have a new one, compare it with \
             their website, and add the repository again: tagalong add https://{repo}"
    )
}

impl Session<'_> {
    /// The keys you trust for the owner of this repository, by their fingerprints. They are renewed first, so that
    /// one that was revoked meanwhile doesn't count here either.
    pub fn known_keys(&self, repo: &str) -> Vec<(String, String)> {
        let owner = forges::owner(repo);
        let mut ids: Vec<&str> = self.store.trusted(&owner).iter().map(|(_, k)| *k).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().filter_map(|id| Some((id.to_string(), self.renew(repo, &owner, id).ok()?.armored))).collect()
    }

    /// The key as it is now, with what its owner changed since. Keeps it.
    pub fn renew(&self, repo: &str, account: &str, id: &str) -> Result<Fresh> {
        let kept = self.store.key(id)?;
        let fresh = self.desk.fresh(repo, account, id, &kept)?;
        if fresh.armored != kept {
            self.store.keep_key(id, &fresh.armored)?;
        }
        Ok(fresh)
    }

    pub fn look(&self, repo: &str, packages: &[String], json: bool) -> Result<u8> {
        let name = repo_name(repo)?;
        let known: Vec<String> = self.known_keys(&name).into_iter().map(|(_, key)| key).collect();
        let offer = self.desk.offer(&name, &Ask { packages, known: &known, ..Ask::default() })?;
        if json {
            println!("{}", serde_json::to_string_pretty(&look_json(&offer, &self.desk)?)?);
            return Ok(0);
        }
        println!("{} {}", offer.repo.full_name, offer.tag);
        say_first(&offer, &self.desk);
        for p in &offer.packages {
            println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
            let brings = Brings::of(&self.desk.system.contents(&p.path)?);
            show_all(&brings);
            if !brings.script.is_empty() {
                println!("    The script:");
                for line in brings.script.lines() {
                    println!("    │ {}", plain(line));
                }
            }
        }
        if !offer.unsigned.is_empty() {
            println!("  ⚠ Not signed: {}", offer.unsigned);
        }
        Ok(0)
    }

    pub fn add(&mut self, repo: &str, new: &New) -> Result<u8> {
        let name = repo_name(repo)?;
        let mut known = self.known_keys(&name);
        let key = match &new.key {
            Some(file) if std::path::Path::new(file).is_file() => {
                let found = key_in(&std::fs::read_to_string(file)?).with_context(|| file.clone())?;
                known.push((found.fingerprint.clone(), found.armored));
                Some(found.fingerprint)
            }
            other => other.as_deref().map(tidy_fingerprint).transpose()?,
        };
        let armored: Vec<String> = known.iter().map(|(_, key)| key.clone()).collect();
        let series = new.series.as_deref().map(|s| s.trim_start_matches(['v', 'V']));
        ensure!(
            series.is_none_or(|s| s.starts_with(|c: char| c.is_ascii_digit())),
            "--series takes the start of a version, as in 1.9"
        );
        let ask_for = Ask {
            signer: new.signer.as_deref(),
            key: key.as_deref(),
            packages: &new.packages,
            known: &armored,
            series,
        };
        let offer = self.desk.offer(&name, &ask_for)?;
        println!("{} {}", offer.repo.full_name, offer.tag);
        let offer = Offer { passed_over: offer.passed_over.filter(|_| new.series.is_none()), ..offer };
        say_first(&offer, &self.desk);
        for p in &offer.packages {
            println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
            says_more(p);
            show(&self.desk, p);
        }
        let account = new.signer.clone().unwrap_or_else(|| offer.repo.owner.login.clone());
        let (mut in_account, mut kept) = (false, None);
        if let Some(by) = &offer.signer {
            let known: Vec<String> = self.store.key(&by.fingerprint).into_iter().collect();
            let known = keys::renewed(&by.armored, &by.fingerprint, &known)?;
            let fresh = self.desk.fresh(&offer.repo.full_name, &account, &by.fingerprint, &known)?;
            fresh.say_what_is_missing();
            println!("  key {}\n      {}", spaced(&by.fingerprint), by.name);
            if let Some(r) = keys::revoked(&fresh.armored, &by.fingerprint) {
                ensure!(!r.all, "its maintainer revoked this key on {}: {}", r.day(), r.why);
                // The copy that it was checked with may not have said so
                let again = self.desk.offer(&name, &Ask { known: std::slice::from_ref(&fresh.armored), ..ask_for })?;
                ensure!(again.signer.is_some_and(|s| s.fingerprint == by.fingerprint), "{}", again.unsigned);
                println!("  ⚠ Its maintainer revoked this key on {}, after this release: {}", r.day(), r.why);
            }
            in_account = fresh.in_account == Some(true);
            kept = Some(fresh.armored);
        }
        if !self.trust(&offer, new, key.is_some())? {
            return Ok(1);
        }
        let followed = Followed {
            repo: offer.repo.full_name.clone(),
            id: offer.repo.id,
            private: offer.repo.private,
            packages: offer.packages.iter().map(|p| p.meta.name.clone()).collect(),
            series: series.map(str::to_string),
            key: offer.signer.as_ref().map(|s| s.fingerprint.clone()),
            signed_by: offer.signer.as_ref().map(|s| s.name.clone()),
            account: in_account.then_some(account),
            proof: if offer.signer.is_some() { offer.level() } else { Level::Checksum },
            trying: self.store.get(&offer.repo.full_name).and_then(|f| f.trying.clone()),
        };
        let tried = self.desk.tried(&followed)?.is_some();
        if followed.series.is_some()
            && let Ok(Some(over)) = self.desk.over(&followed)
        {
            println!("  ⚠ {}", over.words(&followed));
        }
        let before = self.store.get(&followed.repo).and_then(|f| f.series.clone()).filter(|_| series.is_none());
        let short = followed.short().to_string();
        self.store.put(followed, kept.as_deref())?;
        println!("Following {}.", offer.repo.full_name);
        if let Some(before) = before {
            println!("It isn't pinned to {} any more.", before.trim_start_matches('='));
        }
        if tried {
            println!("You have a build from between two releases. To go back to a release: tagalong try {repo} --back");
            return Ok(0);
        }
        let packages = self.desk.only_newer(offer.packages, &offer.tag, None).map_err(|e| match series {
            Some(series) => anyhow!("{e:#}. To go back to it: tagalong pin {} {series}", short),
            None => e,
        })?;
        if packages.is_empty() || new.no_install {
            return Ok(0);
        }
        Ok(u8::from(!install(&packages, &self.desk, true)?))
    }

    /// Whether the key of a new repository may be trusted, or that it has none. Asks, where nobody has said so yet.
    fn trust(&self, offer: &Offer, new: &New, key_given: bool) -> Result<bool> {
        let before = self.store.get(&offer.repo.full_name).and_then(|f| f.key.clone());
        let Some(by) = &offer.signer else {
            let why = &offer.unsigned;
            ensure!(!key_given, "it can't be checked with that key: {why}");
            ensure!(before.is_none(), "{why}, but you trust a key for it. Remove it first if that's right");
            ensure!(
                new.allow_unsigned,
                "{why}. Whoever gets into the maintainer's account could replace it. To accept that for this \
                 repository: --allow-unsigned"
            );
            println!("  ⚠ Not signed: {why}");
            return Ok(true);
        };
        let known = before.as_deref() == Some(by.fingerprint.as_str());
        // Whose repository it is counts, and not who signed: anybody can copy a signed tag into theirs.
        let trusted = self.store.trusted(&offer.repo.owner.login);
        let same: Vec<&str> = trusted.iter().filter(|(_, k)| *k == by.fingerprint).map(|(repo, _)| *repo).collect();
        if let Some(old) = before.filter(|_| !known) {
            let revoked = self.store.key(&old).ok().and_then(|key| keys::revoked(&key, &old));
            let revoked = revoked.map(|r| format!(". They revoked it on {}: {}", r.day(), r.why)).unwrap_or_default();
            println!("  ⚠ Until now you trusted another key for it: {}{revoked}", spaced(&old));
            let next = self.store.get(&offer.repo.full_name).and_then(|f| {
                let next = self.desk.successors(f, &self.store.key(&old).ok()?);
                next.into_iter().find(|(key, _)| key.fingerprint == by.fingerprint)
            });
            match next {
                Some((_, since)) => {
                    println!("  · It signed the new one on {since}, so they are of the same maintainer.")
                }
                None => println!("  ⚠ It didn't sign the new one, as a maintainer does who has both."),
            }
        } else if !known && !same.is_empty() {
            println!("  You trust this key already, for {}.", same.join(" and "));
        } else if !known && !trusted.is_empty() {
            println!("  ⚠ For {} you trust another key.", trusted[0].0);
        }
        let before = self.store.get(&offer.repo.full_name).filter(|_| known).map(|f| f.proof);
        let less = before.filter(|before| offer.level().is_less_than(*before));
        if let Some(before) = less {
            println!("  ⚠ Until now, its packages were {}. These are {}.", before.words(), offer.level().words());
        }
        if key_given || less.is_none() && (known || !same.is_empty()) {
            return Ok(true);
        }
        if less.is_some() {
            return ask("Is that enough for this repository from now on?", "say so with --key");
        }
        println!(
            "  {} says this key is the maintainer's. Compare it with their website if you can.",
            self.desk.forge.name(&offer.repo.full_name)
        );
        ask("Trust this key for this repository from now on?", "give the key with --key")
    }

    /// Asks about everything you follow.
    pub fn look_around(&mut self) -> Result<Found> {
        let (mut found, mut quiet) = (Found::default(), Vec::new());
        for f in &self.store.repos {
            match self.desk.newer(f) {
                Ok(None) => quiet.push(f.clone()),
                Ok(Some((newest, have))) => found.updates.push(json!({
                    "repo": f.repo, "installed": upstream(&have), "newest": newest,
                    "trying": self.desk.tried(f)?.map(|t| &t.commit),
                })),
                Err(e) => {
                    if let Some(why) = e.downcast_ref::<SignIn>().map(SignIn::to_string) {
                        found.turned_away.push(why);
                    }
                    found.failed.push(json!({"repo": f.repo, "why": format!("{e:#}")}));
                    complain(&e.context(f.repo.clone()));
                }
            }
        }
        for (id, key) in &self.revoked_since() {
            let (day, why, repos) = (key.revoked.day(), key.revoked.why, key.repos.join(", "));
            complain(&anyhow!(
                "the key {id} was revoked by its maintainer on {day}: {why}. You trust it for {repos}. Nothing signed \
                 with it is installed any more, and what you installed lately may not be theirs: ask them. If they have \
                 a new key, compare it with their website, and add the repositories again"
            ));
            if key.new {
                found.revoked_now.push(repos);
            }
            found.revoked.push(json!({"key": id, "day": day, "why": why, "repos": key.repos}));
        }
        found.turned_away.dedup();
        found.over = self.what_is_over(quiet);
        Ok(found)
    }

    /// What to say about packages that were removed since. Only the package manager knows that they were.
    pub fn gone(&self, repos: &[Followed]) -> Result<Vec<String>> {
        let mut words = Vec::new();
        for f in repos {
            if self.desk.have(f)?.is_none() {
                let name = f.short();
                words.push(format!(
                    "{}: nothing of it is installed. If you are done with it: tagalong remove {name}",
                    f.repo
                ));
            }
        }
        Ok(words)
    }

    pub fn check(&mut self, notify: bool, json: bool) -> Result<u8> {
        let found = self.look_around()?;
        if notify {
            self.notify(&found);
        }
        if json {
            println!("{}", serde_json::to_string_pretty(&found.json())?);
            return Ok(found.status());
        }
        for u in &found.updates {
            let word = |key: &str| u[key].as_str().unwrap_or_default();
            let have = match u["trying"].as_str() {
                Some(commit) => format!("the build of {}", short(commit)),
                None => word("installed").to_string(),
            };
            println!("{} {have} -> {}", word("repo"), word("newest"));
        }
        say_what_is_over(&found.over);
        self.gone(&self.store.repos)?.iter().for_each(|words| println!("{words}"));
        if self.store.repos.is_empty() {
            println!("{NOTHING}");
        } else if found.status() == 0 {
            println!("Everything you follow is up to date.");
        }
        Ok(found.status())
    }

    /// For the timer, whose words nobody reads.
    fn notify(&mut self, found: &Found) {
        if !found.updates.is_empty() {
            let word = |u: &Value, key: &str| u[key].as_str().unwrap_or_default().to_string();
            let name = |u: &Value| word(u, "repo").rsplit('/').next().unwrap_or_default().to_string();
            let new: Vec<_> = found.updates.iter().map(|u| format!("{} {}", name(u), word(u, "newest"))).collect();
            tell("New releases", &format!("{}\nInstall with: tagalong update", new.join(", ")));
        }
        if !found.turned_away.is_empty() {
            // otherwise there would just be no updates any more
            tell("Private repositories can't be checked", &found.turned_away.join("\n"));
        }
        if !found.revoked_now.is_empty() {
            let repos = found.revoked_now.join(", ");
            let text = format!("{repos}\nSomebody else may have it. Run tagalong check for more.");
            tell("A maintainer revoked their key", &text);
        }
        for (f, over) in &found.over {
            if self.notes.is_news(f) {
                let title = match over {
                    Over::Pinned { newest } => format!("{} {newest} is there", f.short()),
                    _ => format!("No more updates for {}", f.repo),
                };
                tell(&title, &over.words(f));
            }
        }
        self.notes.save(&self.store.repos);
    }

    /// Which of those that have nothing newer won't have anything any more, as far as that can be known.
    fn what_is_over(&mut self, quiet: Vec<Followed>) -> Vec<(Followed, Over)> {
        let mut out = Vec::new();
        for f in quiet {
            let here = self.desk.have(&f).is_ok_and(|have| have.is_some());
            if let Some(over) = self.notes.look(&self.desk, &f).filter(|_| here).cloned() {
                out.push((f, over));
            }
        }
        self.notes.save(&self.store.repos);
        out
    }

    /// The keys you trust that were revoked because somebody else may have them.
    pub fn revoked_since(&self) -> BTreeMap<&str, GivenUp<'_>> {
        let mut out: BTreeMap<&str, Option<GivenUp>> = BTreeMap::new();
        for f in &self.store.repos {
            let Some(id) = f.key.as_deref() else { continue };
            let key = out.entry(id).or_insert_with(|| {
                let kept = self.store.key(id).ok()?;
                let new = keys::revoked(&kept, id).is_none_or(|before| !before.all);
                // Who can't be asked today is asked tomorrow
                let now = self.renew(&f.repo, &f.account(), id).map_or(kept, |fresh| fresh.armored);
                let revoked = keys::revoked(&now, id).filter(|r| r.all)?;
                Some(GivenUp { revoked, new, repos: Vec::new() })
            });
            if let Some(key) = key {
                key.repos.push(&f.repo);
            }
        }
        out.into_iter().filter_map(|(id, key)| Some((id, key?))).collect()
    }

    pub fn update(&mut self, repos: &[String], dry_run: bool, wait: Option<u64>) -> Result<u8> {
        let named = repos.iter().map(|r| self.store.find(r)).collect::<Result<Vec<_>>>()?;
        if let Some(minutes) = wait {
            for f in &named {
                wait_for(&self.desk, f, Duration::from_secs(60 * minutes))?;
            }
        }
        let these: Vec<Followed> = match named[..] {
            [] => self.store.repos.clone(),
            _ => named.into_iter().cloned().collect(),
        };
        let (mut all, mut failed, mut done, mut quiet) = (Vec::new(), false, Vec::new(), Vec::new());
        for f in &these {
            match self.update_one(f, dry_run) {
                Ok(new) => {
                    if new.is_empty() {
                        quiet.push(f.clone());
                    }
                    if let Some(level) = new.iter().map(|p| p.level).min() {
                        done.push((&f.repo, level));
                    }
                    all.extend(new);
                }
                Err(e) => {
                    complain(&e.context(format!("{} stays as it is", f.repo)));
                    failed = true;
                }
            }
        }
        let gone = self.gone(&quiet)?;
        say_what_is_over(&self.what_is_over(quiet));
        gone.iter().for_each(|words| println!("{words}"));
        if all.is_empty() {
            if !failed {
                println!("Everything you follow is up to date.");
            }
        } else if dry_run {
            println!("Checked, not installed.");
        } else if install(&all, &self.desk, false)? {
            for (repo, level) in done {
                self.store.try_out(repo, None)?;
                self.store.proved(repo, level)?;
            }
        } else {
            failed = true;
        }
        Ok(u8::from(failed))
    }

    /// Installs what was built from the newest commit that is signed.
    pub fn try_out(&mut self, repo: &str, branch: Option<&str>, wait: Option<Duration>, dry_run: bool) -> Result<u8> {
        let f = self.store.find(repo)?.clone();
        f.is_free()?;
        let Some((newest, packages)) = self.trial(&f, branch, wait, dry_run)? else { return Ok(0) };
        if dry_run {
            println!("Checked, not installed.");
            return Ok(0);
        }
        if !install(&packages, &self.desk, false)? {
            return Ok(1);
        }
        self.store.try_out(&f.repo, self.desk.trying(&f, &newest.commit.sha, &newest.branch)?)?;
        println!("The next release takes its place. To go back to the last one: tagalong try {repo} --back");
        Ok(0)
    }

    /// The checked packages, if you don't have them already.
    pub fn trial(
        &self,
        f: &Followed,
        branch: Option<&str>,
        wait: Option<Duration>,
        dry_run: bool,
    ) -> Result<Option<(Newest, Vec<Checked>)>> {
        let key = self.key_now(f)?;
        let newest = self.desk.newest_commit(f, &key, branch)?;
        let commit = &newest.commit;
        println!("{} {} {}", f.repo, newest.branch, about(commit));
        match newest.passed_over {
            0 => {}
            1 => println!("  · one newer commit isn't signed with the key you trust, so it's left out"),
            n => println!("  · {n} newer commits aren't signed with the key you trust, so they are left out"),
        }
        if self.desk.tried(f)?.is_some_and(|t| t.commit == commit.sha) {
            println!("You have that already.");
            return Ok(None);
        }
        let built = self.built(f, &newest, wait)?;
        let packages = self.desk.unpack(f, &newest, &built.kept)?;
        let mut more = false;
        for p in &packages {
            println!("  {} {}: not released, {}", p.meta.name, p.meta.version, p.level.words());
            more |= show(&self.desk, p);
            if let Some(have) = self.desk.system.installed(&p.meta.name)?
                && self.desk.system.newer(&have, &p.meta.version)?
            {
                println!("    ⚠ that is older than the {have} you have");
            }
        }
        if let Some(name) = &built.elsewhere {
            println!("  ⚠ It wasn't built by GitHub alone, but also on somebody's own machine ({})", plain(name));
            more = true;
        }
        Ok(Some((newest, self.agree(packages, more, dry_run)?)))
    }

    /// What the workflows made of a commit, once they are done.
    fn built(&self, f: &Followed, newest: &Newest, wait: Option<Duration>) -> Result<Built> {
        let (start, short, mut said) = (Instant::now(), newest.commit.short(), String::new());
        loop {
            let built = self.desk.forge.built(&f.repo, &newest.branch, &newest.commit.sha)?;
            let now = match &built.state {
                Building::Done(_) => return Ok(built),
                Building::Failed(_, page) => bail!("there is nothing to try, because a workflow failed: {page}"),
                Building::Running(_, name) => {
                    let name = plain(name);
                    ensure!(
                        wait.is_some(),
                        "{name} is still running for {short}. To wait for it: tagalong try https://{} --wait",
                        f.repo
                    );
                    format!("  · {name} is running")
                }
                // right after a push, it may not have started
                Building::Nothing | Building::Unknown => {
                    ensure!(
                        wait.is_some() && start.elapsed() < Duration::from_secs(90),
                        "GitHub ran nothing for {short}. A workflow has to build the packages when something is pushed \
                         to {}",
                        newest.branch
                    );
                    "  · waiting for a workflow to start".into()
                }
            };
            if now != said {
                println!("{now}");
                said = now;
            }
            let most = wait.unwrap_or_default();
            ensure!(start.elapsed() < most, "{short} still isn't built after {} minutes", most.as_secs() / 60);
            std::thread::sleep(Duration::from_secs(10));
        }
    }

    /// The key you trust for a repository, unless it was revoked.
    fn key_now(&self, f: &Followed) -> Result<String> {
        let id = f
            .key
            .as_deref()
            .with_context(|| format!("you follow {} without a key, so nothing says whose commits those are", f.repo))?;
        let fresh = self.renew(&f.repo, &f.account(), id)?;
        fresh.say_what_is_missing();
        match keys::revoked(&fresh.armored, id) {
            Some(r) => bail!(given_up(&f.repo, &r)),
            None => Ok(fresh.armored),
        }
    }

    /// Goes back from what you tried to the newest release.
    pub fn back(&mut self, repo: &str, dry_run: bool) -> Result<u8> {
        let f = self.store.find(repo)?.clone();
        ensure!(self.desk.tried(&f)?.is_some(), "what you have of {} is a release", f.repo);
        let (packages, tag) = self.desk.newest_packages(&f, &self.key_now(&f)?, None)?;
        println!("{} {tag}", f.repo);
        for p in &packages {
            println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
        }
        if dry_run {
            println!("Checked, not installed.");
        } else if install(&packages, &self.desk, false)? {
            self.store.try_out(&f.repo, None)?;
        } else {
            return Ok(1);
        }
        Ok(0)
    }

    /// The checked packages of a newer release, if there is one and you want it.
    pub fn update_one(&mut self, f: &Followed, dry_run: bool) -> Result<Vec<Checked>> {
        if self.desk.newer(f)?.is_none() {
            return Ok(Vec::new());
        }
        let mut fresh = f.key.as_deref().map(|id| self.renew(&f.repo, &f.account(), id)).transpose()?;
        let key = fresh.as_ref().map(|k| k.armored.clone()).unwrap_or_default();
        let (new, f) = match self.desk.update(f, &key) {
            Ok(new) => (new, f.clone()),
            Err(old) => {
                let Some(next) = self.next_key(f, &key) else {
                    let revoked = f.key.as_deref().and_then(|id| keys::revoked(&key, id));
                    return Err(revoked.map_or(old, |r| anyhow!(given_up(&f.repo, &r))));
                };
                let with = Followed {
                    key: Some(next.key.fingerprint.clone()),
                    signed_by: Some(next.key.name.clone()),
                    account: Some(f.account()),
                    ..f.clone()
                };
                let new = self.desk.update(&with, &next.fresh.armored).map_err(|e| {
                    let (old, new) = (format!("{old:#}"), format!("{e:#}"));
                    if old == new { e } else { anyhow!("{old}. With the maintainer's new key, {new}") }
                })?;
                self.take_over(f, &with, &key, &next, dry_run)?;
                fresh = Some(next.fresh);
                (new, with)
            }
        };
        let f = &f;
        let mut more = false;
        for p in &new {
            println!("{} {}: {}", p.meta.name, p.meta.version, p.level.words());
            more |= says_more(p);
            more |= show(&self.desk, p);
        }
        let Some(fresh) = fresh.filter(|_| !new.is_empty()) else {
            return self.agree(new, more, dry_run);
        };
        fresh.say_what_is_missing();
        let mut account = f.account.clone();
        match (fresh.in_account, &f.account) {
            (Some(true), None) => account = Some(f.account()),
            (Some(false), Some(gone)) => {
                println!("  ⚠ The key isn't in the account of {gone} any more. If you don't know why, ask them first.");
                more = true;
                account = None; // asked once
            }
            _ => {}
        }
        let new = self.agree(new, more, dry_run)?;
        if account != f.account && !dry_run {
            self.store.put(Followed { account, ..f.clone() }, None)?;
        }
        Ok(new)
    }

    /// A new key of the maintainer, if the one you trust vouches for it.
    fn next_key(&self, f: &Followed, kept: &str) -> Option<Next> {
        self.desk.successors(f, kept).into_iter().find_map(|(key, since)| {
            // it may have been revoked, too
            let fresh = self.desk.fresh(&f.repo, &f.account(), &key.fingerprint, &key.armored).ok()?;
            keys::revoked(&fresh.armored, &key.fingerprint).is_none().then_some(Next { key, since, fresh })
        })
    }

    /// Asks whether the new key counts from now on. The old one says that it does, but that is for you to know.
    fn take_over(&mut self, f: &Followed, with: &Followed, kept: &str, next: &Next, dry_run: bool) -> Result<()> {
        let (old, new) = (f.key.as_deref().unwrap_or_default(), &next.key.fingerprint);
        println!(
            "{}: its maintainer signs with a new key. The one you trust signed that one on {}.",
            f.repo, next.since
        );
        if let Some(r) = keys::revoked(kept, old) {
            println!("  They gave up the old one on {}: {}.", r.day(), r.why);
        }
        println!("  old {}\n  new {}\n      {}", spaced(old), spaced(new), next.key.name);
        let trusted = self.store.trusted(&forges::owner(&f.repo));
        let same: Vec<&str> = trusted.iter().filter(|(_, k)| k == new).map(|(repo, _)| *repo).collect();
        if dry_run {
            return Ok(());
        }
        if same.is_empty() {
            let yes = ask("Trust the new key for this repository from now on?", "run tagalong update yourself")?;
            ensure!(yes, "you didn't want its new key");
        } else {
            println!("  You trust the new one already, for {}.", same.join(" and "));
        }
        self.store.put(with.clone(), Some(&next.fresh.armored))
    }

    pub fn agree(&self, new: Vec<Checked>, more: bool, dry_run: bool) -> Result<Vec<Checked>> {
        if more && !dry_run {
            // the question stands under what is new
            ensure!(ask("Install it anyway?", "run this yourself")?, "you didn't want what's new in it");
        }
        Ok(new)
    }

    /// What you follow, for programs.
    pub fn list_json(&self) -> Result<Value> {
        let mut rows = Vec::new();
        for f in &self.store.repos {
            let mut packages = Vec::new();
            for p in &f.packages {
                packages.push(json!({"name": p, "installed": self.desk.system.installed(p)?}));
            }
            rows.push(json!({
                "repo": f.repo, "private": f.private, "packages": packages, "series": f.series, "key": f.key,
                "signed_by": f.signed_by, "proof": f.proof, "revoked": self.revoked(f).map(|r| r.day()),
                "trying": self.desk.tried(f)?.map(|t| &t.commit),
            }));
        }
        Ok(rows.into())
    }

    /// Whether the key you trust for it was revoked, as far as it was seen.
    fn revoked(&self, f: &Followed) -> Option<Revoked> {
        let id = f.key.as_deref()?;
        keys::revoked(&self.store.key(id).ok()?, id)
    }

    pub fn list(&self, json: bool) -> Result<u8> {
        if json {
            println!("{}", serde_json::to_string_pretty(&self.list_json()?)?);
            return Ok(0);
        }
        for f in &self.store.repos {
            println!("{}{}", f.repo, if f.private { " (private)" } else { "" });
            for p in &f.packages {
                println!("  {p} {}", self.desk.system.installed(p)?.as_deref().unwrap_or("(not installed)"));
            }
            if let Some(Trying { commit, branch, after, .. }) = self.desk.tried(f)? {
                println!("  not a release: built from {} on {branch}, after {after}", short(commit));
            }
            if let Some(series) = &f.series {
                println!("  {}", pin::words(series));
            }
            match &f.key {
                Some(key) => {
                    let by = f.signed_by.as_deref().unwrap_or_default();
                    println!("  {}\n  {} {by}", f.proof.words(), spaced(key));
                }
                None => println!("  ⚠ not signed, you allowed that"),
            }
            if let Some(r) = self.revoked(f) {
                println!("  ⚠ the key was revoked on {}: {}", r.day(), r.why);
            }
            if let Some(over) = self.notes.known(f) {
                println!("  ⚠ {}", over.words(f));
            }
        }
        if self.store.repos.is_empty() {
            println!("{NOTHING}");
        }
        Ok(0)
    }

    pub fn remove(&mut self, repo: &str) -> Result<u8> {
        let f = self.store.find(repo)?.clone();
        let stays = if self.desk.have(&f)?.is_some() { " Its packages are still installed." } else { "" };
        self.store.remove(&f.repo)?;
        println!("{} isn't followed any more.{stays}", f.repo);
        Ok(0)
    }
}
