//! Following a repository: which packages, whether they may be trusted, whether they are newer.

use std::cell::{Cell, OnceCell, RefCell};
use std::io::BufRead;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};

use crate::apps;
use crate::brings::{Brings, Finding};
use crate::forges::GITHUB;
use crate::github::{Asset, Forge, Release, Repo, TagRef};
use crate::keys::{self, Signer};
use crate::package::{
    Family, Meta, System, is_date, is_in_series, is_unfinished, numbers, tag_prefix, tag_version, upstream,
};
use crate::proof::{self, Level, TagCheck, Trust};
use crate::rpm;
use crate::store::{Followed, Trying};
use crate::words::plain;

/// A package whose file was checked, ready to be handed over.
#[derive(Debug, Clone)]
pub struct Checked {
    pub meta: Meta,
    pub path: PathBuf,
    pub sha256: String,
    pub level: Level,
    /// Whose key vouches for it.
    pub by: Option<Signer>,
    /// The version that its release says it is, if that is newer than the package's own.
    pub promised: Option<String>,
}

/// What you know about a repository beforehand.
#[derive(Default)]
pub struct Ask<'a> {
    /// The account whose keys sign, if not the owner's.
    pub signer: Option<&'a str>,
    /// A fingerprint you got from the maintainer.
    pub key: Option<&'a str>,
    pub packages: &'a [String],
    /// Keys you trust for other repositories of the same owner.
    pub known: &'a [String],
    /// Stay with these versions, as in `1.9`.
    pub series: Option<&'a str>,
}

/// One release while it is looked at. What isn't needed isn't asked.
struct Case<'a> {
    repo: Repo,
    release: Release,
    /// The account whose keys count, if not the owner's.
    signer: Option<&'a str>,
    pinned: Option<&'a str>,
    followed: Option<&'a Followed>,
    /// Keys you trust for other repositories of this owner. They are tried before GitHub is asked for any.
    known: &'a [String],
    keys: OnceCell<String>,
    tag: OnceCell<TagCheck>,
    sums: Option<Sums>,
    /// Signatures that don't count, and why.
    odd: RefCell<Vec<String>>,
    /// The server has nothing that would link a file to a tag, so whether that is signed doesn't matter.
    useless: Cell<bool>,
}

impl Case<'_> {
    fn new(repo: Repo, release: Release) -> Self {
        let (keys, tag, odd) = (OnceCell::new(), OnceCell::new(), RefCell::default());
        Self {
            repo,
            release,
            signer: None,
            pinned: None,
            followed: None,
            known: &[],
            keys,
            tag,
            sums: None,
            odd,
            useless: Cell::new(false),
        }
    }

    /// Why no signature on the files counts, if there is one.
    fn why_not(&self) -> String {
        let of_the_list = self.sums.iter().map(|s| s.why.clone()).filter(|why| !why.is_empty());
        of_the_list.chain(self.odd.borrow().iter().cloned()).collect::<Vec<_>>().join("; ")
    }

    /// The same, after what is wrong with the tag.
    fn reason(&self, of_the_tag: &str) -> String {
        match self.why_not() {
            why if why.is_empty() => of_the_tag.into(),
            why if self.useless.get() => why,
            why => format!("{of_the_tag}; and {why}"),
        }
    }

    /// Who made a signature that none of the keys fits.
    fn unknown(&self, name: &str, signature: &[u8]) -> String {
        let key = keys::claimed_key(signature).unwrap_or_else(|| "a key".into());
        if self.keys.get().is_some_and(|keys| keys::could_be(keys, &key)) {
            return format!("{name} is by the right key, but for something else: one of the files was changed");
        }
        match self.pinned {
            Some(_) => self.by_another(name, &key),
            None => format!(
                "{name} is by {key}, which isn't in the maintainer's account (if they publish it somewhere else, --key \
                 also takes a file)"
            ),
        }
    }

    fn by_another(&self, name: &str, key: &str) -> String {
        let yours = self.pinned.map(|k| format!(" than the one you trust, {k}")).unwrap_or_default();
        format!("{name} is signed with another key, {key},{yours}")
    }

    /// Not for a repository that you follow without one.
    fn wants_signature(&self) -> bool {
        self.followed.is_none_or(|f| f.key.is_some())
    }

    fn accepts(&self, signer: &Signer) -> bool {
        self.pinned.is_none_or(|key| key == signer.fingerprint)
    }
}

/// The release's list of checksums.
pub struct Sums {
    name: String,
    /// The SHA-256 and the name of each file.
    files: Vec<(String, String)>,
    by: Option<Signer>,
    /// Why its signature doesn't count, if it has one.
    why: String,
}

impl Sums {
    pub fn read(name: &str, text: &str) -> Self {
        let files = text.lines().filter_map(|l| checksum(l.trim())).collect();
        Self { name: name.into(), files, by: None, why: String::new() }
    }

    /// The checksum of a file. The list may have it in a folder (`deb/app_amd64.deb`), but only in one.
    pub fn of(&self, file: &str) -> Option<&str> {
        let last = |name: &str| name.rsplit('/').next() == Some(file);
        let mut found = self.files.iter().filter(|(_, name)| last(name)).map(|(sha256, _)| sha256.as_str());
        let first = found.next()?;
        found.all(|other| other == first).then_some(first)
    }
}

/// `SHA256SUMS`, `checksums.txt`, `app_1.2_checksums.txt`, `release.sha256`
pub fn is_sums(name: &str) -> bool {
    let name = name.to_lowercase();
    let name = name.trim_end_matches(".txt");
    ["sha256sums", "sha256sum", "checksums"].iter().any(|end| name.ends_with(end))
        || name.strip_suffix(".sha256").is_some_and(|of| !of.contains('.')) // release.sha256, and not app.deb.sha256
}

/// The file that this one is a signature of.
pub fn signs(name: &str) -> Option<&str> {
    [".asc", ".sig", ".gpg"].iter().find_map(|end| name.strip_suffix(end))
}

/// A line as `sha256sum` writes it.
fn checksum(line: &str) -> Option<(String, String)> {
    let (sha256, name) = line.split_once(char::is_whitespace)?;
    let fine = sha256.len() == 64 && sha256.chars().all(|c| c.is_ascii_hexdigit());
    let name = name.trim_start().trim_start_matches('*').trim_start_matches("./");
    (fine && !name.is_empty()).then(|| (sha256.to_lowercase(), name.to_string()))
}

/// A list of checksums or a signature isn't larger than this.
const SMALL: u64 = 1 << 20;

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

/// A key you trust, with what its owner changed since you accepted it.
pub struct Fresh {
    pub armored: String,
    /// None if the account couldn't be asked.
    pub in_account: Option<bool>,
    /// Who couldn't be asked, and why.
    missing: Vec<String>,
}

impl Fresh {
    pub fn say_what_is_missing(&self) {
        for why in &self.missing {
            println!("  · Whether the key was revoked couldn't be looked up: {}", plain(why));
        }
    }
}

/// What `add` found out about a repository's newest release.
pub struct Offer {
    pub repo: Repo,
    pub tag: String,
    pub signer: Option<Signer>,
    /// Why nobody can be named, if so.
    pub unsigned: String,
    /// What the server calls the latest release, if this isn't it.
    pub passed_over: Option<String>,
    pub packages: Vec<Checked>,
}

impl Offer {
    pub fn level(&self) -> Level {
        self.packages.iter().map(|p| p.level).min().unwrap_or(Level::Checksum)
    }
}

/// Whether a name from somebody else can be one for a file here.
pub fn is_file_name(name: &str) -> bool {
    !name.is_empty() && plain(name) == name && !name.contains('/') && !name.starts_with(['.', '-'])
}

fn no_release(repo: &Repo) -> String {
    let hint = if repo.private { ", or the token may not read its contents" } else { "" };
    format!("{} has no release{hint}", repo.full_name)
}

/// `github.com/owner/name`, from an address in any shape.
pub fn repo_name(text: &str) -> Result<String> {
    let text = text.trim();
    if let Some(app) = apps::find(text) {
        return Ok(app.name().into());
    }
    let name = match (text.split_once("://"), text.split_once('@')) {
        (Some(("ssh", rest)), _) => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or_default();
            format!("{}/{path}", host.split(':').next().unwrap_or_default()) // the port is for ssh
        }
        // a name in front of the server isn't part of it, but one in the path is
        (Some((_, rest)), _) => match rest.split_once('/') {
            Some((host, path)) => format!("{}/{path}", host.rsplit('@').next().unwrap_or_default()),
            None => rest.to_string(),
        },
        (None, Some((_, rest))) => rest.replacen(':', "/", 1), // git@github.com:owner/name.git
        (None, None) => text.to_string(),
    };
    let name = name.split(['?', '#']).next().unwrap_or_default();
    let name = name.split("/-/").next().unwrap_or_default(); // pages of a project on GitLab
    let mut parts: Vec<&str> = name.trim_end_matches('/').split('/').collect();
    if !parts[0].contains('.') && parts.len() == 2 {
        bail!("say where {name} is, with its address. On GitHub that is https://github.com/{name}");
    }
    let host = parts.remove(0).to_lowercase();
    let host = host.trim_start_matches("www.");
    // the rest of an address on GitHub, or on Forgejo; a project on GitLab may be in a group of a group
    let pages = ["releases", "tags", "src", "issues", "pulls", "actions", "wiki"];
    let end = match host {
        GITHUB | "codeberg.org" => 2,
        _ => parts.iter().skip(2).position(|p| pages.contains(p)).map_or(parts.len(), |at| at + 2),
    };
    parts.truncate(end);
    if let Some(last) = parts.last_mut() {
        *last = last.trim_end_matches(".git");
    }
    let fine = |p: &str| {
        !p.is_empty() && !p.starts_with('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let server = |h: &str| h.split(':').all(fine) && h.matches(':').count() < 2;
    ensure!(
        parts.len() >= 2 && parts.iter().all(|p| fine(p)) && server(host),
        "{text:?} is no address of a repository; one looks like https://github.com/owner/name"
    );
    Ok(format!("{host}/{}", parts.join("/")))
}

impl Desk<'_> {
    fn trust(&self) -> Result<&Trust> {
        if self.trust.get().is_none() {
            let _ = self.trust.set((self.fetch_trust)()?);
        }
        Ok(self.trust.get().expect("just set"))
    }

    /// Asks the maintainer's account and the public server for keys whether there is a newer copy. A revocation counts
    /// wherever it is found, since only the owner of a key can make one.
    pub fn fresh(&self, repo: &str, account: &str, id: &str, armored: &str) -> Result<Fresh> {
        let (mut others, mut missing) = (Vec::new(), Vec::new());
        let in_account = match self.forge.keys(repo, account) {
            Ok(theirs) => {
                let is_in = keys::is_in(&theirs, id);
                others.push(theirs);
                Some(is_in)
            }
            Err(e) => {
                missing.push(format!("{e:#}"));
                None
            }
        };
        match self.forge.key_server(id) {
            Ok(copy) => others.extend(copy),
            Err(e) => missing.push(format!("{e:#}")),
        }
        Ok(Fresh { armored: keys::renewed(armored, id, &others)?, in_account, missing })
    }

    /// Keys in the maintainer's account that the one you trust vouches for, and since when it does.
    pub fn successors(&self, f: &Followed, kept: &str) -> Vec<(Signer, String)> {
        let Some(id) = f.key.as_deref() else { return Vec::new() };
        keys::successors(kept, id, &self.forge.keys(&f.repo, &f.account()).unwrap_or_default())
    }

    /// The tag of the newest release by its version, and what the server calls the latest one.
    ///
    /// That is often only the one that came out last: 1.9.5 for those who stay with an old version, a week after 2.1.
    /// `have` is the version you have, if any: nothing is asked about a release that isn't newer.
    pub fn newest(&self, repo: &str, have: Option<&str>, series: Option<&str>) -> Result<Option<(String, String)>> {
        let Some(latest) = self.forge.latest_tag(repo)? else { return Ok(None) };
        if let Some(only) = series.and_then(|s| s.strip_prefix('=')) {
            let wanted = have.is_none_or(|have| self.system.newer(only, have).unwrap_or(false));
            let tag = if wanted { self.exactly(repo, only)? } else { None };
            return Ok(tag.map(|tag| (tag, latest)));
        }
        let version = tag_version(&latest);
        let newer = |a: &str, b: &str| self.system.newer(a, b).unwrap_or(false);
        let fits = |tag: &str| series.is_none_or(|s| is_in_series(tag_version(tag), s));
        let mut recent = self.forge.recent(repo, false).unwrap_or_default();
        if !fits(&latest) && !recent.iter().any(|tag| fits(tag)) {
            recent = self.forge.recent(repo, true)?;
        }
        // Somebody who has an unfinished version wants the next one, too
        let settled = !have.is_some_and(is_unfinished);
        let good = fits(&latest) && !(settled && is_unfinished(version));
        // Some projects never call one finished, and what they have is meant for everybody
        let never = !recent.iter().any(|tag| fits(tag) && !is_unfinished(tag_version(tag)));
        let mut better: Vec<String> = Vec::new();
        for tag in recent {
            let its = tag_version(&tag);
            let alike = tag_prefix(&tag) == tag_prefix(&latest) && is_date(its) == is_date(version);
            let finished = !settled || !is_unfinished(its);
            let ahead = (!good || newer(its, version)) && have.is_none_or(|have| newer(its, have));
            if tag != latest && fits(&tag) && alike && finished && ahead {
                let at = better.iter().position(|b| newer(its, tag_version(b))).unwrap_or(better.len());
                better.insert(at, tag);
            }
        }
        // It may be a tag without a release, or a pre-release
        for tag in better.into_iter().take(5) {
            if self.forge.release(repo, &tag)?.is_some_and(|r| !r.prerelease && !r.draft) {
                return Ok(Some((tag, latest)));
            }
        }
        let will_do = good || fits(&latest) && (never || have.is_none());
        Ok(will_do.then(|| (latest.clone(), latest)))
    }

    /// The newest release, and what the server calls the latest if that is another one. The words of a release end up in
    /// the terminal and in names of files.
    fn release(&self, repo: &Repo, have: Option<&str>, series: Option<&str>) -> Result<(Release, Option<String>)> {
        let none = || match series {
            Some(series) => format!("{} has no release {series} among the last ones", repo.full_name),
            None => no_release(repo),
        };
        let (tag, latest) = self.newest(&repo.full_name, have, series)?.with_context(none)?;
        // GitHub's website lists a new one a little earlier than it gives its files
        let release = self.forge.release(&repo.full_name, &tag)?.with_context(|| {
            let (tag, who) = (plain(&tag), self.forge.name(&repo.full_name));
            format!("{tag} is listed, but {who} doesn't give its files yet. If it is new, try again in a few minutes")
        })?;
        let passed_over = Some(latest).filter(|latest| *latest != release.tag_name).map(|tag| plain(&tag));
        let tag = &release.tag_name;
        let odd = tag.is_empty() || plain(tag) != *tag || tag.split('/').any(|part| [".", ".."].contains(&part));
        ensure!(!odd, "{} has a release with an odd tag: {tag:?}", repo.full_name);
        for name in release.assets.iter().map(|a| &a.name) {
            ensure!(is_file_name(name), "{name:?} in {tag} is no name for a file");
        }
        Ok((release, passed_over))
    }

    /// What is installed of these packages. The oldest decides: an update may have stopped halfway.
    fn oldest(&self, packages: &[String]) -> Result<Option<String>> {
        let mut have: Option<String> = None;
        for p in packages {
            let Some(v) = self.system.installed(p)? else { continue };
            if have.as_deref().map_or(Ok(true), |h| self.system.newer(h, &v))? {
                have = Some(v);
            }
        }
        Ok(have)
    }

    pub fn files<'r>(&self, repo: &str, release: &'r Release) -> Result<Vec<&'r Asset>> {
        ensure!(
            self.family != Family::Deb || self.forge.app(repo).is_none(),
            "on Debian and Ubuntu, apps from a website can't be checked yet: the maker's signature is in their RPM, and \
             the .deb has none"
        );
        let family = if self.makes_its_own(repo) { Family::Rpm } else { self.family };
        let files = family.choose(&release.assets, self.machine);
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
            bail!("{} has no {} for {}. It has {has}", release.tag_name, self.family.words(), self.machine);
        }
        Ok(files)
    }

    /// On Arch, an app from its maker's website is made into a package from their RPM.
    pub fn makes_its_own(&self, repo: &str) -> bool {
        self.family == Family::Pacman && self.forge.app(repo).is_some()
    }

    /// The list of checksums in a release, and who signed it.
    fn sums(&self, case: &Case) -> Result<Option<Sums>> {
        let small = |asset: &Asset| {
            ensure!(asset.size.is_none_or(|s| s <= SMALL), "{} is too large for a list of checksums", asset.name);
            let mut out = Vec::new();
            let asset = &Asset { size: asset.size.or(Some(SMALL)), ..asset.clone() };
            let sha256 = self.forge.download(&case.repo.full_name, asset, &mut out)?;
            ensure!(asset.sha256().is_none_or(|s| s == sha256), "{} isn't the file that was uploaded", asset.name);
            Ok(out)
        };
        let assets = &case.release.assets;
        let list = assets.iter().find(|a| is_sums(&a.name));
        let is_for = |of: &str| list.map_or(is_sums(of), |l| l.name == of); // SHA256SUMS.asc may be all there is
        let signatures: Vec<&Asset> = assets.iter().filter(|a| signs(&a.name).is_some_and(is_for)).collect();
        let Some(first) = list.or(signatures.first().copied()) else { return Ok(None) };
        let mut text = list.map(small).transpose()?.unwrap_or_default();
        let (mut by, mut why) = (None, String::new());
        // There may be several, for different tools.
        for signature in signatures.into_iter().filter(|_| case.wants_signature()) {
            let name = &signature.name;
            let data = small(signature)?;
            let inside =
                std::str::from_utf8(&data).ok().filter(|t| t.starts_with("-----BEGIN PGP SIGNED MESSAGE-----"));
            let found = match inside {
                Some(message) => self
                    .with_keys(case, |keys| keys::who_signed_text(message, keys), |(_, by)| by.is_some())?
                    .map(|(inside, by)| {
                        if by.as_ref().is_some_and(|by| case.accepts(by)) {
                            text = inside.into_bytes();
                        }
                        by
                    }),
                None => self.with_keys(case, |keys| keys::who_signed_file(&text, &data, keys), Option::is_some)?,
            };
            match found {
                Ok(Some(signer)) if case.accepts(&signer) => {
                    (by, why) = (Some(signer), String::new());
                    break;
                }
                Ok(Some(signer)) => why = case.by_another(name, &signer.fingerprint),
                Ok(None) => why = case.unknown(name, &data),
                Err(e) => why = format!("{name} doesn't count: {e:#}"),
            }
        }
        let text = String::from_utf8_lossy(&text).into_owned();
        let read = Sums::read(&first.name, &text);
        if by.is_some() && read.files.len() < text.lines().filter(|l| !l.trim().is_empty()).count() {
            // The key may have signed something quite different that only has a line like this in it, such as a commit.
            by = None;
            why = "the signed list has something other than checksums in it".into();
        }
        Ok(Some(Sums { by, why, ..read }))
    }

    /// The keys that count: the one you trust, or for a new repository those in the maintainer's account.
    fn keys<'c>(&self, case: &'c Case) -> Result<&'c str> {
        if case.keys.get().is_none() {
            let login = case.signer.unwrap_or(&case.repo.owner.login);
            let theirs = self.forge.keys(&case.repo.full_name, login)?;
            let _ = case.keys.set(keys::with_what_is_known(theirs, case.known)?);
        }
        Ok(case.keys.get().expect("just set"))
    }

    /// Checks something with the keys that are known already, and only if none fits with those from GitHub.
    fn with_keys<T>(
        &self,
        case: &Case,
        check: impl Fn(&str) -> Result<T>,
        fits: impl Fn(&T) -> bool,
    ) -> Result<Result<T>> {
        for keys in case.known {
            if let Ok(found) = check(keys)
                && fits(&found)
            {
                return Ok(Ok(found));
            }
        }
        Ok(check(self.keys(case)?))
    }

    fn tag<'c>(&self, case: &'c Case) -> Result<&'c TagCheck> {
        if case.tag.get().is_none() {
            let name = &case.release.tag_name;
            let found = if case.wants_signature() {
                let tag = self.forge.tag(&case.repo.full_name, name)?;
                case.useless.set(matches!(tag, TagRef::Useless(_)));
                match &tag {
                    TagRef::Annotated(t) if !t.signature.is_empty() => {
                        let signed = |c: &TagCheck| matches!(c, TagCheck::Signed { .. });
                        self.with_keys(case, |keys| proof::check_tag(name, &tag, keys, case.pinned), signed)??
                    }
                    _ => proof::check_tag(name, &tag, "", case.pinned)?,
                }
            } else {
                TagCheck::Unsigned(String::new())
            };
            if let (TagCheck::Unsigned(why), Some(Followed { key: Some(key), .. })) = (&found, case.followed) {
                let why = case.reason(why);
                let before = match why.contains(key.as_str()) {
                    true => String::new(), // it says so already
                    false => format!(" The releases before were signed with {key}."),
                };
                bail!(
                    "{why}.{before} This one may not be from the maintainer. Ask them first, and add the repository \
                     again if it's right"
                );
            }
            let _ = case.tag.set(found);
        }
        Ok(case.tag.get().expect("just set"))
    }

    /// Where the files of a release are kept, or those of a commit. Only you can read them.
    pub fn folder(&self, repo: &str, of: &str) -> Result<PathBuf> {
        let dir = self.downloads.join(repo.replace('/', "_")).join(of.replace('/', "_"));
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&dir)?;
        Ok(dir)
    }

    /// Downloads a file unless it is there, and compares it with the checksums there are.
    fn fetch(&self, case: &Case, asset: &Asset, signed: bool) -> Result<(PathBuf, String)> {
        let (repo, tag) = (&case.repo.full_name, &case.release.tag_name);
        let dir = self.folder(repo, tag)?;
        let path = dir.join(&asset.name);
        let listed = case.sums.as_ref().and_then(|s| Some((s, s.of(&asset.name)?)));
        ensure!(
            signed || listed.is_some() || asset.sha256().is_some(),
            "there is no checksum for {} to compare it with",
            asset.name
        );

        let sha256 = match sha256_of(&path) {
            Ok(have) if asset.sha256().or(listed.map(|(_, said)| said)) == Some(have.as_str()) => have,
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
        if let Some((sums, said)) = listed {
            ensure!(sha256 == said, "{} doesn't match the release's {}", asset.name, sums.name);
        }
        Ok((path, sha256))
    }

    /// Who signed this one file, from the signature next to it. One that doesn't count is as good as none, and what there
    /// was before decides whether that is enough.
    fn signer_of(&self, case: &Case, signature: &Asset, path: &Path) -> Result<Option<Signer>> {
        ensure!(signature.size.is_none_or(|s| s <= SMALL), "{} is too large for a signature", signature.name);
        let mut data = Vec::new();
        let signature = &Asset { size: signature.size.or(Some(SMALL)), ..signature.clone() };
        self.forge.download(&case.repo.full_name, signature, &mut data)?;
        self.signer(case, &signature.name, &std::fs::read(path)?, &data)
    }

    /// Who signed an RPM, from the signature inside.
    fn signer_inside(&self, case: &Case, name: &str, path: &Path) -> Result<Option<Signer>> {
        let Some(signed) = rpm::signed(path)? else { return Ok(None) };
        for signature in &signed.signatures {
            if let Some(by) = self.signer(case, &format!("the signature in {name}"), &signed.header, signature)? {
                return Ok(Some(by));
            }
        }
        Ok(None)
    }

    fn signer(&self, case: &Case, name: &str, file: &[u8], data: &[u8]) -> Result<Option<Signer>> {
        let why = match self.with_keys(case, |keys| keys::who_signed_file(file, data, keys), Option::is_some)? {
            Ok(Some(signer)) if case.accepts(&signer) => return Ok(Some(signer)),
            Ok(Some(signer)) => case.by_another(name, &signer.fingerprint),
            Ok(None) => case.unknown(name, data),
            Err(e) => format!("{name} doesn't count: {e:#}"),
        };
        case.odd.borrow_mut().push(why);
        Ok(None)
    }

    fn check(&self, case: &Case, asset: &Asset) -> Result<Checked> {
        let sums = case.sums.as_ref().filter(|s| s.of(&asset.name).is_some());
        let mut by = sums.and_then(|s| s.by.clone());
        let beside = case.release.assets.iter().filter(|a| signs(&a.name) == Some(asset.name.as_str()));
        let beside: Vec<_> = beside.filter(|_| by.is_none() && case.wants_signature()).collect();
        // An RPM may have a signature inside
        let inside = by.is_none() && case.wants_signature() && asset.name.ends_with(".rpm");
        if by.is_none() && beside.is_empty() && !inside {
            if let Some(list) = case.sums.as_ref().filter(|s| s.by.is_some()) {
                case.odd.borrow_mut().push(format!("{} is signed, but {} isn't in it", list.name, asset.name));
            }
            self.tag(case)?; // before anything is downloaded
        }
        let (path, sha256) = self.fetch(case, asset, !beside.is_empty() || inside)?;
        for signature in beside {
            by = by.or(self.signer_of(case, signature, &path)?);
        }
        if inside && by.is_none() {
            by = self.signer_inside(case, &asset.name, &path)?;
        }
        let (level, by) = match by {
            Some(by) => (Level::Signed, Some(by)),
            None => match self.tag(case)? {
                TagCheck::Unsigned(why) => {
                    let compared = sums.is_some() || asset.sha256().is_some();
                    let why = case.reason(why);
                    ensure!(compared, "{why}, and there is no checksum for {} to compare it with", asset.name);
                    (Level::Checksum, None)
                }
                signed @ TagCheck::Signed { by, .. } => {
                    let (repo, tag) = (&case.repo, &case.release.tag_name);
                    let level = proof::check_file(self.forge, repo, tag, signed, &asset.name, &sha256, self.trust()?)?;
                    (level, (level > Level::Checksum).then(|| by.clone()))
                }
            },
        };
        // Before anything looks into the file
        if let Some(before) = case.followed.map(|f| f.proof).filter(|before| level.is_less_than(*before)) {
            bail!(
                "{} is {}. Before, it was {}. If the maintainer changed that on purpose, add the repository again",
                asset.name,
                level.words(),
                before.words()
            );
        }
        let (path, sha256) = match self.forge.app(&case.repo.full_name).filter(|_| self.family == Family::Pacman) {
            Some(app) => {
                ensure!(level == Level::Signed, "{} isn't signed by its maker", asset.name);
                let made = rpm::as_arch_package(&path, app)?;
                let sha256 = sha256_of(&made)?;
                (made, sha256)
            }
            None => (path, sha256),
        };
        let meta = self.system.read(&path)?;
        // A key signed the file, and maybe nobody the tag: whoever has the account could put an old one there
        let (own, tag) = (upstream(&meta.version), tag_version(&case.release.tag_name));
        let alike = is_date(own) == is_date(tag) && tag.starts_with(|c: char| c.is_ascii_digit());
        let behind = alike && !is_in_series(own, numbers(tag)) && self.system.newer(numbers(tag), numbers(own))?;
        Ok(Checked { meta, path, sha256, level, by, promised: behind.then(|| plain(tag)) })
    }

    /// Checks the packages that `pick` names, and those from the same release that they need.
    fn collect(&self, case: &Case, pick: impl FnOnce(&[String]) -> Result<Vec<String>>) -> Result<Vec<Checked>> {
        let (repo, release) = (&case.repo, &case.release);
        let mut known: Vec<(String, &Asset, Option<Checked>)> = Vec::new();
        for asset in self.files(&repo.full_name, release)? {
            // the name of a file on a website may say anything
            match self.family.guess(&asset.name).filter(|_| self.forge.app(&repo.full_name).is_none()) {
                Some(name) => known.push((name.to_string(), asset, None)),
                None => {
                    let done = self.check(case, asset)?;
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
                None => self.check(case, asset)?,
            };
            ensure!(done.meta.name == name, "{} is really the package {}", asset.name, done.meta.name);
            todo.extend(done.meta.needs.iter().filter(|n| names.contains(n)).cloned());
            out.push(done);
        }
        out.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Ok(out)
    }

    /// Looks at a repository's newest release.
    pub fn offer(&self, name: &str, ask: &Ask) -> Result<Offer> {
        let packages = ask.packages;
        let repo = self.forge.repo(name)?;
        let (release, passed_over) = self.release(&repo, None, ask.series)?;
        self.files(&repo.full_name, &release)?; // before anything else is asked
        let mut case = Case::new(repo, release);
        let known_key = self.forge.app(&case.repo.full_name).map(|app| app.key.as_str());
        (case.signer, case.pinned, case.known) = (ask.signer, ask.key.or(known_key), ask.known);
        case.sums = self.sums(&case)?;
        let repo = &case.repo;
        let own = repo.full_name.rsplit('/').next().unwrap_or_default().to_lowercase();
        let packages = self.collect(&case, |names| {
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
        let signers: Vec<&Signer> = packages.iter().filter_map(|p| p.by.as_ref()).collect();
        if let Some(other) = signers.iter().find(|s| s.fingerprint != signers[0].fingerprint) {
            bail!(
                "the packages are signed with different keys: {} and {}. Say which one you trust with --key",
                signers[0].fingerprint,
                other.fingerprint
            );
        }
        let all = signers.len() == packages.len();
        let signer = signers.first().filter(|_| all).map(|s| (*s).clone());
        let mut unsigned = String::new();
        if !all {
            unsigned = match self.tag(&case)? {
                TagCheck::Unsigned(why) => why.clone(),
                TagCheck::Signed { .. } => {
                    let how = if repo.private {
                        "immutable releases do"
                    } else {
                        "immutable releases or build attestations do"
                    };
                    format!(
                        "its tag is signed, but nothing that is signed links the files to it (a signed SHA256SUMS or {how} that)"
                    )
                }
            };
            unsigned = case.reason(&unsigned);
        }
        Ok(Offer { repo: case.repo, tag: case.release.tag_name, signer, unsigned, passed_over, packages })
    }

    /// What you have between two releases, if it is still what is installed.
    pub fn tried<'f>(&self, f: &'f Followed) -> Result<Option<&'f Trying>> {
        let Some(t) = &f.trying else { return Ok(None) };
        Ok((self.oldest(&f.packages)?.as_ref() == Some(&t.version)).then_some(t))
    }

    /// What to remember about packages that were installed between two releases.
    pub fn trying(&self, f: &Followed, commit: &str, branch: &str) -> Result<Option<Trying>> {
        let Some(version) = self.oldest(&f.packages)? else { return Ok(None) };
        let newest = self.newest(&f.repo, None, f.series.as_deref())?;
        let after = newest.map_or_else(|| "0".into(), |(tag, _)| plain(tag_version(&tag)));
        Ok(Some(Trying { commit: commit.into(), branch: branch.into(), version, after }))
    }

    /// The version you have, and the one that a release has to be newer than.
    pub fn have(&self, f: &Followed) -> Result<Option<(String, String)>> {
        let Some(have) = self.oldest(&f.packages)? else { return Ok(None) };
        let than = self.tried(f)?.map_or_else(|| upstream(&have).to_string(), |t| t.after.clone());
        Ok(Some((have, than)))
    }

    /// The version of the newest release and the one you have, if it is newer. Nothing is checked yet.
    pub fn newer(&self, f: &Followed) -> Result<Option<(String, String)>> {
        // removed by hand: it isn't brought back
        let Some((have, than)) = self.have(f)? else { return Ok(None) };
        let Some((tag, _)) = self.newest(&f.repo, Some(&than), f.series.as_deref())? else { return Ok(None) };
        let version = tag_version(&tag);
        // What you try may be on its way to 0.5, when 0.4.1 comes out
        let ahead = self.tried(f)?.is_some() && self.system.newer(numbers(upstream(&have)), version)?;
        Ok((!ahead && self.system.newer(version, &than)?).then(|| (plain(version), have)))
    }

    /// The repository, if it is still the one that you followed.
    pub fn same_repo(&self, f: &Followed) -> Result<Repo> {
        let repo = self.forge.repo(&f.repo)?;
        ensure!(
            repo.id == f.id,
            "another repository has this address now, and not the one that you followed. If that's right, remove it and \
             add it again"
        );
        Ok(repo)
    }

    /// Checks a newer release as strictly as the first one.
    pub fn update(&self, f: &Followed, keys: &str) -> Result<Vec<Checked>> {
        let than = self.have(f)?.map(|(_, than)| than);
        let (packages, tag) = self.newest_packages(f, keys, than.as_deref())?;
        self.only_newer(packages, &tag, self.tried(f)?)
    }

    /// The packages of the newest release that is newer than this version, or of the newest one.
    pub fn newest_packages(&self, f: &Followed, keys: &str, than: Option<&str>) -> Result<(Vec<Checked>, String)> {
        let repo = self.same_repo(f)?;
        let (release, _) = self.release(&repo, than, f.series.as_deref())?;
        let mut case = Case::new(repo, release);
        (case.pinned, case.followed) = (f.key.as_deref(), Some(f));
        let _ = case.keys.set(keys.to_string());
        case.sums = self.sums(&case)?;
        let mut want = Vec::new();
        for p in &f.packages {
            if self.system.installed(p)?.is_some() {
                want.push(p.clone());
            }
        }
        let packages = self.collect(&case, |_| Ok(want))?;
        Ok((packages, case.release.tag_name))
    }

    pub fn look(&self, p: &Checked) -> Result<Look> {
        let all = Brings::of(&self.system.contents(&p.path)?);
        let Some(have) = self.system.installed(&p.meta.name)? else {
            return Ok(Look { all, new: None, script_changed: false });
        };
        let old = Brings::of(&self.system.installed_contents(&p.meta.name, &have)?);
        Ok(Look { new: Some(all.since(&old)), script_changed: all.script_changed(&old), all })
    }

    /// Leaves out what is installed already, and refuses to go back. What you tried gives way to a release of the same
    /// version, too.
    pub fn only_newer(&self, packages: Vec<Checked>, tag: &str, tried: Option<&Trying>) -> Result<Vec<Checked>> {
        let mut out = Vec::new();
        for p in packages {
            if let Some(have) = self.system.installed(&p.meta.name)? {
                let back = match tried {
                    Some(_) => self.system.newer(numbers(upstream(&have)), upstream(&p.meta.version))?,
                    None => self.system.newer(&have, &p.meta.version)?,
                };
                ensure!(!back, "{} {} is older than the {have} you have", p.meta.name, p.meta.version);
                if have == p.meta.version && tried.is_none() {
                    continue;
                }
                let than = tried.map_or(upstream(&have), |t| &t.after);
                // Only the tag is signed here, not what the package says about itself.
                ensure!(
                    p.level != Level::Release || self.system.newer(tag_version(tag), than)?,
                    "{} says it is version {}, but its tag {tag} isn't newer than the {than} you have",
                    p.meta.name,
                    p.meta.version
                );
            }
            out.push(p);
        }
        Ok(out)
    }
}

/// Packages can be larger than what you want to have in memory.
pub fn sha256_of(path: &Path) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    let mut file = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(path)?);
    loop {
        let part = file.fill_buf()?;
        if part.is_empty() {
            break;
        }
        hash.update(part);
        let read = part.len();
        file.consume(read);
    }
    Ok(hex::encode(hash.finalize()))
}

pub fn clean(downloads: &Path) {
    let _ = std::fs::remove_dir_all(downloads);
}
