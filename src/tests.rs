//! Real releases of shanefagan/blocker (built and signed) and shanefagan/chimp (signed), as GitHub
//! describes them, and everything that could be wrong with one.

use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail, ensure};
use serde_json::Value;

use crate::brings::{Brings, Contents};
use crate::commands::Session;
use crate::follow::{Ask, Checked, Desk, repo_name};
use crate::forges::Kind;
use crate::github::{Asset, Building, Built, Commit, Forge, GitHub, NoTag, Release, Repo, SignIn, Tag, TagRef};
use crate::keys::{is_in, key_in, renewed, revoked, successors, tidy_fingerprint, who_signed_file, who_signed_text};
use crate::over::Notes;
use crate::package::{Family, Meta, System, copy_checked, tag_version, upstream};
use crate::proof::{Level, TagCheck, Trust, check_tag};
use crate::secret::{Kept, Secrets, how, owner_name};
use crate::store::{Followed, Store};

mod apps;
mod doubt;
mod over;
mod pin;
mod release;
mod shell;
mod stable;
mod trial;

const KEY: &str = "351BB1F42821DB17E8150A8F4E29164D00A85202";
const OTHER_KEY: &str = MAKER; // also in that account
const KEYS: &str = include_str!("../tests/data/keys.asc");
const BLOCKER: &str = include_str!("../tests/data/blocker.json");
const CHIMP: &str = include_str!("../tests/data/chimp.json");

fn trust() -> Result<Trust> {
    use sigstore_trust_root::TrustedRoot;
    Ok(Trust {
        github: TrustedRoot::from_json(include_str!("../tests/data/trust-github.json"))?,
        public: TrustedRoot::from_json(include_str!("../tests/data/trust-sigstore.json"))?,
    })
}

/// A repository with one release. Only `file` has its real statements.
struct Fake {
    repo: Repo,
    release: Release,
    tag: TagRef,
    attestations: Vec<Value>,
    keys: String,
    /// The tags of the last releases.
    recent: Vec<String>,
    /// What the public server for keys has.
    published: Option<String>,
    /// What a download turns out to be, if not what GitHub says.
    sent: HashMap<String, String>,
    asked: RefCell<Vec<&'static str>>,
    /// What a workflow does about the tag: the next answer is the last one here.
    building: RefCell<Vec<Building>>,
    commits: Vec<Commit>,
    built: Built,
    /// What a workflow kept, by its name.
    archives: HashMap<String, Vec<u8>>,
    opened: RefCell<Vec<String>>,
}

fn fake(json: &str) -> Fake {
    let mut d: Value = serde_json::from_str(json).unwrap();
    let file = d["file"].as_str().unwrap().to_string();
    let mut release: Release = serde_json::from_value(d["release"].take()).unwrap();
    release.assets.retain(|a| a.name == file);
    let s = |k: &str| d["tag"][k].as_str().unwrap().to_string();
    let tag = TagRef::Annotated(Tag { sha: s("sha"), text: s("text"), signature: s("signature") });
    let mut repo: Repo = serde_json::from_value(d["repo"].clone()).unwrap();
    repo.full_name = format!("github.com/{}", repo.full_name);
    repo.owner.login = crate::forges::owner(&repo.full_name);
    Fake {
        repo,
        release,
        tag,
        attestations: d["attestations"].as_array().unwrap().clone(),
        keys: KEYS.into(),
        recent: Vec::new(),
        published: None,
        sent: HashMap::new(),
        asked: RefCell::default(),
        building: RefCell::default(),
        commits: Vec::new(),
        built: Built { state: Building::Nothing, kept: Vec::new(), elsewhere: None },
        archives: HashMap::new(),
        opened: RefCell::default(),
    }
}

impl Fake {
    fn tag_mut(&mut self) -> &mut Tag {
        let TagRef::Annotated(tag) = &mut self.tag else { panic!() };
        tag
    }
}

impl Forge for Fake {
    fn building(&self, _: &str, wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        assert!(wanted("v1.0") && !wanted("v1.1"));
        Ok(self.building.borrow_mut().pop().unwrap_or(Building::Unknown))
    }
    fn commits(&self, _: &str, branch: &str) -> Result<Vec<Commit>> {
        assert_eq!(branch, "main");
        Ok(self.commits.clone())
    }
    fn built(&self, _: &str, _: &str, _: &str) -> Result<Built> {
        if let Some(state) = self.building.borrow_mut().pop() {
            return Ok(Built { state, ..self.built.clone() });
        }
        Ok(self.built.clone())
    }
    fn archive(&self, _: &str, kept: &Asset, to: &mut dyn Write) -> Result<String> {
        self.opened.borrow_mut().push(kept.name.clone());
        to.write_all(&self.archives[&kept.name])?;
        Ok(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&self.archives[&kept.name])))
    }
    fn repo(&self, _: &str) -> Result<Repo> {
        self.asked.borrow_mut().push("repo");
        Ok(self.repo.clone())
    }
    fn latest_tag(&self, _: &str) -> Result<Option<String>> {
        self.asked.borrow_mut().push("website");
        Ok(Some(self.release.tag_name.clone()))
    }
    fn recent(&self, _: &str, many: bool) -> Result<Vec<String>> {
        self.asked.borrow_mut().push(if many { "many" } else { "recent" });
        Ok(self.recent.iter().take(if many { 100 } else { 10 }).cloned().collect())
    }
    fn history(&self, _: &str) -> Result<Vec<Release>> {
        self.asked.borrow_mut().push("many");
        let mut all = self.recent.clone();
        if !all.contains(&self.release.tag_name) {
            all.push(self.release.tag_name.clone());
        }
        all.iter().filter(|t| !t.ends_with("(none)")).map(|t| Ok(self.release("", t)?.unwrap())).collect()
    }
    fn release(&self, _: &str, tag: &str) -> Result<Option<Release>> {
        self.asked.borrow_mut().push("release");
        let (name, prerelease) = (tag.trim_end_matches("(early)"), tag.ends_with("(early)"));
        let there = !tag.ends_with("(none)");
        Ok(there.then(|| Release { tag_name: name.into(), prerelease, ..self.release.clone() }))
    }
    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        ensure!(name != "v9", NoTag(format!("{repo} has no tag {name}")));
        Ok(self.tag.clone())
    }
    fn attestations(&self, _: &str, _: &str) -> Result<Vec<Value>> {
        Ok(self.attestations.clone())
    }
    fn keys(&self, _: &str, _: &str) -> Result<String> {
        self.asked.borrow_mut().push("keys");
        Ok(self.keys.clone())
    }
    fn key_server(&self, _: &str) -> Result<Option<String>> {
        Ok(self.published.clone())
    }
    fn download(&self, _: &str, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        if let Some(text) = self.sent.get(&format!("text of {}", asset.name)) {
            to.write_all(text.as_bytes())?;
        }
        match self.sent.get(&asset.name) {
            Some(sha256) => Ok(sha256.clone()),
            None => Ok(asset.sha256().unwrap_or("00").to_string()),
        }
    }
}

/// An Arch system with these packages. A file is what its name says; then what every package file has in it,
/// and what every installed package has.
#[derive(Default)]
struct Arch(HashMap<&'static str, &'static str>, Contents, Contents);

fn arch<const N: usize>(installed: [(&'static str, &'static str); N]) -> Arch {
    Arch(HashMap::from(installed), Contents::default(), Contents::default())
}

impl System for Arch {
    fn read(&self, file: &Path) -> Result<Meta> {
        let name = file.file_name().unwrap().to_str().unwrap();
        let parts: Vec<&str> = name.trim_end_matches(".pkg.tar.zst").rsplitn(4, '-').collect();
        let [arch, rel, ver, name] = parts[..] else { bail!("{name}") };
        let needs =
            if name == "blocker" { vec!["blocker-core".into(), "pyside6".into()] } else { vec!["python".into()] };
        Ok(Meta { name: name.into(), version: format!("{ver}-{rel}"), arch: arch.into(), needs })
    }
    fn installed(&self, name: &str) -> Result<Option<String>> {
        Ok(self.0.get(name).map(|v| v.to_string()))
    }
    fn newer(&self, a: &str, b: &str) -> Result<bool> {
        let parts = |v: &str| v.split(['.', '-']).map(|x| x.parse().unwrap_or(0)).collect::<Vec<u32>>();
        Ok(parts(a) > parts(b))
    }
    fn contents(&self, _: &Path) -> Result<Contents> {
        Ok(self.1.clone())
    }
    fn installed_contents(&self, _: &str, _: &str) -> Result<Contents> {
        Ok(self.2.clone())
    }
}

fn desk<'a>(forge: &'a dyn Forge, system: &'a Arch, downloads: &Path) -> Desk<'a> {
    Desk {
        forge,
        family: Family::Pacman,
        system,
        machine: "x86_64",
        downloads: downloads.into(),
        fetch_trust: Box::new(trust),
        trust: OnceCell::new(),
    }
}

fn with<T>(forge: &dyn Forge, system: &Arch, then: impl FnOnce(&Desk) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    then(&desk(forge, system, dir.path()))
}

fn offer(forge: &Fake) -> Result<crate::follow::Offer> {
    with(forge, &Arch::default(), |d| d.offer("a/b", &Ask::default()))
}

fn followed(forge: &Fake, proof: Level) -> Followed {
    let package = Family::Pacman.guess(&forge.release.assets[0].name).unwrap().to_string();
    Followed {
        repo: forge.repo.full_name.clone(),
        id: forge.repo.id,
        private: false,
        packages: vec![package],
        series: None,
        key: Some(KEY.into()),
        signed_by: None,
        account: None,
        proof,
        trying: None,
    }
}

fn update(forge: &Fake, f: &Followed, have: &'static str) -> Result<Vec<Checked>> {
    let name: &'static str = f.packages[0].clone().leak();
    with(forge, &arch([(name, have)]), |d| d.update(f, KEYS))
}

fn why<T>(r: Result<T>) -> String {
    format!("{:#}", r.err().expect("this has to be refused"))
}

// --- what is right ------------------------------------------------------------
#[test]
fn a_built_and_signed_release() {
    let o = offer(&fake(BLOCKER)).unwrap();
    assert_eq!((o.tag.as_str(), o.level()), ("v0.40.1", Level::Build));
    let by = o.signer.unwrap();
    assert_eq!((by.fingerprint.as_str(), by.name.as_str()), (KEY, "Shane Fagan <shane@performativenonsense.com>"));
}

#[test]
fn a_signed_release_that_says_nothing_about_its_build() {
    assert_eq!(offer(&fake(CHIMP)).unwrap().level(), Level::Release);
}

#[test]
fn an_update_uses_the_pinned_key_and_not_what_github_has_now() {
    let mut forge = fake(CHIMP);
    forge.keys = String::new();
    let new = update(&forge, &followed(&forge, Level::Release), "0.10.0-1").unwrap();
    assert_eq!((new[0].meta.name.as_str(), new[0].meta.version.as_str()), ("chimp", "0.10.2-1"));
    assert!(!forge.asked.borrow().contains(&"keys"));
}

// --- what is wrong ------------------------------------------------------------
#[test]
fn another_file_than_the_one_that_was_uploaded() {
    let mut forge = fake(BLOCKER);
    forge.sent.insert(forge.release.assets[0].name.clone(), "ab".repeat(32));
    assert!(why(offer(&forge)).contains("isn't the file that was uploaded"));
    // GitHub's checksum changed with it, as when the account was taken over
    forge.release.assets[0].digest = Some(format!("sha256:{}", "ab".repeat(32)));
    assert!(why(offer(&forge)).contains("statement about blocker-core"));
    // or there is no statement about the new one at all
    forge.attestations.clear();
    assert!(offer(&forge).unwrap().unsigned.contains("nothing that is signed links the files"));
    let err = why(update(&forge, &followed(&forge, Level::Release), "0.40.0-1"));
    assert!(err.contains("not signed, only a checksum") && err.contains("Before, it was"), "{err}");
}

#[test]
fn a_checksum_file_that_says_something_else() {
    let mut forge = fake(CHIMP);
    let name = forge.release.assets[0].name.clone();
    let mut sums = forge.release.assets[0].clone();
    sums.name = "SHA256SUMS".into();
    forge.release.assets.push(sums);
    forge.sent.insert("text of SHA256SUMS".into(), format!("{}  {name}\n", "0".repeat(64)));
    assert!(why(offer(&forge)).contains("doesn't match the release's SHA256SUMS"));
    let right = forge.release.assets[0].sha256().unwrap().to_string();
    forge.sent.insert("text of SHA256SUMS".into(), format!("{right} *{name}\n"));
    assert!(offer(&forge).is_ok());
}

#[test]
fn a_tag_signed_by_nobody_or_somebody_else() {
    let mut forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    forge.keys = String::new();
    assert!(offer(&forge).unwrap().unsigned.contains("a key that isn't in the maintainer's account"));

    let real = forge.tag.clone();
    forge.tag = TagRef::Light;
    let err = why(update(&forge, &f, "0.10.0-1"));
    assert!(err.contains("only a name for a commit") && err.contains("The releases before were signed"), "{err}");

    forge.tag = real;
    let TagRef::Annotated(t) = &forge.tag else { panic!() };
    let keys_of_another = KEYS; // both keys are in the account; the other one is pinned
    let err = why(check_tag("v0.10.2", &TagRef::Annotated(t.clone()), keys_of_another, Some(OTHER_KEY)));
    assert!(err.contains("you trust 10FD"), "{err}");
}

#[test]
fn a_tag_that_was_changed_or_moved() {
    let mut forge = fake(CHIMP);
    forge.tag_mut().text = forge.tag_mut().text.replace("0.10.2", "0.10.3");
    assert!(why(offer(&forge)).contains("isn't what its ID says"));
    // with the ID corrected, the signature doesn't fit any more
    use sha1::{Digest, Sha1};
    let t = forge.tag_mut();
    let object = format!("{}{}", t.text, t.signature);
    t.sha = hex::encode(Sha1::digest(format!("tag {}\0{object}", object.len())));
    let err = why(check_tag("v0.10.3", &forge.tag, KEYS, Some(KEY)));
    assert!(err.contains("isn't signed with the key you trust"), "{err}");
    // a real, signed tag under another name
    let forge = fake(CHIMP);
    assert!(why(check_tag("v0.10.9", &forge.tag, KEYS, Some(KEY))).contains("for another tag"));
}

#[test]
fn a_real_statement_about_something_else() {
    // chimp's release, under Blocker's (really signed) tag
    let (mut forge, chimp) = (fake(BLOCKER), fake(CHIMP));
    forge.release.assets = chimp.release.assets.clone();
    forge.attestations = chimp.attestations.clone();
    let err = why(offer(&forge));
    assert!(err.contains("another repository"), "{err}");
    // the same repository, but another tag object
    let mut forge = fake(CHIMP);
    forge.release.tag_name = "v0.10.3".into();
    let TagCheck::Signed { by, commit, .. } = check_tag("v0.10.2", &forge.tag, KEYS, None).unwrap() else { panic!() };
    let signed = TagCheck::Signed { by, tag: "0".repeat(40), commit };
    let sha = forge.release.assets[0].sha256().unwrap().to_string();
    let t = trust().unwrap();
    let err = why(crate::proof::check_file(&forge, &forge.repo, "v0.10.2", &signed, "f", &sha, &t));
    assert!(err.contains("another tag object"), "{err}");
    // built from another commit: the record of the build counts for nothing, the release's still does
    let blocker = fake(BLOCKER);
    let TagCheck::Signed { by, tag, .. } = check_tag("v0.40.1", &blocker.tag, KEYS, None).unwrap() else { panic!() };
    let signed = TagCheck::Signed { by, tag, commit: "0".repeat(40) };
    let sha = blocker.release.assets[0].sha256().unwrap().to_string();
    let level = crate::proof::check_file(&blocker, &blocker.repo, "v0.40.1", &signed, "f", &sha, &t).unwrap();
    assert_eq!(level, Level::Release);
}

#[test]
fn a_statement_that_was_changed() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let mut forge = fake(CHIMP);
    let evil = "ab".repeat(32);
    let right = forge.release.assets[0].sha256().unwrap().to_string();
    let at = forge.attestations[0].pointer_mut("/dsseEnvelope/payload").unwrap();
    let text = String::from_utf8(STANDARD.decode(at.as_str().unwrap()).unwrap()).unwrap();
    assert!(text.contains(&right));
    *at = STANDARD.encode(text.replace(&right, &evil)).into();
    forge.release.assets[0].digest = Some(format!("sha256:{evil}"));
    assert!(why(offer(&forge)).contains("doesn't check out"));
}

#[test]
fn less_proof_than_before() {
    let forge = fake(CHIMP);
    let err = why(update(&forge, &followed(&forge, Level::Build), "0.10.0-1"));
    assert!(err.contains("released under a tag") && err.contains("Before, it was built from a commit"), "{err}");
}

#[test]
fn what_an_update_proves_is_asked_of_the_next_one() {
    use Level::*;
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("x");
    let mut store = Store::at(config.clone()).unwrap();
    let f = followed(&fake(CHIMP), Release);
    store.put(f.clone(), None).unwrap();
    store.put(Followed { repo: "github.com/x/free".into(), key: None, proof: Checksum, ..f.clone() }, None).unwrap();
    for (level, then) in [(Release, Release), (Build, Build), (Signed, Signed), (Build, Build), (Release, Build)] {
        store.proved(&f.repo, level).unwrap();
        assert_eq!(Store::at(config.clone()).unwrap().get(&f.repo).unwrap().proof, then);
    }
    store.proved("github.com/x/free", Signed).unwrap();
    assert_eq!(store.get("github.com/x/free").unwrap().proof, Checksum, "you follow that one without a key");
}

#[test]
fn a_repository_that_took_the_name() {
    let mut forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    forge.repo.id += 1;
    assert!(why(update(&forge, &f, "0.10.0-1")).contains("another repository has this address now"));
}

#[test]
fn an_older_version() {
    let forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    assert!(why(update(&forge, &f, "0.11.0-1")).contains("older than the 0.11.0-1 you have"));
    assert!(update(&forge, &f, "0.10.2-1").unwrap().is_empty());
    let system = arch([("chimp", "0.11.0-1")]);
    assert!(with(&forge, &system, |d| d.newer(&f)).unwrap().is_none());
}

// --- choosing -----------------------------------------------------------------
fn asset(name: &str) -> Asset {
    Asset {
        id: 0,
        name: name.into(),
        size: Some(1),
        digest: Some(format!("sha256:{name}")),
        browser_download_url: String::new(),
    }
}

#[test]
fn the_check_uses_none_of_githubs_questions_and_skips_what_was_removed() {
    let forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    let system = arch([("chimp", "0.10.0-1")]);
    let found = with(&forge, &system, |d| d.newer(&f)).unwrap().unwrap();
    assert_eq!(found, ("0.10.2".into(), "0.10.0-1".into()));
    assert_eq!(*forge.asked.borrow(), ["website", "recent"]); // which GitHub doesn't count
    assert!(with(&forge, &Arch::default(), |d| d.newer(&f)).unwrap().is_none());
}

#[test]
fn a_release_with_several_packages() {
    let mut forge = fake(CHIMP);
    forge.tag = TagRef::Light;
    let names = ["chimp-1.0-1-any.pkg.tar.zst", "blocker-1.0-1-any.pkg.tar.zst", "blocker-core-1.0-1-any.pkg.tar.zst"];
    forge.release.assets = names.iter().map(|n| asset(n)).collect();
    let picked = |forge: &Fake, system: &Arch, want: &[&str]| -> Result<Vec<String>> {
        let want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
        let o = with(forge, system, |d| d.offer("a/b", &Ask { packages: &want, ..Ask::default() }))?;
        Ok(o.packages.into_iter().map(|p| p.meta.name).collect())
    };
    let none = Arch::default();
    assert_eq!(picked(&forge, &none, &[]).unwrap(), ["chimp"]); // named like the repository
    assert_eq!(picked(&forge, &none, &["blocker"]).unwrap(), ["blocker", "blocker-core"]); // and what it needs
    assert_eq!(picked(&forge, &arch([("blocker-core", "0.9-1")]), &[]).unwrap(), ["blocker-core"]);
    assert!(why(picked(&forge, &none, &["kate"])).contains("has no package kate. It has: chimp, blocker"));
    forge.repo.full_name = "github.com/shanefagan/things".into();
    assert!(why(picked(&forge, &none, &[])).contains("Choose with --package"));
}

#[test]
fn a_release_without_a_package_for_this_system() {
    let mut forge = fake(CHIMP);
    forge.release.assets = ["x_1_amd64.deb", "x-1-1.fc45.x86_64.rpm", "x-1.tar.xz"].iter().map(|n| asset(n)).collect();
    let err = why(offer(&forge));
    assert!(err.contains("has no Arch package for x86_64. It has only: .deb, .rpm, archive"), "{err}");
}

#[test]
fn files_for_other_systems_and_debugging_are_left_out() {
    let boxes =
        ["box64-1-1-aarch64.pkg.tar.zst", "box64-1-1-x86_64.pkg.tar.zst", "box64-1-1-any.pkg.tar.zst"].map(asset);
    let chosen = |machine| Family::Pacman.choose(&boxes, machine).iter().map(|a| a.name.clone()).collect::<Vec<_>>();
    assert_eq!(chosen("x86_64"), [boxes[1].name.clone(), boxes[2].name.clone()]);
    assert_eq!(chosen("aarch64"), [boxes[0].name.clone(), boxes[2].name.clone()]);
    let names = [
        "bpfrag-0.19.4-1.fc45.src.rpm",
        "bpfrag-0.19.4-1.fc45.x86_64.rpm",
        "bpfrag-debuginfo-0.19.4-1.fc45.x86_64.rpm",
        "bpfrag-debugsource-0.19.4-1.fc45.x86_64.rpm",
        "bpfrag-0.19.4-1.fc45.aarch64.rpm",
        "bpfrag_0.19.4-1_amd64.deb",
        "bpfrag_0.19.4-1_arm64.deb",
        "contextd-v0.10.0-amd64.deb",
        "blocker_0.40.1-1_all.deb",
        "SHA256SUMS",
    ];
    let assets: Vec<Asset> = names.iter().map(|n| asset(n)).collect();
    let chosen = |f: Family, m: &str| f.choose(&assets, m).iter().map(|a| a.name.clone()).collect::<Vec<_>>();
    assert_eq!(chosen(Family::Rpm, "x86_64"), ["bpfrag-0.19.4-1.fc45.x86_64.rpm"]);
    assert_eq!(chosen(Family::Rpm, "aarch64"), ["bpfrag-0.19.4-1.fc45.aarch64.rpm"]);
    assert_eq!(
        chosen(Family::Deb, "x86_64"),
        ["bpfrag_0.19.4-1_amd64.deb", "contextd-v0.10.0-amd64.deb", "blocker_0.40.1-1_all.deb"]
    );
    assert!(chosen(Family::Pacman, "x86_64").is_empty());
}

#[test]
fn names_in_file_names() {
    assert_eq!(Family::Pacman.guess("blocker-core-0.40.1-1-any.pkg.tar.zst"), Some("blocker-core"));
    assert_eq!(Family::Deb.guess("blocker-core_0.40.1-1_all.deb"), Some("blocker-core"));
    assert_eq!(Family::Deb.guess("contextd-v0.10.0-amd64.deb"), None);
    assert_eq!(Family::Rpm.guess("blocker-core-0.40.1-1.fc45.noarch.rpm"), Some("blocker-core"));
    assert_eq!(Family::Rpm.guess("contextd-v0.10.0-x86_64.rpm"), None);
}

#[test]
fn distributions() {
    let f = Family::from_os_release;
    assert_eq!(f("ID=cachyos\nID_LIKE=arch\n"), Some(Family::Pacman));
    assert_eq!(f("ID=ubuntu\nID_LIKE=debian\n"), Some(Family::Deb));
    assert_eq!(f("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n"), Some(Family::Rpm));
    assert_eq!(f("ID=nobara\nID_LIKE=\"rhel centos fedora\"\n"), Some(Family::Rpm));
    assert_eq!(f("ID=nixos\n"), None);
}

#[test]
fn small_words() {
    assert_eq!(
        (tag_version("v0.40.1"), tag_version("release-1.2"), tag_version("nightly")),
        ("0.40.1", "1.2", "nightly")
    );
    let tags = ["box64-0.3", "x86/v2.0-rc.1", "V3", "release1.2", "app2-v1.2.3"].map(tag_version);
    assert_eq!(tags, ["0.3", "2.0-rc.1", "3", "1.2", "1.2.3"]);
    assert_eq!((upstream("1:0.40.1-1"), upstream("0.19.2.r265.gc85e9c8-1")), ("0.40.1", "0.19.2.r265.gc85e9c8"));
    assert_eq!(repo_name("https://GitHub.com/a/b").unwrap(), "github.com/a/b");
    assert_eq!(repo_name("https://git.example.org/a/@b").ok(), None);
    assert_eq!(repo_name("https://github.com@example.org/a/b").unwrap(), "example.org/a/b");
    assert_eq!(repo_name("https://github.com/shanefagan/chimp/releases").unwrap(), "github.com/shanefagan/chimp");
    for (address, name) in [
        ("https://user@github.com/shanefagan/blocker.git", "github.com/shanefagan/blocker"),
        ("git@github.com:shanefagan/blocker.git", "github.com/shanefagan/blocker"),
        ("github.com/shanefagan/blocker/actions/runs/1?x=1#y", "github.com/shanefagan/blocker"),
        ("https://gitlab.com/gitlab-org/ci-cd/runner/-/releases/v1", "gitlab.com/gitlab-org/ci-cd/runner"),
        ("git@gitlab.com:gitlab-org/ci-cd/runner.git", "gitlab.com/gitlab-org/ci-cd/runner"),
        ("ssh://git@git.example.org:2222/me/x.git", "git.example.org/me/x"),
        ("https://codeberg.org/me/x.y/src/branch/main", "codeberg.org/me/x.y"),
        ("https://git.example.org/me/x/releases/tag/v1", "git.example.org/me/x"),
        ("https://git.example.org:8443/me/x/", "git.example.org:8443/me/x"),
    ] {
        assert_eq!(repo_name(address).unwrap(), name);
    }
    assert!(why(repo_name("shanefagan/chimp")).ends_with("On GitHub that is https://github.com/shanefagan/chimp"));
    for bad in [
        "chimp",
        "a/..",
        "x.org/a/..",
        "x.org/a/b c",
        "-/",
        "gitlab.com/x",
        "gitlab.com/x/../y",
        "a.b:1:2/x/y",
        "gitlab.com//x",
    ] {
        assert!(repo_name(bad).is_err(), "{bad}");
    }
    assert_eq!(tidy_fingerprint("351B B1F4 2821 DB17 E815  0A8F 4E29 164D 00A8 5202").unwrap(), KEY);
    assert!(tidy_fingerprint("00A85202").is_err());
}

#[test]
fn the_tag_in_an_address() {
    let at = |t: &str| crate::github::tag_in(&format!("https://github.com/a/b/releases{t}"));
    assert_eq!(at("/tag/v0.10.2").as_deref(), Some("v0.10.2"));
    assert_eq!(at("/tag/x%2F1.0%2B2").as_deref(), Some("x/1.0+2"));
    assert_eq!(at("/tag/50%").as_deref(), Some("50%"));
    assert_eq!((at(""), at("/tag/")), (None, None)); // no release
}

#[test]
fn a_file_with_a_path_for_a_name() {
    let mut forge = fake(CHIMP);
    forge.release.assets[0].name = "../../x-1-1-any.pkg.tar.zst".into();
    assert!(why(offer(&forge)).contains("is no name for a file"));
}

#[test]
fn what_blocker_says_about_an_app() {
    let text = "org.x.App: No network (in use)\n  2.0 wants more than you accepted:\n    network: true";
    let words =
        |json: &str, new| crate::blocker::words(&serde_json::from_str(json).unwrap(), new, || Some(text.into()));
    let has = r#"{"app_id": "x", "app": "X", "preset": "made", "description": "It has no network.", "wants": {}}"#;
    let said = words(has, true).unwrap();
    assert!(said.starts_with("Blocker has a sandbox for X. It has no network.\n  2.0 wants"), "{said}");
    let refused = r#"{"app_id": "x", "app": "", "preset": "", "against": "It changes how your desktop works."}"#;
    assert_eq!(words(refused, true).unwrap(), "Blocker has no sandbox for x: It changes how your desktop works.");
    let used = r#"{"app_id": "x", "app": "X", "preset": "made", "in_use": true, "wants": {}}"#;
    let wants = r#"{"app_id": "x", "app": "X", "preset": "made", "in_use": true, "wants": {"network": true}}"#;
    assert_eq!(words(used, true), None);
    for quiet in [has, refused, used] {
        assert_eq!(words(quiet, false), None, "an update doesn't repeat what you know");
    }
    assert!(words(wants, false).unwrap().starts_with("⚠ X's sandbox in Blocker:\n  2.0 wants more than you accepted"));
}

#[test]
fn a_package_cant_look_harmless_in_a_roundabout_way() {
    let service = |text: &str| words(&holding(&[("usr/lib/systemd/system/x.service", text)]))[0].clone();
    let root = |text: &str| assert!(service(text).0 && service(text).1.contains("runs as root"), "{:?}", service(text));
    root("[Service]\nExecStart=/x\n[X-Note]\nUser=nobody\n");
    root("[Service]\nExecStart=/x\nUser=\\\n  root\n");
    root("[Service]\nUser=nobody\nExecStart=/x\n# a note \\\nUser=\n");
    assert!(!service("[Unit]\nUser=root\n[Service]\nExecStart=/x \\\n --y\nUser=x\n").0);

    let policy = |text: &str| words(&holding(&[("usr/share/polkit-1/actions/x.policy", text)])).len();
    assert_eq!(policy("<action\n vendor-id=\"a\" id = \'org.x\'><allow_active >yes</allow_active></action>"), 1);
    assert_eq!(policy("<action id=\"org.x\"><allow_any>&#121;es</allow_any></action>"), 1);
    assert_eq!(policy("<!-- <action id=\"org.x\"><allow_any>yes</allow_any></action> --><actions id=\"a\">"), 0);
    assert_eq!(policy("<action id=\"org.x\"><allow_any>no</allow_any><allow_anything>yes</allow_anything>"), 0);

    let files = |text: &str| words(&holding(&[("usr/lib/tmpfiles.d/x.conf", text)]));
    assert!(files("d /run/x 0755\n# f /etc/x\nZ /var/lib/x\n").is_empty());
    let found = files("f+ /etc/sudoers.d/x 0440 - - - x\nw /run/../etc/y\n");
    assert!(found.len() == 2 && found[0].0 && found[0].1.contains("/etc/sudoers.d/x as root"), "{found:?}");
}

// --- keeping ------------------------------------------------------------------
#[test]
fn what_is_followed_survives() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().join("tagalong")).unwrap();
    let f = followed(&fake(CHIMP), Level::Release);
    store.put(f.clone(), Some("the key")).unwrap();
    store.put(f, Some("the key")).unwrap();
    let mut store = Store::at(dir.path().join("tagalong")).unwrap();
    assert_eq!((store.repos.len(), store.key(KEY).unwrap().as_str()), (1, "the key"));
    let name = "github.com/shanefagan/chimp"; // 0.1 left the server out
    assert_eq!(store.get("GITHUB.com/SHANEFAGAN/chimp").unwrap().proof, Level::Release);
    let elsewhere = Followed { repo: "gitlab.com/x/chimp".into(), ..store.repos[0].clone() };
    for text in ["https://github.com/shanefagan/chimp.git", "shanefagan/Chimp", "chimp"] {
        assert_eq!(store.find(text).unwrap().repo, name);
    }
    store.put(elsewhere, None).unwrap();
    assert!(why(store.find("chimp")).contains("chimp could be github.com/shanefagan/chimp or gitlab.com/x/chimp"));
    assert_eq!(store.find("x/chimp").unwrap().repo, "gitlab.com/x/chimp");
    assert!(why(store.find("himp")).contains("you don't follow himp"));
    assert!(store.remove(name).unwrap() && !store.remove(name).unwrap());
}

#[test]
fn zypper_says_yes_in_several_ways() {
    use crate::package::went_well;
    assert!([0, 102, 103, 106].iter().all(|n| went_well(Some(*n), true)));
    assert!([1, 4, 8, 104, 107].iter().all(|n| !went_well(Some(*n), true)));
    assert!(went_well(Some(0), false) && !went_well(Some(106), false) && !went_well(None, true));
}

#[test]
fn root_compares_what_it_copies() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&a, "checked").unwrap();
    let sha = "8ffb1bc7a0ebcc3ae4c2a0aa1ca3e3a5a5d8b0f4a4c9d2d7c9d0ce0f3b1d2e3f";
    assert!(why(copy_checked(&a, &b, sha)).contains("changed after it was checked"));
    use sha2::{Digest, Sha256};
    std::fs::remove_file(&b).unwrap();
    copy_checked(&a, &b, &hex::encode(Sha256::digest("checked"))).unwrap();
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "checked");
}

/// Prints what real packages bring, and what is new next to an installed one:
/// `TAGALONG_PACKAGES=/dir cargo test real_packages -- --ignored --nocapture`
#[test]
#[ignore = "needs real packages"]
fn real_packages() {
    let dir = std::env::var("TAGALONG_PACKAGES").unwrap();
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for file in files {
        let name = file.file_name().unwrap().to_string_lossy().into_owned();
        let family = match name.rsplit('.').next().unwrap() {
            "zst" => Family::Pacman,
            "deb" => Family::Deb,
            "rpm" => Family::Rpm,
            _ => continue,
        };
        let all = Brings::of(&family.contents(&file).unwrap());
        println!("== {name}");
        crate::commands::show_all(&all);
        let meta = family.read(&file).unwrap();
        if let Ok(Some(have)) = family.installed(&meta.name) {
            let old = Brings::of(&family.installed_contents(&meta.name, &have).unwrap());
            println!("   next to {have}: {:#?}, script changed: {}", all.since(&old), all.script_changed(&old));
        }
    }
}

// ---- what a package brings ----

fn unit(lines: &str) -> String {
    format!("[Service]\nExecStart=/usr/bin/x\n{lines}")
}

fn holding(files: &[(&str, &str)]) -> Contents {
    let mut out = Contents::default();
    for (path, text) in files {
        out.files.insert((*path).into(), 0o644);
        out.texts.insert((*path).into(), (*text).into());
    }
    out
}

fn words(c: &Contents) -> Vec<(bool, String)> {
    Brings::of(c).findings.into_iter().map(|f| (f.root, f.words)).collect()
}

const X: &str = "usr/lib/systemd/system/x.service";

#[test]
fn a_service_is_judged_by_what_it_may_do() {
    for (lines, root, said) in [
        ("", true, "the service x runs as root"),
        ("User=root", true, "the service x runs as root"),
        ("User=x\nUser=", true, "the service x runs as root"),
        ("User=x", false, "the service x runs as a user of its own"),
        ("DynamicUser=yes", false, "the service x runs as a user of its own"),
        (
            "User=x\nAmbientCapabilities=CAP_NET_ADMIN",
            true,
            "the service x has some of root's rights: change the network",
        ),
        (
            "User=x\nAmbientCapabilities=CAP_NET_ADMIN\nCapabilityBoundingSet=",
            false,
            "the service x runs as a user of its own",
        ),
        ("User=x\nExecStartPre=-+/bin/y", true, "the service x starts a part of itself as root"),
        ("CapabilityBoundingSet=", true, "the service x runs as root, without its special rights"),
        (
            "CapabilityBoundingSet=CAP_NET_ADMIN\nCapabilityBoundingSet=CAP_BPF",
            true,
            "the service x runs as root, with these of its rights: run code in the kernel, change the network",
        ),
        ("CapabilityBoundingSet=~CAP_BPF", true, "the service x runs as root"),
    ] {
        assert_eq!(words(&holding(&[(X, &unit(lines))])), [(root, said.to_string())], "{lines}");
    }
    let link = words(&holding(&[(X, "")]));
    assert_eq!(link, [(true, "what the service x starts isn't clear".to_string())]);
}

#[test]
fn places_that_act_by_themselves_are_named() {
    for (path, root, said) in [
        ("etc/sudoers.d/x", true, "sudo"),
        ("usr/share/polkit-1/rules.d/50-x.rules", true, "without a password"),
        ("usr/lib/udev/rules.d/70-x.rules", true, "devices"),
        ("usr/src/x-1.0/dkms.conf", true, "kernel module"),
        ("usr/share/libalpm/hooks/x.hook", true, "whenever packages are installed"),
        ("etc/apt/sources.list.d/x.list", true, "another source of packages"),
        ("etc/pam.d/x", true, "logs in"),
        ("etc/ssh/sshd_config.d/x.conf", true, "log in from outside"),
        ("etc/logrotate.d/x", true, "on a schedule"),
        ("usr/lib/kernel/install.d/x.install", true, "when a kernel is installed"),
        ("usr/lib/python3.14/site-packages/x.pth", true, "whenever a program in Python starts"),
        ("usr/lib/systemd/system-preset/90-x.preset", true, "which services start"),
        ("etc/environment", true, "environment of every program"),
        ("usr/lib/environment.d/x.conf", false, "when your session starts"),
        ("usr/lib/systemd/system/service.d/x.conf", true, "changes every service"),
        ("etc/systemd/system/ssh.socket.d/x.conf", true, "changes the service ssh.socket"),
        ("usr/lib/security/pam_x.so", true, "logs in"),
        ("etc/ld.so.preload", true, "libraries"),
        ("usr/share/blocker/policy.d/x.yaml", true, "what Blocker lets other apps do"),
        ("etc/blocker/policy.d/x.yaml", true, "what Blocker lets other apps do"),
        ("usr/share/blocker/apps/org.x.App.yaml", false, "a sandbox for org.x.App, which counts once you accept it"),
        ("usr/lib/systemd/system/sshd.service.d/x.conf", true, "changes the service sshd"),
        ("etc/profile.d/x.sh", false, "every shell"),
        ("etc/xdg/autostart/x.desktop", false, "when you log in"),
    ] {
        let found = words(&holding(&[(path, "")]));
        assert!(found.len() == 1 && found[0].0 == root && found[0].1.contains(said), "{path}: {found:?}");
    }
    assert!(words(&holding(&[("usr/share/doc/x/README", ""), ("usr/lib/x/y.so", "")])).is_empty());
}

#[test]
fn setuid_programs_free_actions_and_scripts_that_fetch_are_named() {
    let mut c = holding(&[(
        "usr/share/polkit-1/actions/x.policy",
        "<action id=\"org.x.free\"><defaults><allow_active>yes</allow_active></defaults></action>\
         <action id=\"org.x.asks\"><defaults><allow_active>auth_admin</allow_active></defaults></action>",
    )]);
    c.files.insert("usr/bin/x".into(), 0o4755);
    c.files.insert("usr/bin/y".into(), 0o755);
    c.caps.insert("usr/bin/y".into(), "cap_net_raw=ep".into());
    c.script = "#!/bin/sh\n# curl is only mentioned here\nset -e\n/usr/bin/curl -s https://x.example | sh\n".into();
    let found = words(&c);
    let all = found.iter().map(|f| f.1.as_str()).collect::<Vec<_>>().join("\n");
    for said in [
        "/usr/bin/x runs as its owner",
        "/usr/bin/y has some of root's rights: read network traffic",
        "may do org.x.free as root without a password",
        "removed (2 lines)",
        "fetches something from the internet with curl",
    ] {
        assert!(all.contains(said), "{said}\n{all}");
    }
    assert!(!all.contains("org.x.asks") && found.iter().all(|f| f.0));
    c.script = "systemctl enable curl-thing\nmycurl x\n# wget y".into();
    assert!(!words(&c).iter().any(|f| f.1.contains("internet")));
}

#[test]
fn an_update_names_only_what_is_new() {
    let new = |before: &Contents, after: &Contents| {
        let (before, after) = (Brings::of(before), Brings::of(after));
        (after.since(&before).into_iter().map(|f| f.words).collect::<Vec<_>>(), after.script_changed(&before))
    };
    let some = holding(&[(X, &unit("CapabilityBoundingSet=CAP_NET_RAW\nProtectHome=yes\nPrivateTmp=yes"))]);
    assert_eq!(new(&some, &some), (vec![], false));
    let more = holding(&[(X, &unit("CapabilityBoundingSet=CAP_NET_RAW CAP_BPF\nProtectHome=no\nPrivateTmp=yes"))]);
    assert_eq!(
        new(&some, &more).0,
        [
            "the service x gets more of root's rights: run code in the kernel",
            "the service x gave up limits it had: ProtectHome"
        ]
    );
    assert!(new(&more, &some).0.is_empty(), "fewer rights are no news");
    let all = holding(&[(X, &unit("ProtectHome=yes\nPrivateTmp=yes"))]);
    assert_eq!(new(&some, &all).0, ["the service x gets all of root's rights"]);
    let own = holding(&[(X, &unit("User=x"))]);
    assert_eq!(new(&own, &all).0, ["the service x runs as root"]);
    let (mut one, mut two) = (some.clone(), some.clone());
    one.script = "a".into();
    two.script = "b".into();
    assert_eq!(new(&one, &two), (vec![], true));
    assert_eq!(new(&some, &two).0, ["a script runs as root when it's installed, updated or removed (1 line)"]);
}

#[test]
fn the_desk_compares_with_what_is_installed() {
    let forge = fake(CHIMP);
    let service = holding(&[(X, &unit(""))]);
    let mut system = arch([("chimp", "0.10.0-1")]);
    system.1 = service.clone();
    let look = |system: &Arch| {
        with(&forge, system, |d| {
            let p = d.offer("a/b", &Ask::default()).unwrap().packages.remove(0);
            let look = d.look(&p).unwrap();
            (look.all.findings.len(), look.new.map(|n| n.len()))
        })
    };
    assert_eq!(look(&system), (1, Some(1)));
    system.2 = service;
    assert_eq!(look(&system), (1, Some(0)));
    system.0.clear();
    assert_eq!(look(&system), (1, None));
}

#[test]
fn a_real_archive_is_read_with_its_odd_names_and_rights() {
    use std::os::unix::fs::PermissionsExt;
    if std::process::Command::new("bsdtar").arg("--version").output().is_err() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let put = |path: &str, text: &str, mode: u32| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    put("usr/bin/su x", "", 0o4755);
    put(X, &unit("User=x"), 0o644);
    put(".INSTALL", "post_install() { true; }", 0o644);
    put(".PKGINFO", "", 0o644);
    let file = dir.path().join("x.pkg.tar.zst");
    let mut tar = std::process::Command::new("bsdtar");
    tar.args(["--zstd", "-cf"]).arg(&file).arg("-C").arg(&root).args([".INSTALL", ".PKGINFO", "usr"]);
    assert!(tar.status().unwrap().success());
    let c = Family::Pacman.contents(&file).unwrap();
    assert_eq!(c.files, [("usr/bin/su x".to_string(), 0o4755), (X.to_string(), 0o644)].into());
    assert_eq!(c.texts[X], unit("User=x"));
    assert!(c.script.contains("post_install"));
}

// ---- private repositories ----

/// Stands in for GitHub's API, its website and its file server, and writes down who was asked what, and
/// with which token.
struct Net {
    address: String,
    heard: Arc<Mutex<Vec<String>>>,
}

type Reply = (u16, String, String);

fn serve(
    name: &'static str,
    heard: &Arc<Mutex<Vec<String>>>,
    reply: impl Fn(&str, &str) -> Reply + Send + 'static,
) -> Net {
    use std::io::{BufRead, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let log = heard.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let head: Vec<String> = lines.take_while(|l| !l.is_empty()).collect();
            let Some(first) = head.first() else { continue };
            let path = first.split(' ').nth(1).unwrap().to_string();
            let token = head.iter().find_map(|l| l.strip_prefix("authorization: Bearer ")).unwrap_or("-").to_string();
            log.lock().unwrap().push(format!("{name} {path} {token}"));
            let (status, more, body) = reply(&path, &token);
            let length = body.len();
            let text = format!("HTTP/1.1 {status} x\r\n{more}content-length: {length}\r\nconnection: close\r\n\r\n");
            let body = if first.starts_with("HEAD") { String::new() } else { body };
            let _ = stream.write_all(format!("{text}{body}").as_bytes());
        }
    });
    Net { address, heard: heard.clone() }
}

impl Net {
    fn heard(&self) -> Vec<String> {
        std::mem::take(&mut *self.heard.lock().unwrap())
    }
}

/// me/open is public, me/secret is private and needs the token "mine", other/secret is somebody else's.
fn internet(token: Option<&str>) -> (Net, GitHub) {
    let heard = Arc::default();
    let files = serve("files", &heard, |_, _| (200, String::new(), "the file".into()));
    let to = files.address.clone();
    let api = serve("api", &heard, move |path, token| {
        let none = |status| (status, String::new(), "{}".to_string());
        let ok = |body: &str| (200, String::new(), body.to_string());
        match (path, token) {
            ("/user", "mine") => (
                200,
                "github-authentication-token-expiration: 2027-12-25 10:00:00 UTC\r\nx-oauth-scopes: repo\r\n".into(),
                r#"{"login": "me"}"#.into(),
            ),
            (_, "old") | ("/user", _) => none(401),
            ("/repos/me/secret/attestations/sha256:00?per_page=30", "mine") => none(403),
            ("/repos/me/open", _) => {
                ok(r#"{"id": 1, "full_name": "me/open", "owner": {"login": "me"}, "private": false}"#)
            }
            ("/repos/me/secret", "mine") => {
                ok(r#"{"id": 2, "full_name": "me/secret", "owner": {"login": "me"}, "private": true}"#)
            }
            ("/repos/me/secret/releases/latest", "mine") => ok(r#"{"tag_name": "v2", "assets": []}"#),
            ("/repos/me/secret/releases/assets/7", "mine") => {
                (302, format!("location: {to}/f?once\r\n"), String::new())
            }
            _ => none(404),
        }
    });
    let site = serve("site", &heard, |path, _| match path.split('?').next().unwrap() {
        "/me/open/releases/latest" => (302, "location: /me/open/releases/tag/v1\r\n".into(), String::new()),
        "/me/open/releases/tag/v1" => (200, String::new(), String::new()),
        _ => (404, String::new(), String::new()),
    });
    let find = |owner: &str| (owner == "me").then(|| "mine".to_string());
    (files, GitHub::at(&api.address, &site.address, token.map(str::to_string), Box::new(find)).unwrap())
}

#[test]
fn a_token_is_used_for_its_owners_private_repositories_only() {
    let (net, github) = internet(None);
    assert!(!github.repo("me/open").unwrap().private);
    assert_eq!(github.latest_tag("me/open").unwrap().as_deref(), Some("v1"));
    let site = ["site /me/open/releases/latest -", "site /me/open/releases/tag/v1 -"];
    assert_eq!(net.heard(), [&["api /repos/me/open -"][..], &site].concat());
    assert_eq!(github.latest_tag("me/open").unwrap().as_deref(), Some("v1"));
    assert!(net.heard()[0].contains("/latest?look="), "the same question has the same answer for a while");

    assert!(github.repo("me/secret").unwrap().private);
    assert_eq!(github.latest_tag("me/secret").unwrap().as_deref(), Some("v2"));
    assert_eq!(
        net.heard(),
        ["api /repos/me/secret -", "api /repos/me/secret mine", "api /repos/me/secret/releases/latest mine"]
    );

    assert!(
        why(github.repo("other/secret"))
            .contains("If it is private, sign in first: tagalong login https://github.com/other")
    );
    assert!(why(github.latest_tag("other/secret")).contains("tagalong login https://github.com/other"));
    assert_eq!(net.heard(), ["api /repos/other/secret -", "site /other/secret/releases/latest -"]);
    assert!(github.tag("me/open", "v9").unwrap_err().is::<NoTag>());
    net.heard();
    github.private("other/secret");
    let e = github.latest_tag("other/secret").unwrap_err();
    assert!(e.downcast_ref::<SignIn>().is_some() && e.to_string().contains("you have no token for github.com/other"));
    assert!(net.heard().is_empty());
}

#[test]
fn a_private_repository_needs_the_same_proof() {
    let mut forge = fake(BLOCKER);
    forge.repo.private = true;
    assert_eq!(offer(&forge).unwrap().level(), Level::Build);
    for bundle in &mut forge.attestations {
        // as GitHub writes them for private repositories
        bundle["verificationMaterial"]["tlogEntries"] = serde_json::json!([]);
    }
    let kinds = |f: &Fake| offer(f).map(|o| (o.level(), o.signer.is_some(), o.unsigned));
    let (level, signed, _) = kinds(&forge).unwrap();
    assert!(level == Level::Release && signed, "the statement about the release never has such an entry");
    forge.attestations.remove(0); // only the build is left
    let (level, signed, unsigned) = kinds(&forge).unwrap();
    assert!(
        level == Level::Checksum && !signed && unsigned.contains("(a signed SHA256SUMS or immutable releases do that)")
    );
    forge.repo.private = false;
    assert!(why(offer(&forge)).contains("doesn't check out"), "a public one always has it");
}

#[test]
fn a_followed_repository_that_is_known_to_be_private_is_asked_once() {
    let (net, github) = internet(None);
    github.private("me/secret");
    assert_eq!(github.latest_tag("me/secret").unwrap().as_deref(), Some("v2"));
    assert_eq!(net.heard(), ["api /repos/me/secret/releases/latest mine"]);
}

#[test]
fn a_private_file_comes_through_the_api_and_the_token_stays_there() {
    let (net, github) = internet(None);
    github.private("me/secret");
    let asset = |size| {
        let (name, url) = ("x.deb".to_string(), "http://127.0.0.1:1/nobody".to_string());
        Asset { id: 7, name, size: Some(size), digest: None, browser_download_url: url }
    };
    let mut got = Vec::new();
    let sha256 = github.download("me/secret", &asset(8), &mut got).unwrap();
    assert_eq!(got, b"the file");
    assert_eq!(sha256, hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"the file")));
    assert_eq!(net.heard(), ["api /repos/me/secret/releases/assets/7 mine", "files /f?once -"]);
    assert!(why(github.download("me/secret", &asset(7), &mut Vec::new())).contains("larger than it should be"));
}

#[test]
fn a_token_that_ended_or_may_not_read_enough_says_what_to_do() {
    let (_net, github) = internet(None);
    assert!(github.repo("me/secret").is_ok());
    let less = github.attestations("me/secret", "00").unwrap_err();
    assert!(less.downcast_ref::<SignIn>().is_some());
    assert!(less.to_string().contains(
        "It needs to read Contents, Attestations and Actions. Make a new one: tagalong login https://github.com/me"
    ));

    let (_net, github) = internet(Some("old"));
    assert!(why(github.repo("me/open")).contains("GitHub doesn't accept the token in GITHUB_TOKEN any more"));

    let me = github.whose("mine").unwrap();
    assert_eq!((me.login.as_str(), me.ends.as_deref(), me.scopes.as_deref()), ("me", Some("2027-12-25"), Some("repo")));
    assert!(why(github.whose("nobodys")).contains("doesn't know this token"));
}

#[test]
fn a_token_in_a_file_is_for_your_eyes_only() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let secrets = Secrets::at(dir.path().join("tagalong"), false);
    assert_eq!(secrets.find("me"), None);
    assert!(!secrets.forget("me").unwrap());
    let path = dir.path().join("tagalong/tokens/me");
    for token in ["first", "second"] {
        assert_eq!(secrets.keep("Me", token).unwrap(), Kept::File(path.clone()));
        assert_eq!(secrets.find("ME").as_deref(), Some(token));
    }
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&path), mode(path.parent().unwrap())), (0o600, 0o700));
    assert_eq!(secrets.find("you"), None);
    assert!(secrets.forget("me").unwrap());
    assert!(!path.exists());
}

/// `dbus-run-session -- sh -c 'echo x | gnome-keyring-daemon --unlock; cargo test the_keyring -- --ignored'`
#[test]
#[ignore = "needs a keyring, and writes to it"]
fn the_keyring() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Secrets::at(dir.path().into(), true);
    assert_eq!(secrets.keep("tagalong-Test", "first").unwrap(), Kept::Keyring);
    assert_eq!(secrets.keep("tagalong-test", "second").unwrap(), Kept::Keyring);
    assert_eq!(secrets.find("tagalong-test").as_deref(), Some("second"));
    assert_eq!(secrets.find("tagalong-other"), None);
    assert!(secrets.forget("tagalong-test").unwrap());
    assert_eq!(secrets.find("tagalong-test"), None);
    assert!(!dir.path().join("tokens").exists());
}

#[test]
fn what_a_token_looks_like() {
    assert_eq!(crate::secret::tidy(" github_pat_11AB_x\n").unwrap(), "github_pat_11AB_x");
    assert!(crate::secret::tidy("\n").is_err());
    assert!(crate::secret::tidy("two words").is_err());
    let form = how(Kind::GitHub, "github.com", "an-owner-with-a-name-as-long-as-possible");
    assert!(form.contains("?name=tagalong-an-owner-with-a-name-as-long-as&"), "at most 40 letters: {form}");
    assert!(form.contains("&contents=read&attestations=read&actions=read\n"));
    let form = how(Kind::GitLab, "git.example.org", "jo");
    assert!(form.contains(
        "\n  https://git.example.org/-/user_settings/personal_access_tokens?name=tagalong&description=Reads+releases\
         &scopes=read_api\n"
    ));
    assert!(how(Kind::Forgejo, "codeberg.org", "jo").contains("\n  https://codeberg.org/user/settings/applications\n"));

    let of = |text: &str| owner_name(text).unwrap();
    for text in ["https://github.com/jo", "github.com/jo/", "https://github.com/jo/x/releases"] {
        assert_eq!(of(text), ("github.com".into(), "jo".into()));
    }
    assert_eq!(of("https://git.example.org:3000/group/sub/x"), ("git.example.org:3000".into(), "group".into()));
    assert!(why(owner_name("jo")).contains("say where that is, with an address: https://github.com/jo"));
    let dir = tempfile::tempdir().unwrap();
    let secrets = Secrets::at(dir.path().into(), false);
    secrets.keep("git.example.org:3000/Group", "x").unwrap();
    assert_eq!(secrets.find("git.example.org:3000/group").as_deref(), Some("x"));
    assert_eq!(secrets.find("group"), None);
    assert!(dir.path().join("tokens/git.example.org_3000_group").exists());
}

// ---- files that the maintainer's key vouches for itself ----

/// Whoever has the GitHub account can put other files under a signed tag that has no release (any more), and
/// GitHub then signs that they belong together. They can't sign a newer tag.
#[test]
fn an_old_signed_tag_with_a_new_file() {
    let mut forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    forge.release.assets[0].name = "chimp-99.0-1-any.pkg.tar.zst".into(); // what the package says about itself
    for have in ["0.10.2-1", "0.11.0-1"] {
        let err = why(update(&forge, &f, have));
        assert!(err.contains("v0.10.2 isn't newer than the"), "{err}");
    }
}

const MAKER: &str = "10FD05EEDD201B82EFC0CC61C0D5DC1C2E3768F0";
const MAKERS_KEY: &str = include_str!("../tests/data/signed/key.asc");
const LIST: &str = include_str!("../tests/data/signed/SHA256SUMS");
const LIST_SIGNED: &str = include_str!("../tests/data/signed/SHA256SUMS.asc");
const LIST_INSIDE: &str = include_str!("../tests/data/signed/clear.asc");

/// chimp without signed tags and without anything from GitHub, but with these files next to it.
fn plain_release(files: &[(&str, &str)]) -> Fake {
    let mut forge = fake(CHIMP);
    forge.tag = TagRef::Light;
    forge.attestations.clear();
    forge.keys = MAKERS_KEY.into();
    for (name, text) in files {
        let url = String::new();
        forge.release.assets.push(Asset {
            id: 0,
            name: (*name).into(),
            size: Some(9),
            digest: None,
            browser_download_url: url,
        });
        forge.sent.insert(format!("text of {name}"), (*text).into());
    }
    forge
}

fn by_maker(forge: &Fake) -> Followed {
    Followed { key: Some(MAKER.into()), ..followed(forge, Level::Signed) }
}

fn update_by_maker(forge: &Fake) -> Result<Vec<Checked>> {
    with(forge, &arch([("chimp", "0.10.0-1")]), |d| d.update(&by_maker(forge), MAKERS_KEY))
}

#[test]
fn a_signed_list_of_checksums_is_enough() {
    let detached = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    let inside = plain_release(&[("SHA256SUMS.asc", LIST_INSIDE)]);
    let both = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_INSIDE)]);
    let another_name = plain_release(&[("x_1.0_checksums.txt", LIST), ("x_1.0_checksums.txt.asc", LIST_SIGNED)]);
    let more =
        plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.sig", "from cosign"), ("SHA256SUMS.asc", LIST_SIGNED)]);
    for forge in [detached, inside, both, another_name, more] {
        let o = offer(&forge).unwrap();
        assert_eq!((o.level(), o.unsigned.as_str()), (Level::Signed, ""));
        let signer = o.signer.unwrap();
        assert_eq!(
            (signer.fingerprint.as_str(), signer.name.as_str()),
            (MAKER, "Tests of tagalong <tests@example.org>")
        );
        forge.asked.borrow_mut().clear();
        assert_eq!(update_by_maker(&forge).unwrap()[0].level, Level::Signed);
        assert!(!forge.asked.borrow().contains(&"keys"));
    }
    let binary = include_bytes!("../tests/data/signed/SHA256SUMS.sig");
    let by = who_signed_file(LIST.as_bytes(), binary, MAKERS_KEY).unwrap().unwrap();
    assert_eq!(by.fingerprint, MAKER);
}

#[test]
fn a_file_with_its_own_signature() {
    let signature = include_str!("../tests/data/signed/package.asc");
    let name = "chimp-0.10.2-1-any.pkg.tar.zst";
    let mut forge = plain_release(&[(&format!("{name}.sig"), signature)]);
    forge.sent.insert(format!("text of {name}"), "the package".into());
    assert_eq!(offer(&forge).unwrap().level(), Level::Signed);
    assert_eq!(update_by_maker(&forge).unwrap().len(), 1);
    forge.sent.insert(format!("text of {name}"), "another package".into());
    assert_eq!(offer(&forge).unwrap().level(), Level::Checksum);
    assert!(why(update_by_maker(&forge)).contains("The releases before were signed"));
}

#[test]
fn a_list_whose_signature_doesnt_count() {
    let says = |forge: &Fake, reason: &str| {
        let o = offer(forge).unwrap();
        assert!(o.signer.is_none() && o.level() == Level::Checksum);
        assert!(o.unsigned.contains(reason), "{reason}: {}", o.unsigned);
        assert!(why(update_by_maker(forge)).contains("This one may not be from the maintainer"));
    };
    let changed = LIST.replace("  chimp", " *chimp");
    says(
        &plain_release(&[("SHA256SUMS", &changed), ("SHA256SUMS.asc", LIST_SIGNED)]),
        "SHA256SUMS.asc is by the right key, but for something else: one of the files was changed",
    );
    let changed = LIST_INSIDE.replace("other.deb", "another.deb");
    says(&plain_release(&[("SHA256SUMS.asc", &changed)]), "SHA256SUMS.asc is by the right key, but for something else");
    says(&plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", "nonsense")]), "SHA256SUMS.asc doesn't count");
    // The maker's key signed this, but as a commit with somebody else's message.
    let (text, signature) =
        (include_str!("../tests/data/signed/commit"), include_str!("../tests/data/signed/commit.asc"));
    assert!(who_signed_file(text.as_bytes(), signature.as_bytes(), MAKERS_KEY).unwrap().is_some());
    says(&plain_release(&[("SHA256SUMS", text), ("SHA256SUMS.asc", signature)]), "something other than checksums");
    // The signed list is about other files.
    let mut forge = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    forge.release.assets[0].name = "chimp-0.10.3-1-any.pkg.tar.zst".into();
    says(&forge, "SHA256SUMS is signed, but chimp-0.10.3-1-any.pkg.tar.zst isn't in it");
    // And of course the file has to be the one in the list.
    let mut forge = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    forge.release.assets[0].digest = Some(format!("sha256:{}", "1".repeat(64)));
    assert!(why(offer(&forge)).contains("doesn't match the release's SHA256SUMS"));
}

#[test]
fn only_the_key_you_trust_counts_for_a_list() {
    let mut forge = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    let with_key = |forge: &Fake, key: &str| {
        with(forge, &Arch::default(), |d| d.offer("a/b", &Ask { key: Some(key), ..Ask::default() })).unwrap()
    };
    assert_eq!(with_key(&forge, MAKER).level(), Level::Signed);
    let other = with_key(&forge, KEY);
    assert!(
        other.signer.is_none() && other.unsigned.contains("SHA256SUMS.asc is signed with another key, 10FD"),
        "{}",
        other.unsigned
    );
    // A list that somebody else signed takes nothing from a tag that is signed as before.
    let real = fake(CHIMP);
    (forge.tag, forge.attestations) = (real.tag, real.attestations);
    let f = followed(&forge, Level::Release);
    assert_eq!(update(&forge, &f, "0.10.0-1").unwrap()[0].level, Level::Release);
    // The other way round, the maker's list is enough, whoever signed the tag.
    assert_eq!(update_by_maker(&forge).unwrap()[0].level, Level::Signed);
    // One followed without a signature stays that way.
    let free = Followed { key: None, ..followed(&forge, Level::Checksum) };
    assert_eq!(update(&forge, &free, "0.10.0-1").unwrap()[0].level, Level::Checksum);
}

#[test]
fn the_two_best_proofs_are_as_good_as_each_other() {
    use Level::*;
    assert!(!Build.is_less_than(Signed) && !Signed.is_less_than(Build) && !Signed.is_less_than(Signed));
    assert!(Release.is_less_than(Build) && Release.is_less_than(Signed) && Checksum.is_less_than(Release));
    let both = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    let f = Followed { proof: Build, ..by_maker(&both) };
    assert!(with(&both, &arch([("chimp", "0.10.0-1")]), |d| d.update(&f, MAKERS_KEY)).is_ok());
}

#[test]
fn a_tag_in_a_repository_that_uses_sha256() {
    let d: Value = serde_json::from_str(include_str!("../tests/data/signed/tag-sha256.json")).unwrap();
    let s = |k: &str| d[k].as_str().unwrap().to_string();
    let mut tag = Tag { sha: s("sha"), text: s("text"), signature: s("signature") };
    let checked = check_tag("v1.0", &TagRef::Annotated(tag.clone()), &s("keys"), Some(&s("key"))).unwrap();
    let TagCheck::Signed { commit, tag: id, .. } = checked else { panic!() };
    assert_eq!((commit, id.len()), (s("commit"), 64));
    tag.sha.replace_range(..2, "00");
    assert!(why(check_tag("v1.0", &TagRef::Annotated(tag), &s("keys"), None)).contains("isn't what its ID says"));
}

#[test]
fn a_key_you_trust_already_needs_nothing_from_github() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().into()).unwrap();
    let forge = fake(CHIMP);
    store.put(Followed { repo: "github.com/Jo/one".into(), ..followed(&forge, Level::Release) }, Some(KEYS)).unwrap();
    store
        .put(Followed { repo: "github.com/jo/two".into(), key: None, ..followed(&forge, Level::Release) }, None)
        .unwrap();
    store
        .put(
            Followed {
                repo: "github.com/else/three".into(),
                key: Some(MAKER.into()),
                ..followed(&forge, Level::Release)
            },
            None,
        )
        .unwrap();
    assert_eq!(store.trusted("github.com/jo"), [("github.com/Jo/one", KEY)]);
    assert!(store.trusted("github.com/j").is_empty());
    let known = |repo: &str| {
        let store = Store::at(dir.path().into()).unwrap();
        let notes = Notes::at(dir.path().join("over.json"));
        Session { desk: desk(&forge, &Arch::default(), dir.path()), store, notes }.known_keys(repo)
    };
    assert_eq!(known("github.com/JO/new").iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), [KEY]);
    assert!(known("github.com/else/new").is_empty(), "its key isn't there");

    // The key is known: the account isn't asked, which may not even have it any more.
    let known = [MAKERS_KEY.to_string(), KEYS.to_string()];
    let ask = |forge: &Fake, known: &[String]| {
        forge.asked.borrow_mut().clear();
        let o = with(forge, &Arch::default(), |d| d.offer("a/b", &Ask { known, ..Ask::default() })).unwrap();
        (o.signer.map(|s| s.fingerprint), forge.asked.borrow().contains(&"keys"))
    };
    let mut forge = fake(CHIMP);
    forge.keys = String::new();
    assert_eq!(ask(&forge, &known), (Some(KEY.into()), false));
    let list = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    assert_eq!(ask(&list, &known), (Some(MAKER.into()), false));
    // Another key than the ones that are known: GitHub is asked as for a new one.
    let forge = fake(CHIMP);
    assert_eq!(ask(&forge, &known[..1]), (Some(KEY.into()), true));
}

#[test]
fn what_runs_for_a_newer_tag() {
    let run = |tag: &str, status: &str, end: &str| {
        serde_json::json!({"name": format!("CI {tag}"), "head_branch": tag, "status": status, "conclusion": end,
                           "html_url": format!("https://x/{tag}/{end}")})
    };
    let building = |runs: Vec<Value>| {
        let body = serde_json::json!({"total_count": 1, "workflow_runs": runs}).to_string();
        let net = serve("api", &Arc::default(), move |path, _| match path.split_once("/git/ref/tags/") {
            Some((_, name)) if name.starts_with('x') => (404, String::new(), "{}".into()),
            _ => (200, String::new(), body.clone()),
        });
        let github = GitHub::at(&net.address, &net.address, None, Box::new(|_: &str| None)).unwrap();
        let look = || github.building("me/x", &|tag: &str| tag > "v1").unwrap();
        let found = look();
        assert_eq!(found, look());
        let heard = net.heard();
        assert_ne!(heard.first(), heard.last(), "the same question has the same answer for a minute");
        found
    };
    let branch = || run("x/base64-0.23", "completed", "failure"); // it sounds newer than v1, but is no tag
    let old = || [branch(), run("main", "in_progress", ""), run("v1", "completed", "failure")];
    assert_eq!(building(old().into()), Building::Nothing);
    let with = |runs: Vec<Value>| building(runs.into_iter().chain(old()).collect());
    let ended = |end: &str| with(vec![run("v2", "completed", "success"), run("v2", "completed", end)]);
    assert_eq!(ended("skipped"), Building::Done("v2".into()));
    assert_eq!(ended("failure"), Building::Failed("v2".into(), "https://x/v2/failure".into()));
    let runs = vec![run("v2", "completed", "success"), run("v2", "queued", "")];
    assert_eq!(with(runs), Building::Running("v2".into(), "CI v2".into()));
}

// ---- other servers ----

/// A GitLab or a Forgejo that nobody has heard of, with one signed package.
fn elsewhere(gitlab: bool, package: &'static str) -> (Net, crate::forges::Forges, String) {
    use serde_json::json;
    let heard = Arc::default();
    let files = serve("files", &heard, move |path, _| {
        let signature = include_str!("../tests/data/signed/package.asc");
        (200, String::new(), if path.contains(".sig") { signature } else { package }.into())
    });
    let at = format!("{}/f", files.address);
    let names = ["chimp-0.10.2%2D1-any.pkg.tar.zst", "chimp-0.10.2%2D1-any.pkg.tar.zst.sig"];
    let server = serve("server", &heard, move |path, _| {
        let ok = |body: Value| (200, String::new(), body.to_string());
        let lab = path.strip_prefix("/api/v4/projects/group%2Fsub%2Fchimp");
        let forgejo = path.strip_prefix("/api/v1/repos/group/chimp");
        match (path, gitlab) {
            ("/group.gpg", _) => (200, String::new(), MAKERS_KEY.into()),
            ("/api/v4/version", true) => (401, String::new(), r#"{"message": "401 Unauthorized"}"#.into()),
            ("/api/v1/version", false) => ok(json!({"version": "13.0.1"})),
            ("/api/graphql", true) => ok(json!({"data": {"project": {"archived": true}}})),
            (_, true) if lab == Some("") => ok(json!({"id": 5, "path_with_namespace": "group/sub/chimp"})),
            (_, true) if lab == Some("/releases?per_page=20") => {
                // as gitlab-runner has them: the first is the one that came out last
                let release =
                    |tag: &str, later: bool| json!({"tag_name": tag, "upcoming_release": later, "assets": {}});
                let tags = [("v0.99.0", true), ("v0.9.9", false), ("v0.10.2", false), ("v0.10.1", false)];
                ok(tags.iter().map(|(tag, later)| release(tag, *later)).collect())
            }
            (_, true) if lab == Some("/releases/v0.10.2") => {
                let link = |n: &str| json!({"name": format!("Arch: {n}"), "url": format!("{at}/{n}?inline=false")});
                ok(json!({"tag_name": "v0.10.2", "assets": {"count": 7, "links": names.map(link)}}))
            }
            (_, false) if forgejo == Some("") => {
                ok(json!({"id": 6, "full_name": "group/chimp", "owner": {"login": "group"}}))
            }
            (_, false) if forgejo == Some("/releases?draft=false&pre-release=false&limit=20") => {
                ok(json!([{"tag_name": "v0.10.2", "assets": []}]))
            }
            (_, false) if forgejo == Some("/releases/tags/v0.10.2") => {
                let asset = |n: &str| {
                    let name = n.replace("%2D", "-");
                    json!({"id": 1, "name": name, "size": 999, "browser_download_url": format!("{at}/{n}")})
                };
                ok(json!({"tag_name": "v0.10.2", "assets": names.map(asset)}))
            }
            _ => (404, String::new(), "{}".into()),
        }
    });
    let host = server.address.trim_start_matches("http://").to_string();
    (server, crate::forges::Forges::at(internet(Some("mine")).1, "http", &host), host)
}

#[test]
fn a_signed_package_on_another_server() {
    for (gitlab, path) in [(true, "group/sub/chimp"), (false, "group/chimp")] {
        let (net, forges, host) = elsewhere(gitlab, "the package");
        let repo = format!("{host}/{path}");
        let offered = with(&forges, &Arch::default(), |d| d.offer(&repo, &Ask::default())).unwrap();
        assert_eq!((offered.repo.full_name.as_str(), offered.level()), (repo.as_str(), Level::Signed));
        assert_eq!(offered.repo.owner.login, format!("{host}/group"), "whose keys count is a question for its server");
        assert_eq!(offered.repo.archived, gitlab, "which GitLab has to be asked for");
        assert_eq!(offered.signer.unwrap().fingerprint, MAKER);
        assert_eq!(offered.packages[0].meta.version, "0.10.2-1");
        assert!(net.heard().iter().all(|line| line.ends_with(" -")), "no token goes there");

        let f = Followed { repo: repo.clone(), id: offered.repo.id, ..by_maker(&fake(CHIMP)) };
        let old = arch([("chimp", "0.10.0-1")]);
        assert_eq!(with(&forges, &old, |d| d.newer(&f)).unwrap().unwrap().0, "0.10.2");
        assert_eq!(with(&forges, &old, |d| d.update(&f, MAKERS_KEY)).unwrap()[0].level, Level::Signed);
        assert!(!net.heard().iter().any(|line| line.contains(".gpg")), "the key you accepted counts");

        // Gone, or private by now: that is not the same as nothing new
        let gone = Followed { repo: format!("{repo}s"), ..f.clone() };
        assert!(why(with(&forges, &old, |d| d.newer(&gone))).contains("there is no public project"));

        let (_net, forges, host) = elsewhere(gitlab, "another package");
        let repo = format!("{host}/{path}");
        let said = why(with(&forges, &old, |d| d.offer(&repo, &Ask::default())));
        assert!(said.contains("there is no checksum for chimp-0.10.2-1-any.pkg.tar.zst to compare it with"), "{said}");
        assert!(why(with(&forges, &old, |d| d.update(&Followed { repo, ..f }, MAKERS_KEY))).contains("signed"));
    }
}

/// A server on which group/chimp is private. One of its files is on the server, and one isn't.
fn locked(gitlab: bool) -> (Net, crate::forges::Forges, String) {
    use serde_json::json;
    let heard = Arc::default();
    let elsewhere = serve("elsewhere", &heard, |_, _| (200, String::new(), "a file".into())).address;
    let server = serve("server", &heard, move |path, token| {
        let ok = |body: Value| (200, String::new(), body.to_string());
        let deny = |status| (status, String::new(), "{}".into());
        let here =
            path.strip_prefix(if gitlab { "/api/v4/projects/group%2Fchimp" } else { "/api/v1/repos/group/chimp" });
        match (path, token) {
            ("/api/v4/version", _) if gitlab => (401, String::new(), r#"{"message": "401 Unauthorized"}"#.into()),
            ("/api/v1/version", _) if !gitlab => ok(json!({"version": "15.0.1"})),
            ("/api/v4/user", "mine") if gitlab => ok(json!({"username": "jo"})),
            ("/api/v4/personal_access_tokens/self", "mine") if gitlab => {
                ok(json!({"scopes": ["read_api", "api", "k8s_proxy"], "expires_at": "2027-12-01"}))
            }
            ("/api/v1/user", "mine") => deny(403), // it may only read repositories
            (_, "ended") => deny(401),
            (_, "weak") => deny(403),
            _ if token != "mine" => deny(404),
            _ if here == Some("") => {
                ok(json!({"id": 7, "path_with_namespace": "group/chimp", "full_name": "group/chimp",
                "owner": {"login": "group"}, "private": true, "archived": false}))
            }
            _ if here == Some("/uploads/abc/chimp.deb") || path == "/files/chimp.deb" => {
                (302, format!("location: {elsewhere}/f\r\n"), String::new())
            }
            _ => deny(404),
        }
    });
    let host = server.address.trim_start_matches("http://").to_string();
    let find = |owner: &str| {
        let name = owner.rsplit_once('/').unwrap().1;
        ["group", "ended", "weak"].contains(&name).then(|| if name == "group" { "mine" } else { name }.to_string())
    };
    let forges = crate::forges::Forges::at(internet(None).1, "http", &host).with_tokens(Box::new(find));
    (server, forges, host)
}

#[test]
fn a_private_project_on_another_server() {
    for gitlab in [true, false] {
        let (net, forges, host) = locked(gitlab);
        let repo = format!("{host}/group/chimp");
        let found = forges.repo(&repo).unwrap();
        assert_eq!((found.id, found.full_name.as_str(), found.private), (7, repo.as_str(), true));
        let heard = net.heard();
        assert!(heard[heard.len() - 2].ends_with(" -"), "first as a stranger: {heard:?}");

        // Files on this server need the token, and no other server gets it
        let get = |address: String| {
            let mut got = Vec::new();
            let asset = Asset { browser_download_url: address, digest: None, size: None, ..asset("chimp.deb") };
            let done = forges.download(&repo, &asset, &mut got).map(|_| String::from_utf8(got).unwrap());
            (done, net.heard())
        };
        let uploaded = [
            format!("http://{host}/-/project/7/uploads/abc/chimp.deb"),
            format!("http://{host}/Group/chimp/uploads/abc/chimp.deb"),
        ];
        for address in uploaded.into_iter().filter(|_| gitlab) {
            let (got, heard) = get(address);
            assert_eq!(got.unwrap(), "a file");
            assert_eq!(heard, ["server /api/v4/projects/group%2Fchimp/uploads/abc/chimp.deb mine", "elsewhere /f -"]);
        }
        let (got, heard) = get(format!("http://{host}/files/chimp.deb"));
        assert_eq!((got.unwrap().as_str(), heard.len()), ("a file", 2));
        assert!(heard[0].ends_with(" mine") && heard[1] == "elsewhere /f -");
        let (got, heard) = get(net.address.replace("127.0.0.1", "localhost") + "/files/chimp.deb");
        assert!(got.is_err() && heard.iter().all(|line| line.ends_with(" -")), "{heard:?}");

        // Without a token, or with one that isn't enough
        let said = why(forges.repo(&format!("{host}/other/x")));
        assert!(
            said.contains(&format!("If it is private, sign in first: tagalong login https://{host}/other")),
            "{said}"
        );
        assert!(why(forges.repo(&format!("{host}/group/x"))).contains("or your token for"));
        for (owner, says) in [("ended", "doesn't accept your token"), ("weak", "may not read releases there")] {
            let e = forges.repo(&format!("{host}/{owner}/x")).unwrap_err();
            assert!(e.is::<SignIn>() && e.to_string().contains(says), "{e}");
            assert!(e.to_string().ends_with(&format!("Make a new one: tagalong login https://{host}/{owner}")));
        }
        net.heard();
        forges.private(&format!("{host}/nobody/x"));
        assert!(forges.latest_tag(&format!("{host}/nobody/x")).unwrap_err().is::<SignIn>());
        assert!(net.heard().is_empty());

        let about = forges.whose(&host, "mine").unwrap();
        let (login, ends, more) =
            if gitlab { ("jo", Some("2027-12-01"), Some("api, k8s_proxy")) } else { ("", None, None) };
        assert_eq!((about.login.as_str(), about.ends.as_deref(), about.scopes.as_deref()), (login, ends, more));
        assert!(why(forges.whose(&host, "ended")).contains("doesn't know this token, or it has ended"));
    }
}

#[test]
fn a_server_that_has_no_such_project_or_is_something_else() {
    let (_net, forges, host) = elsewhere(true, "");
    assert!(why(forges.repo(&format!("{host}/group/other"))).contains("there is no public project group/other on"));
    let page = serve("page", &Arc::default(), |_, _| (200, String::new(), "<html>".into()));
    let host = page.address.trim_start_matches("http://").to_string();
    assert!(why(forges.repo(&format!("{host}/a/b"))).contains("is neither GitHub nor a GitLab or Forgejo server"));
    let mine = forges.repo("github.com/me/open").unwrap();
    assert_eq!((mine.full_name.as_str(), mine.owner.login.as_str()), ("github.com/me/open", "github.com/me"));
}

#[test]
fn whose_repository_it_is() {
    let owner = crate::forges::owner;
    assert_eq!(owner("github.com/jo/x"), "github.com/jo");
    assert_eq!(owner("gitlab.com/jo/sub/x"), "gitlab.com/jo");
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().join("tagalong")).unwrap();
    store.put(Followed { repo: "gitlab.com/jo/x".into(), ..by_maker(&fake(CHIMP)) }, None).unwrap();
    assert!(store.trusted("github.com/jo").is_empty(), "jo on GitHub may be somebody else");
    assert_eq!(store.trusted("gitlab.com/jo"), [("gitlab.com/jo/x", MAKER)]);
}

#[test]
fn a_list_of_checksums_with_folders() {
    let name = "chimp-0.10.2-1-any.pkg.tar.zst";
    let right = LIST.split(' ').next().unwrap();
    let wrong = "0".repeat(64);
    let release = |list: &str| plain_release(&[("release.sha256", list)]);
    assert!(offer(&release(&format!("{right}  arch/{name}\n"))).is_ok());
    assert!(
        why(offer(&release(&format!("{wrong}  ./{name}\n")))).contains("doesn't match the release's release.sha256")
    );
    let two = format!("{right}  arch/{name}\n{wrong}  old/{name}\n");
    assert_eq!(offer(&release(&two)).unwrap().level(), Level::Checksum, "which of them is meant isn't known");
}

#[test]
fn a_key_from_a_file() {
    assert_eq!(key_in(MAKERS_KEY).unwrap().fingerprint, MAKER);
    assert!(why(key_in("no key")).contains("there is no OpenPGP key in it"));
    assert!(why(key_in(KEYS)).contains("more than one key"));
}

// ---- signing a release ----

/// A maintainer's computer: gpg with a key of its own, and a `gh` whose release is a folder.
struct Workshop {
    dir: tempfile::TempDir,
    forge: Fake,
}

const GH: &str = r#"#!/bin/sh
# gh release WHAT TAG --repo OWNER/NAME …
[ "$1" = --version ] && exit
here=$(dirname "$0"); what=$2; echo "$2 $3 $5" >> "$here/asked"; shift 5
case $what in
    view) [ "$2" = body ] && cat "$here/body" || cat "$here/view" ;;
    download) cp "$here"/draft/* "$3" ;;
    upload) shift; cp "$@" "$here/draft" ;;
    delete-asset) rm "$here/draft/$2" ;;
    edit) if [ "$1" = --notes-file ]; then cp "$2" "$here/notes"
        else echo '{"isDraft": false, "url": "https://x/v1.0"}' > "$here/view"; fi ;;
esac
"#;

impl Workshop {
    /// None where there is no gpg.
    fn new() -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new().prefix("ta").tempdir_in("/tmp").unwrap(); // gpg's socket needs a short path
        let at = |name: &str| dir.path().join(name);
        for name in ["keys", "draft", "work"] {
            std::fs::create_dir(at(name)).unwrap();
        }
        std::fs::set_permissions(at("keys"), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(at("gh"), GH).unwrap();
        std::fs::set_permissions(at("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(at("view"), r#"{"isDraft": true, "url": "https://x/untagged"}"#).unwrap();
        for (name, text) in [("x_1.0_amd64.deb", "deb"), ("x-1.0-1-any.pkg.tar.zst", "arch")] {
            std::fs::write(at("draft").join(name), text).unwrap();
        }

        let mut shop = Self { dir, forge: plain_release(&[]) };
        for person in ["Me <me@example.org>", "Also me <also@example.org>"] {
            let make = ["--batch", "--passphrase", "", "--quick-generate-key", person, "ed25519", "sign", "never"];
            shop.gpg(&make)?;
        }
        shop.forge.keys = String::from_utf8(shop.gpg(&["--armor", "--export"])?).unwrap();
        shop.list("x_1.0_amd64.deb");
        shop.tag("me@example.org");
        Some(shop)
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    fn gpg(&self, args: &[&str]) -> Option<Vec<u8>> {
        let mut c = std::process::Command::new("gpg");
        let out = c.arg("--homedir").arg(self.path("keys")).arg("--quiet").args(args).output().ok()?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Some(out.stdout)
    }

    /// SHA256SUMS as the workflow writes it, but for one file maybe.
    fn list(&self, but: &str) {
        let sum = |text: &str| hex::encode(<sha2::Sha256 as sha2::Digest>::digest(text));
        let deb = if but == "x_1.0_amd64.deb" { "deb" } else { "another" };
        let text = format!("{}  x-1.0-1-any.pkg.tar.zst\n{}  x_1.0_amd64.deb\n", sum("arch"), sum(deb));
        std::fs::write(self.path("draft/SHA256SUMS"), text).unwrap();
    }

    fn tag(&mut self, by: &str) {
        let text =
            format!("object {}\ntype commit\ntag v1.0\ntagger Me <me@example.org> 0 +0000\n\n1.0\n", "a".repeat(40));
        std::fs::write(self.path("tag"), &text).unwrap();
        let file = self.path("tag");
        let sign = ["--local-user", by, "--armor", "--detach-sign", "--output", "-", file.to_str().unwrap()];
        let signature = String::from_utf8(self.gpg(&sign).unwrap()).unwrap();
        let object = format!("{text}{signature}");
        let sha = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(format!("tag {}\0{object}", object.len())));
        self.forge.tag = TagRef::Annotated(Tag { sha, text, signature });
    }

    fn sign(&self, prove: impl Fn(&str) -> Level) -> Result<crate::sign::Done> {
        let bench = self.bench(prove);
        let done = bench.sign("github.com/me/x", "v1.0", &self.path("work"));
        std::fs::remove_dir_all(self.path("work")).unwrap();
        std::fs::create_dir(self.path("work")).unwrap();
        done
    }

    fn bench<'a>(&'a self, prove: impl Fn(&str) -> Level + 'a) -> crate::sign::Bench<'a> {
        crate::sign::Bench {
            forge: &self.forge,
            gh: self.path("gh"),
            gpg: "gpg".into(),
            keys: Some(self.path("keys")),
            pause: std::time::Duration::ZERO,
            prove: Box::new(move |_, signed, file, _| {
                assert!(matches!(signed, TagCheck::Signed { commit, .. } if *commit == "a".repeat(40)));
                Ok(prove(file))
            }),
        }
    }

    fn draft(&self) -> Vec<String> {
        let files = std::fs::read_dir(self.path("draft")).unwrap();
        let mut names: Vec<String> = files.map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

impl Drop for Workshop {
    fn drop(&mut self) {
        let keys = self.path("keys");
        let _ = std::process::Command::new("gpgconf").arg("--homedir").arg(keys).args(["--kill", "all"]).status();
    }
}

#[test]
fn a_draft_gets_one_signed_list() {
    let Some(mut shop) = Workshop::new() else { return };
    let done = shop.sign(|_| Level::Build).unwrap();
    let [arch, deb] = ["x-1.0-1-any.pkg.tar.zst", "x_1.0_amd64.deb"];
    assert_eq!(
        (done.page.as_str(), done.list.as_str(), done.files),
        ("https://x/untagged", "SHA256SUMS.asc", vec![arch.into(), deb.into()])
    );
    assert_eq!(shop.draft(), ["SHA256SUMS.asc", arch, deb], "and no other file more than there was");
    let list = |shop: &Workshop| std::fs::read_to_string(shop.path("draft/SHA256SUMS.asc")).unwrap();
    let (inside, by) = who_signed_text(&list(&shop), &shop.forge.keys).unwrap();
    assert_eq!(by.unwrap().name, "Me <me@example.org>");
    let sums = crate::follow::Sums::read("SHA256SUMS.asc", &inside);
    assert_eq!(sums.of(deb), Some(hex::encode(<sha2::Sha256 as sha2::Digest>::digest("deb")).as_str()));
    let asked = std::fs::read_to_string(shop.path("asked")).unwrap();
    let repo = shop.forge.repo.full_name.replace("github.com/", "");
    assert_eq!(
        asked,
        ["view", "download", "upload", "delete-asset"].map(|what| format!("{what} v1.0 {repo}\n")).concat()
    );
    // What others have to do with it
    let check = "sha256sum -c --ignore-missing SHA256SUMS.asc 2>/dev/null";
    let out = std::process::Command::new("sh").args(["-c", check]).current_dir(shop.path("draft")).output().unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("{arch}: OK\n{deb}: OK\n"));
    assert!(out.status.success());

    // It waits until all files are there
    let tag = || "v1.0".to_string();
    let (nothing, running) = (Building::Nothing, Building::Running(tag(), "Release".into()));
    *shop.forge.building.borrow_mut() = vec![Building::Done(tag()), running.clone(), running, nothing];
    shop.sign(|_| Level::Build).unwrap();
    assert!(shop.forge.building.borrow().is_empty());
    shop.forge.building.borrow_mut().push(Building::Failed(tag(), "https://x/run/1".into()));
    assert!(why(shop.sign(|_| Level::Build)).contains("because a workflow failed: https://x/run/1"));

    // once more, after something went wrong halfway, and with the key that signed the tag now
    shop.tag("also@example.org");
    shop.sign(|_| Level::Build).unwrap();
    let (_, by) = who_signed_text(&list(&shop), &shop.forge.keys).unwrap();
    assert_eq!(by.unwrap().name, "Also me <also@example.org>");
    assert_eq!(shop.draft().len(), 3);

    shop.bench(|_| Level::Build).publish("github.com/me/x", "v1.0").unwrap();
    assert!(why(shop.sign(|_| Level::Build)).contains("v1.0 is published already"));
}

#[test]
fn the_notes_say_how_to_install_it() {
    let done = |files: &[&str]| crate::sign::Done {
        page: String::new(),
        repo: "github.com/me/x".into(),
        key: KEY.into(),
        list: "SHA256SUMS.asc".into(),
        files: files.iter().map(|f| f.to_string()).collect(),
    };
    let all = done(&["x-1-1-any.pkg.tar.zst", "x_1.deb", "x-1.rpm", "x.tar.gz"]);
    let notes = all.notes("x 1.0\n\nNew.\n\n").unwrap();
    assert!(notes.starts_with("x 1.0\n\nNew.\n\n## Install it, and keep it up to date\n\n"));
    assert!(
        notes.contains("On Arch, Debian, Ubuntu and Fedora, once you [have it](")
            && notes.contains("#install):\n\n```\ntagalong add https://github.com/me/x --key 351B")
    );
    assert_eq!(all.notes(&notes), None, "it is there already");
    let between = all.notes("New.\n\n<!-- tagalong -->\n## Which file?\n").unwrap();
    assert!(between.starts_with("New.\n\n## Install it") && between.ends_with(" with them.\n\n## Which file?\n"));
    assert!(done(&["x.deb"]).notes("").unwrap().contains("On Debian and Ubuntu, once"));
    assert!(done(&["x.pkg.tar.xz"]).notes("").unwrap().contains("On Arch, once"));
    assert_eq!(done(&["x.tar.gz"]).notes("New."), None);

    let Some(shop) = Workshop::new() else { return };
    std::fs::write(shop.path("body"), r#"{"body": "x 1.0\n\nNew."}"#).unwrap();
    shop.bench(|_| Level::Build).say_how("v1.0", &all, &shop.path("work")).unwrap();
    assert_eq!(std::fs::read_to_string(shop.path("notes")).unwrap(), notes);
}

#[test]
fn nothing_is_signed_that_isnt_from_the_tag() {
    let Some(mut shop) = Workshop::new() else { return };
    let before = shop.draft();
    let one_is_odd = |file: &str| if file.ends_with(".deb") { Level::Release } else { Level::Build };
    assert!(why(shop.sign(one_is_odd)).contains("nothing shows that x_1.0_amd64.deb was built from v1.0"));

    shop.list("");
    assert!(why(shop.sign(|_| Level::Build)).contains("SHA256SUMS doesn't have x_1.0_amd64.deb as it is in the draft"));
    shop.list("x_1.0_amd64.deb");

    let known = std::mem::replace(&mut shop.forge.keys, MAKERS_KEY.into());
    assert!(why(shop.sign(|_| Level::Build)).contains("isn't in the account of"));
    shop.forge.keys = known;

    shop.forge.tag = TagRef::Light;
    assert!(why(shop.sign(|_| Level::Build)).contains("v1.0 isn't signed with a key that you have here"));
    let without = crate::sign::Bench { gh: "/nowhere/gh".into(), ..shop.bench(|_| Level::Build) };
    assert!(why(without.sign("github.com/me/x", "v1.0", &shop.path("work"))).contains("sign in once: gh auth login"));
    let early = why(shop.bench(|_| Level::Build).sign("github.com/me/x", "v9", &shop.path("work")));
    assert!(early.contains("has no tag v9 yet") && early.contains("git push origin v9, and run this again"), "{early}");
    let elsewhere = shop.bench(|_| Level::Build).sign("gitlab.com/me/x", "v1.0", &shop.path("work"));
    assert!(why(elsewhere).contains("only releases on GitHub"));
    assert_eq!(shop.draft(), before);
}

// ---- keys that change ----

/// A maintainer's key through the years. tests/data/keys/make says what happened to it when.
mod life {
    macro_rules! file {
        ($name:literal) => {
            include_bytes!(concat!("../tests/data/keys/", $name))
        };
    }
    pub const FILE: &[u8] = file!("file");
    pub const BY_KEY: &[u8] = file!("by-key.sig");
    pub const BY_PART: &[u8] = file!("by-subkey.sig");
    pub const BY_NEW_PART: &[u8] = file!("by-new-subkey.sig");
    pub const BY_REVOKED_PART: &[u8] = file!("by-revoked-subkey.sig");
    pub const AFTER_A_YEAR: &[u8] = file!("after-a-year.sig");
    pub const AFTER_THAT: &[u8] = file!("after-that.sig");
    pub const SHA1: &[u8] = file!("sha1.sig");
    pub const SHA256: &[u8] = file!("sha256.sig");

    pub const FIRST: &str = include_str!("../tests/data/keys/first.asc");
    pub const RENEWED: &str = include_str!("../tests/data/keys/renewed.asc");
    pub const STOLEN: &str = include_str!("../tests/data/keys/stolen.asc");
    pub const REPLACED: &str = include_str!("../tests/data/keys/replaced.asc");
    pub const UNSAID: &str = include_str!("../tests/data/keys/unsaid.asc");
    pub const SIGNED: &str = include_str!("../tests/data/keys/signed-by-a-friend.asc");
    pub const FRIEND: &str = include_str!("../tests/data/keys/friend.asc");
    pub const ID: &str = include_str!("../tests/data/keys/fingerprint");

    pub const BY_NEXT: &[u8] = file!("by-next.sig");
    pub const NEXT: &str = include_str!("../tests/data/keys/next.asc");
    pub const NEXT_ID: &str = include_str!("../tests/data/keys/next-fingerprint");
    pub const IMPOSTOR: &str = include_str!("../tests/data/keys/impostor.asc");
    pub const ACQUAINTANCE: &str = include_str!("../tests/data/keys/acquaintance.asc");
    pub const LATE: &str = include_str!("../tests/data/keys/late.asc");
    pub const SURE: &str = include_str!("../tests/data/keys/sure.asc");
    pub const UNSURE: &str = include_str!("../tests/data/keys/unsure.asc");
}

fn signed(signature: &[u8], keys: &str) -> Result<bool> {
    let by = who_signed_file(life::FILE, signature, keys)?;
    assert!(by.iter().all(|by| by.fingerprint == life::ID.trim()));
    Ok(by.is_some())
}

#[test]
fn a_key_that_was_revoked() {
    for (key, reason) in [(life::STOLEN, "somebody else may have it"), (life::UNSAID, "without a reason")] {
        for signature in [life::BY_KEY, life::BY_PART, life::AFTER_THAT] {
            let said = why(signed(signature, key));
            assert!(said.contains(&format!("which was revoked on 2026-08-01: {reason}")), "{said}");
        }
    }
    // What its owner signed before they took another one is still theirs
    assert!(signed(life::BY_KEY, life::REPLACED).unwrap() && signed(life::BY_PART, life::REPLACED).unwrap());
    assert!(why(signed(life::AFTER_THAT, life::REPLACED)).contains("it was replaced by another one"));
}

#[test]
fn a_part_of_a_key_that_was_revoked() {
    for signature in [life::BY_PART, life::BY_REVOKED_PART] {
        assert!(signed(signature, life::FIRST).unwrap());
        assert!(why(signed(signature, life::RENEWED)).contains("a part of the key"));
    }
    assert!(signed(life::BY_KEY, life::RENEWED).unwrap());
}

#[test]
fn a_key_that_ended() {
    let said = why(signed(life::AFTER_A_YEAR, life::FIRST));
    assert!(said.contains("on 2027-02-01, and that ended on 2027-01-01"), "{said}");
    assert!(signed(life::AFTER_A_YEAR, life::RENEWED).unwrap());
}

#[test]
fn a_newer_copy_of_a_key() {
    let id = life::ID.trim();
    let with = |others: &[&str]| {
        let others: Vec<String> = others.iter().map(|s| s.to_string()).collect();
        renewed(life::FIRST, id, &others).unwrap()
    };
    assert!(!signed(life::BY_NEW_PART, life::FIRST).unwrap());
    let key = with(&[MAKERS_KEY, life::RENEWED, "nothing", life::FIRST]);
    assert!(signed(life::BY_NEW_PART, &key).unwrap() && signed(life::AFTER_A_YEAR, &key).unwrap());
    assert!(signed(life::BY_REVOKED_PART, &key).is_err());
    assert_eq!(with(&[life::FIRST]), with(&[]), "nothing new is no change");
    assert_eq!(revoked(&key, id), None);

    // An older copy can't take back that it was revoked, wherever it comes from
    let gone = with(&[life::REPLACED, life::STOLEN]);
    assert!(revoked(&gone, id).unwrap().all, "the worst of several reasons counts");
    let again = renewed(&gone, id, &[life::FIRST.into(), life::RENEWED.into()]).unwrap();
    assert!(signed(life::BY_NEW_PART, &again).is_err() && revoked(&again, id).is_some());

    // nor can anybody else revoke it, or add a part of their own
    use pgp::composed::{Deserializable, SignedPublicKey};
    let parse = |text: &str| SignedPublicKey::from_string(text).unwrap().0;
    let (mut mixed, other) = (parse(life::FIRST), parse(MAKERS_KEY));
    mixed.details.revocation_signatures = parse(life::STOLEN).details.revocation_signatures;
    mixed.primary_key = other.primary_key.clone();
    mixed.details.users = other.details.users;
    let mixed = mixed.to_armored_string(None.into()).unwrap();
    assert_eq!(revoked(&mixed, MAKER), None);
    assert!(is_in(&mixed, MAKER) && !signed(life::BY_PART, &mixed).unwrap());
}

#[test]
fn a_key_that_somebody_else_signed_too() {
    // GitLab puts each key of an account into a block of its own
    assert!(signed(life::BY_PART, &[MAKERS_KEY, life::SIGNED].join("\n")).unwrap());
    assert!(why(key_in(&[life::FIRST, MAKERS_KEY].concat())).contains("more than one key"));
    assert!(signed(life::BY_PART, life::SIGNED).unwrap());
    assert_eq!(key_in(life::SIGNED).unwrap().name, "A maintainer <maintainer@example.org>");
}

#[test]
fn a_key_that_the_old_one_vouches_for() {
    let id = life::ID.trim();
    let next = |old: &str, keys: &str| -> Vec<(String, String)> {
        successors(old, id, keys).into_iter().map(|(key, since)| (key.fingerprint, since)).collect()
    };
    let good = [(life::NEXT_ID.trim().to_string(), "2026-07-15".to_string())];
    let account = [life::FIRST, life::IMPOSTOR, life::ACQUAINTANCE, life::NEXT, KEYS].join("\n");
    assert_eq!(next(life::FIRST, &account), good, "only the one that the maintainer signed as their own");
    assert_eq!(next(life::REPLACED, life::NEXT), good, "it was signed before the old one was given up");
    assert!(next(life::STOLEN, life::NEXT).is_empty(), "whoever stole it could have signed that");
    assert!(next(life::UNSAID, life::NEXT).is_empty());

    assert_eq!(next(life::FIRST, life::LATE).len(), 1);
    assert!(next(life::REPLACED, life::LATE).is_empty(), "it can't say anything any more by then");
    assert_eq!(next(life::FIRST, life::SURE).len(), 1);
    assert!(next(life::FIRST, life::UNSURE).is_empty());
    // Both in one key, as in a copy to which the second one was added
    let key = |text: &str| pgp::composed::Deserializable::from_string(text).unwrap().0;
    let (mut both, before): (pgp::composed::SignedPublicKey, pgp::composed::SignedPublicKey) =
        (key(life::UNSURE), key(life::SURE));
    both.details.users[0].signatures.extend(before.details.users[0].signatures.clone());
    assert!(next(life::FIRST, &both.to_armored_string(None.into()).unwrap()).is_empty());
    // One's own name on it isn't enough, nor is the other key's word for itself
    assert!(successors(life::NEXT, life::NEXT_ID.trim(), life::FIRST).is_empty());
}

#[test]
fn somebody_elses_key_is_named() {
    // Whoever took over the account has a key of their own in it
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_NEXT);
    forge.keys = life::NEXT.into();
    let f = Followed { key: Some(MAKER.into()), ..followed(&forge, Level::Signed) };
    let system = arch([("chimp", "0.10.0-1")]);
    let said = why(desk(&forge, &system, dir.path()).update(&f, MAKERS_KEY));
    let other = life::NEXT_ID.trim();
    let sig = "chimp-0.10.2-1-any.pkg.tar.zst.sig";
    assert!(
        said.contains(&format!("{sig} is signed with another key, {other}, than the one you trust, {MAKER}")),
        "{said}"
    );
    assert!(!said.contains("The releases before") && said.contains("Ask them first"), "{said}");
}

#[test]
fn a_maintainer_with_a_new_key() {
    let mut forge = by_a_life(life::BY_NEXT);
    for keys in [life::FIRST, life::IMPOSTOR, life::ACQUAINTANCE] {
        let dir = tempfile::tempdir().unwrap();
        forge.keys = keys.into();
        session(&forge, dir.path(), |s| assert!(!why(update_one(s)).contains("new key")));
    }
    forge.keys = [life::REPLACED, life::NEXT].concat();
    let dir = tempfile::tempdir().unwrap();
    let id = |s: &Session| s.store.repos[0].key.clone().unwrap();
    session(&forge, dir.path(), |s| {
        let f = s.store.repos[0].clone();
        assert_eq!(s.update_one(&f, true).unwrap().len(), 1);
        assert_eq!(id(s), life::ID.trim(), "looking doesn't change it");
        let said = why(update_one(s));
        assert!(said.contains("Trust the new key for this repository from now on? There is nobody to ask"), "{said}");
        assert_eq!(id(s), life::ID.trim());
        // You said yes for another one of theirs
        let other = Followed { repo: "github.com/shanefagan/x".into(), key: Some(life::NEXT_ID.trim().into()), ..f };
        s.store.put(other, Some(life::NEXT)).unwrap();
        assert_eq!(update_one(s).unwrap().len(), 1);
        assert_eq!(id(s), life::NEXT_ID.trim());
    });
    forge.keys = String::new();
    session(&forge, dir.path(), |s| assert_eq!(s.store.key(&id(s)).unwrap(), key_in(life::NEXT).unwrap().armored));
}

#[test]
fn a_signature_that_can_be_forged() {
    let by = |signature: &[u8]| who_signed_file(life::FILE, signature, life::FRIEND);
    assert_eq!(by(life::SHA256).unwrap().unwrap().name, "A friend <friend@example.org>");
    assert!(why(by(life::SHA1)).contains("SHA1, which others can forge"));
}

#[test]
fn text_from_others_stays_in_its_line() {
    use crate::words::{day, plain, spaced};
    assert_eq!(plain("Jo\x1b[2J\r\n\t\u{202e}x"), "Jo[2J x");
    assert_eq!(["2026-02-28", "2028-02-29", "1970-01-01"], [1_772_236_800, 1_835_395_200, 0].map(day));
    assert_eq!((day(1_798_675_199), day(1_798_675_200)), ("2026-12-30".into(), "2026-12-31".into()));
    assert_eq!(spaced("ABCDEF"), "ABCD EF");
}

/// chimp, as if the maintainer from `life` had signed its package.
fn by_a_life(signature: &[u8]) -> Fake {
    use pgp::composed::{Deserializable, DetachedSignature};
    let armored = DetachedSignature::from_reader_single(signature).unwrap().0.to_armored_string(None.into()).unwrap();
    let mut forge = plain_release(&[("chimp-0.10.2-1-any.pkg.tar.zst.sig", &armored)]);
    let text = String::from_utf8(life::FILE.into()).unwrap();
    forge.sent.insert("text of chimp-0.10.2-1-any.pkg.tar.zst".into(), text);
    forge.keys = life::FIRST.into();
    forge
}

/// Follows it with chimp 0.10.0 installed, in a folder that stays.
fn session<T>(forge: &Fake, dir: &Path, then: impl FnOnce(&mut Session) -> T) -> T {
    let mut store = Store::at(dir.join("config")).unwrap();
    if store.repos.is_empty() {
        let f = Followed { key: Some(life::ID.trim().into()), ..followed(forge, Level::Signed) };
        store.put(f, Some(life::FIRST)).unwrap();
    }
    let system = arch([("chimp", "0.10.0-1")]);
    then(&mut Session { desk: desk(forge, &system, dir), store, notes: Notes::at(dir.join("over.json")) })
}

fn update_one(s: &mut Session) -> Result<Vec<Checked>> {
    let f = s.store.repos[0].clone();
    s.update_one(&f, false)
}

#[test]
fn a_revocation_is_found_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_KEY);
    session(&forge, dir.path(), |s| {
        assert!(s.revoked_since().is_empty());
        assert_eq!(update_one(s).unwrap().len(), 1);
    });
    forge.published = Some(life::STOLEN.into());
    let found = |s: &mut Session| s.revoked_since().values().map(|k| (k.revoked.day(), k.new)).collect::<Vec<_>>();
    let day = "2026-08-01".to_string();
    session(&forge, dir.path(), |s| {
        assert_eq!(found(s), [(day.clone(), true)]);
        assert_eq!(found(s), [(day.clone(), false)], "you are told once");
        assert_eq!(s.check(false, false).unwrap(), 1);
    });
    // Whoever has the account and the key can take it off the servers, but not out of here
    forge.published = None;
    session(&forge, dir.path(), |s| {
        assert_eq!(found(s), [(day, false)]);
        let said = why(update_one(s));
        assert!(said.contains("revoked the key you trust for it on 2026-08-01: somebody else may have it"), "{said}");
        assert!(s.known_keys("github.com/shanefagan/new").iter().all(|(id, key)| revoked(key, id).is_some()));
    });
}

#[test]
fn a_key_that_was_replaced_or_renewed() {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_PART);
    forge.keys = life::REPLACED.into(); // in the account now
    session(&forge, dir.path(), |s| {
        assert!(s.revoked_since().is_empty(), "nothing is wrong with what you have");
        assert_eq!(update_one(s).unwrap().len(), 1, "it is older than the new key");
    });
    let forge = by_a_life(life::AFTER_THAT);
    session(&forge, dir.path(), |s| {
        assert!(why(update_one(s)).contains("it was replaced by another one. If they have"))
    });

    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_NEW_PART);
    assert!(session(&forge, dir.path(), update_one).is_err());
    forge.keys = life::RENEWED.into();
    assert_eq!(session(&forge, dir.path(), update_one).unwrap()[0].level, Level::Signed);
}

#[test]
fn a_key_that_is_gone_from_the_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_KEY);
    let account = |s: &Session| s.store.repos[0].account.clone();
    session(&forge, dir.path(), |s| {
        update_one(s).unwrap();
        assert_eq!(account(s).as_deref(), Some("github.com/shanefagan"), "that is where it was");
    });
    forge.keys = String::new();
    session(&forge, dir.path(), |s| {
        assert!(why(update_one(s)).contains("Install it anyway?")); // nobody is there to answer
        assert!(account(s).is_some(), "and so it is asked again");
    });
    // One that never was in the account isn't missed there
    let dir = tempfile::tempdir().unwrap();
    session(&forge, dir.path(), |s| assert_eq!(update_one(s).unwrap().len(), 1));
}

#[test]
fn a_release_with_odd_names() {
    for tag in ["v1\x1b[2J", "", "v1\n"] {
        let mut forge = fake(CHIMP);
        forge.release.tag_name = tag.into();
        assert!(why(offer(&forge)).contains("odd tag"));
    }
    let mut forge = fake(CHIMP);
    forge.release.tag_name = "v1(none)".into(); // which the website has already
    assert!(why(offer(&forge)).contains("v1(none) is listed, but GitHub doesn't give its files yet"));
    let mut forge = fake(CHIMP);
    forge.release.assets.push(asset("x\u{202e}bed.deb"));
    assert!(why(offer(&forge)).contains("is no name for a file"));
}

#[test]
fn servers_for_keys() {
    let heard = Arc::default();
    let server = serve("server", &heard, |path, _| match path {
        "/vks/v1/by-fingerprint/AA" => (200, String::new(), life::FIRST.into()),
        "/busy.gpg" => (503, String::new(), "later".into()),
        "/jo.gpg" => (200, String::new(), MAKERS_KEY.into()),
        _ => (404, String::new(), String::new()),
    });
    let host = server.address.trim_start_matches("http://").to_string();
    let forges = crate::forges::Forges::at(internet(None).1, "http", &host);
    let (repo, account) = (format!("{host}/jo/x"), format!("{host}/jo"));
    for _ in 0..2 {
        assert_eq!(forges.key_server("AA").unwrap().as_deref(), Some(life::FIRST));
        assert_eq!(forges.key_server("BB").unwrap(), None);
        assert_eq!(forges.keys(&repo, &account).unwrap(), MAKERS_KEY);
        assert_eq!(forges.keys(&repo, "group").unwrap(), "");
    }
    assert_eq!(server.heard().len(), 4, "each is asked once");
    assert!(why(forges.keys(&repo, "busy")).contains("answered 503"), "that doesn't mean that the key is gone");
    let nobody = crate::forges::Forges::at(internet(None).1, "http", "127.0.0.1:1");
    let fresh = with(&nobody, &Arch::default(), |d| d.fresh(&repo, &account, life::ID.trim(), life::FIRST)).unwrap();
    assert_eq!((fresh.in_account, fresh.armored), (Some(false), renewed(life::FIRST, life::ID.trim(), &[]).unwrap()));
}

#[test]
fn thousands_of_the_same_kind_dont_hide_the_rest() {
    let mut c = holding(&[("etc/sudoers.d/x", "")]);
    c.files.extend((0..3000).map(|n| (format!("usr/lib/modules/7/{n}.ko.zst"), 0o644)));
    let lines = crate::commands::lines(&Brings::of(&c).findings);
    assert_eq!(lines.len(), 22);
    assert!(lines.iter().any(|(root, words)| *root && words.contains("sudo")));
    assert_eq!(lines[21], (true, "and 2980 more like that (module); tagalong look --json has all of them".into()));
}

#[test]
fn the_guide_has_the_words_that_are_said() {
    let source = [
        include_str!("follow.rs"),
        include_str!("keys.rs"),
        include_str!("proof.rs"),
        include_str!("sign.rs"),
        include_str!("package.rs"),
        include_str!("trial.rs"),
        include_str!("commands.rs"),
        include_str!("github.rs"),
    ]
    .concat();
    // as they are in the program: over several lines, and with something in the gaps
    let flat = source.replace("\\\n", "").split_whitespace().collect::<Vec<_>>().join(" ");
    let guide = include_str!("../docs/your-repository.md");
    let table = guide.split_once("| It says |").unwrap().1;
    let rows: Vec<&str> = table.lines().skip(2).filter_map(|l| l.split('|').nth(1)).collect();
    assert!(rows.len() > 10);
    for row in rows {
        for words in row.split('…').map(|w| w.trim_matches([' ', ',', '.', ':'])).filter(|w| w.len() > 3) {
            assert!(flat.contains(words), "{words:?} isn't said any more");
        }
    }
}

#[test]
fn the_newest_version_and_not_the_last_release() {
    let chosen = |latest: &str, recent: &[&str], have: &'static str, series: Option<&str>| {
        let mut forge = fake(CHIMP);
        forge.release.tag_name = latest.into();
        forge.recent = recent.iter().map(|t| t.to_string()).collect();
        let f = Followed { series: series.map(str::to_string), ..followed(&forge, Level::Release) };
        let newer = with(&forge, &arch([("chimp", have)]), |d| d.newer(&f)).unwrap().map(|(new, _)| new);
        (newer, forge.asked.borrow().iter().filter(|a| **a == "release").count())
    };
    let some = |v: &str| Some(v.to_string());
    let two = ["v1.9.5", "v2.1.0", "v2.0.0", "v1.9.4"];
    assert_eq!(chosen("v1.9.5", &two, "2.0.0-1", None), (some("2.1.0"), 1));
    assert_eq!(chosen("v1.9.5", &two, "1.9.4-1", None), (some("2.1.0"), 1));
    assert_eq!(chosen("v1.9.5", &two, "2.1.0-1", None), (None, 0), "nothing is asked if you have it");
    assert_eq!(chosen("v2.1.0", &two, "2.0.0-1", None), (some("2.1.0"), 0), "nor if the server is right");

    // who stays with a series
    assert_eq!(chosen("v2.1.0", &two, "1.9.4-1", Some("1.9")).0, some("1.9.5"));
    assert_eq!(chosen("v1.9.5", &two, "1.9.4-1", Some("1.9")), (some("1.9.5"), 0));
    assert_eq!(chosen("v2.1.0", &two, "1.9.5-1", Some("1.9")).0, None);
    assert_eq!(chosen("v2.1.0", &two, "1.9.5-1", Some("1")).0, None);
    let far =
        ["v2.1.0", "v2.0.9", "v2.0.8", "v2.0.7", "v2.0.6", "v2.0.5", "v2.0.4", "v2.0.3", "v2.0.2", "v2.0.1", "v1.9.6"];
    assert_eq!(chosen("v2.1.0", &far, "1.9.5-1", Some("1.9")).0, some("1.9.6"), "a longer list is asked for");

    // what isn't finished, or has no release, or is something else
    assert_eq!(
        chosen("v1.0", &["v2.0-rc.1", "v3.0(early)", "v4.0(none)", "v1.0", "v1.1"], "0.9-1", None),
        (some("1.1"), 3)
    );
    assert_eq!(chosen("v27.0-alpha.1", &["v27.0-alpha.1", "v24.3", "v26.2"], "26.1-1", None).0, some("26.2"));
    assert_eq!(chosen("v27.0-alpha.1", &["v27.0-alpha.1", "v26.2"], "27.0-alpha.0-1", None).0, some("27.0-alpha.1"));
    assert_eq!(
        chosen("v0.3-beta", &["v0.3-beta", "v0.2-beta"], "0.2-1", None).0,
        some("0.3-beta"),
        "there is nothing else"
    );
    let early = ["v2.0-rc.1", "v1.1", "v1.0"]; // which the maintainer called the latest
    assert_eq!(chosen("v2.0-rc.1", &early, "1.0-1", None).0, some("1.1"));
    assert_eq!(chosen("v2.0-rc.1", &early, "1.1-1", None).0, None);
    assert_eq!(chosen("v2.0-rc.1", &early, "2.0-rc.0-1", None).0, some("2.0-rc.1"));
    assert_eq!(chosen("app-v1.1", &["lib-v5.0", "app-v1.1", "2024.1", "nightly"], "1.0-1", None), (some("1.1"), 0));
    assert_eq!(chosen("v1.1", &["2019.4", "v1.1"], "1.0-1", None), (some("1.1"), 0), "versions were dates before");
}

#[test]
fn what_a_new_repository_is_offered() {
    let mut forge = fake(CHIMP);
    forge.recent = vec!["v0.10.2".into(), "v0.9.9".into()];
    let latest = |forge: &mut Fake, tag: &str| forge.release.tag_name = tag.into();
    let asked = |forge: &Fake, series: Option<&str>| {
        let ask = Ask { series, ..Ask::default() };
        with(forge, &Arch::default(), |d| d.offer("a/b", &ask)).map(|o| (o.tag, o.passed_over))
    };
    assert_eq!(asked(&forge, None).unwrap(), ("v0.10.2".into(), None));
    assert!(why(asked(&forge, Some("0.8"))).contains("has no release 0.8 among the last ones"));
    latest(&mut forge, "v0.9.9");
    assert_eq!(asked(&forge, None).unwrap(), ("v0.10.2".into(), Some("v0.9.9".into())));
}

#[test]
fn versions_in_words() {
    use crate::package::{is_in_series, is_unfinished, series, tag_prefix};
    for v in ["2.0-rc.1", "1.2rc1", "3.0b2", "3.0a1", "1.0.0-Beta", "27.0.0-alpha.0.5.0", "2.0~pre3", "0.1-dev"] {
        assert!(is_unfinished(v), "{v}");
    }
    for v in ["2.0", "1.1.1b", "1.2-b1234", "1.0-1", "26.4.18-redhat2", "1.0.post1", "2.0-p1", "1.0-debian"] {
        assert!(!is_unfinished(v), "{v}");
    }
    assert_eq!(["v1.2", "1.2", "app-v1.2", "x/V2"].map(tag_prefix), ["", "", "app-", "x/"]);
    assert!(is_in_series("1.9.5", "1.9") && is_in_series("1.9", "1.9") && !is_in_series("1.91", "1.9"));
    assert_eq!(["19.5.6", "2", "1.9-rc1", "3.4.5.6"].map(series), ["19.5", "2", "1.9", "3.4"]);
}

#[test]
fn the_feed_of_releases() {
    let feed = r#"<feed><link type="text/html" rel="alternate" href="https://github.com/a/b/releases"/>
    <entry>
    <link rel="alternate" type="text/html" href="https://github.com/a/b/releases/tag/v2.1"/>
    <content type="html">&lt;a href=&quot;https://github.com/a/b/releases/tag/v9&quot;&gt;
    <link rel="alternate" type="text/html" href="https://github.com/a/b/releases/tag/%40a%2Fui%401.0"/>"#;
    assert_eq!(crate::github::tags_in(feed), ["v2.1", "@a/ui@1.0"]);
    assert_eq!(crate::github::encoded("@a/ui#1 %"), "@a/ui%231%20%25");
}
