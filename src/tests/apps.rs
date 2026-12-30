//! Apps from a website of their maker's, and the signature inside an RPM.

use serde_json::json;

use super::*;
use crate::apps::{App, PROTON_MAIL, find, read};
use crate::rpm::{as_arch_package, signed};

const ED25519: &str = include_str!("../../tests/data/rpm/ed25519.asc");
const RSA: &str = include_str!("../../tests/data/rpm/rsa2048.asc");

fn rpm(name: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rpm").join(name)).unwrap()
}

/// Reads packages as Arch does, and knows what is installed from a list.
struct Real(Arch);

impl System for Real {
    fn read(&self, file: &Path) -> Result<Meta> {
        Family::Pacman.read(file)
    }
    fn installed(&self, name: &str) -> Result<Option<String>> {
        self.0.installed(name)
    }
    fn newer(&self, a: &str, b: &str) -> Result<bool> {
        self.0.newer(a, b)
    }
    fn contents(&self, file: &Path) -> Result<Contents> {
        Family::Pacman.contents(file)
    }
    fn installed_contents(&self, _: &str, _: &str) -> Result<Contents> {
        Ok(Contents::default())
    }
}

/// The app that `tests/data/rpm` has packages of, on this website.
fn labapp(website: &str) -> App {
    let text = PROTON_MAIL.replace("https://proton.me/mail", "https://lab.example.org/app");
    let mut app = read(&text.replace("proton-mail\"", "labapp\"")).unwrap();
    app.key = key_in(ED25519).unwrap().fingerprint;
    app.key_file = format!("{website}/key");
    app.versions.address = format!("{website}/version.json");
    app.arch.depends = vec!["glibc".into()];
    app
}

/// A website that has this RPM as version 1.1.
fn website(file: &'static str) -> (Net, crate::forges::Forges) {
    let heard = Arc::default();
    let net = serve("site", &heard, move |path, _| {
        let at = "https://127.0.0.1:1";
        let one = |version: &str, kind: &str, rollout: f64| {
            let files = json!([{"Identifier": ".deb", "Url": format!("{at}/{version}/Lab.deb")},
                {"Identifier": ".rpm", "Url": format!("{at}/{version}/Lab.rpm")}]);
            json!({"CategoryName": kind, "Version": version, "ReleaseDate": "2026-12-14", "RolloutProportion": rollout,
                "File": files})
        };
        let list = [one("1.3", "Stable", 0.5), one("1.2", "Alpha", 1.0), one("1.1", "Stable", 1.0)];
        match path {
            "/version.json" => (200, String::new(), json!({"Releases": list}).to_string()),
            "/key" => (200, String::new(), [ED25519, RSA].concat()),
            _ => (404, String::new(), file.into()),
        }
    });
    let mut forges = crate::forges::Forges::at(internet(None).1, "http", "127.0.0.1:1");
    forges.apps.push(labapp(&net.address));
    (net, forges)
}

/// The same, with the file downloaded already: the tests' servers only send text.
fn bench(file: &'static str, installed: Option<&'static str>, dir: &Path) -> Result<crate::follow::Offer> {
    let (_net, forges) = website(file);
    let system =
        Real(Arch(installed.map(|v| ("labapp", v)).into_iter().collect(), Contents::default(), Contents::default()));
    let there = Has { forges, file: rpm(file) };
    let desk = Desk {
        forge: &there,
        family: Family::Pacman,
        system: &system,
        machine: "x86_64",
        downloads: dir.into(),
        fetch_trust: Box::new(trust),
        trust: OnceCell::new(),
    };
    desk.offer("lab.example.org/app", &Ask::default())
}

struct Has {
    forges: crate::forges::Forges,
    file: Vec<u8>,
}

impl Forge for Has {
    fn app(&self, repo: &str) -> Option<&App> {
        self.forges.app(repo)
    }
    fn repo(&self, repo: &str) -> Result<Repo> {
        self.forges.repo(repo)
    }
    fn latest_tag(&self, repo: &str) -> Result<Option<String>> {
        self.forges.latest_tag(repo)
    }
    fn recent(&self, repo: &str, many: bool) -> Result<Vec<String>> {
        self.forges.recent(repo, many)
    }
    fn history(&self, repo: &str) -> Result<Vec<Release>> {
        self.forges.history(repo)
    }
    fn release(&self, repo: &str, tag: &str) -> Result<Option<Release>> {
        self.forges.release(repo, tag)
    }
    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        self.forges.tag(repo, name)
    }
    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>> {
        self.forges.attestations(repo, sha256)
    }
    fn keys(&self, repo: &str, login: &str) -> Result<String> {
        self.forges.keys(repo, login)
    }
    fn download(&self, _: &str, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        assert_eq!(asset.browser_download_url, "https://127.0.0.1:1/1.1/Lab.rpm");
        to.write_all(&self.file)?;
        Ok(hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&self.file)))
    }
}

#[test]
fn an_app_and_its_address() {
    for text in ["https://proton.me/mail", "proton.me/mail/", "https://www.proton.me/mail/download?x", "Proton.me/Mail"]
    {
        assert_eq!(repo_name(text).unwrap(), "proton.me/mail");
    }
    assert!(find("https://proton.me/mailing").is_none() && find("https://proton.me").is_none());
    assert_eq!(crate::forges::owner("proton.me/mail"), "proton.me/mail");
    let with = |from: &str, to: &str| why(read(&PROTON_MAIL.replace(from, to)));
    assert!(with("website = \"https", "website = \"http").contains("has to begin with https://"));
    assert!(with("1C27DF7A717BCBCAC760A84C0DB4B0701E5FB04A", "0DB4B0701E5FB04A").contains("40 digits"));
    assert!(with("machine =", "run = \"rm\"\nmachine =").contains("unknown field"));
}

#[test]
fn a_package_from_a_website() {
    let dir = tempfile::tempdir().unwrap();
    let offer = bench("ed25519.rpm", None, dir.path()).unwrap();
    assert_eq!((offer.tag.as_str(), offer.level()), ("1.1", Level::Signed), "1.3 isn't for everybody yet");
    assert_eq!(offer.signer.unwrap().name, "ed25519 <ed25519@example.org>");
    let meta = &offer.packages[0].meta;
    assert_eq!((meta.name.as_str(), meta.version.as_str(), meta.arch.as_str()), ("labapp", "1.1-1", "x86_64"));
    assert_eq!(meta.needs, ["glibc"]);
    let has = Family::Pacman.contents(&offer.packages[0].path).unwrap();
    let files: Vec<_> = has.files.iter().map(|(path, mode)| (path.as_str(), *mode)).collect();
    let [program, entry, rest] = ["usr/bin/labapp", "usr/share/applications/labapp.desktop", "usr/share/labapp/x"];
    assert_eq!(files, [(program, 0o755), (entry, 0o644), (rest, 0o644)]);
    assert!(has.script.is_empty());
}

#[test]
fn a_package_from_a_website_that_isnt_right() {
    let dir = tempfile::tempdir().unwrap();
    let says = |file| why(bench(file, None, &dir.path().join(file)));
    let said = says("rsa2048.rpm");
    let other = key_in(RSA).unwrap().fingerprint;
    assert!(said.contains(&format!("the signature in Lab.rpm is signed with another key, {other}")), "{said}");
    assert!(says("unsigned.rpm").contains("there is no checksum for Lab.rpm"));
    assert!(says("rsa2048.rpm").contains("than the one you trust") && !says("rsa2048.rpm").contains("nobody signed"));
    assert!(says("script.rpm").contains("it has a script for the maker's own distribution"));
    assert!(says("lib64.rpm").contains("usr/lib64/, which is in a folder that Arch doesn't have"));
}

#[test]
fn the_signature_inside_an_rpm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.rpm");
    let look = |data: &[u8]| {
        std::fs::write(&path, data).unwrap();
        signed(&path)
    };
    let by = |data: &[u8], keys: &str| -> Result<Option<String>> {
        let Some(signed) = look(data)? else { return Ok(None) };
        Ok(who_signed_file(&signed.header, &signed.signatures[0], keys)?.map(|by| by.name))
    };
    assert_eq!(by(&rpm("ed25519.rpm"), ED25519).unwrap().unwrap(), "ed25519 <ed25519@example.org>");
    assert_eq!(by(&rpm("rsa2048.rpm"), RSA).unwrap().unwrap(), "rsa2048 <rsa2048@example.org>");
    assert_eq!(by(&rpm("rsa2048.rpm"), ED25519).unwrap(), None);
    assert!(look(&rpm("unsigned.rpm")).unwrap().is_none());

    // Any change from the header on is noticed. Before that are only the signatures, and room for more
    let good = rpm("ed25519.rpm");
    let ours = look(&good).unwrap().unwrap().header;
    let header = good.windows(ours.len()).position(|part| part == ours).unwrap();
    for at in (header..good.len()).step_by(29).chain([header, good.len() - 1]) {
        let mut data = good.clone();
        data[at] ^= 0x20;
        assert!(!by(&data, ED25519).is_ok_and(|by| by.is_some()), "{at}");
    }
    for at in (0..header).step_by(97) {
        let mut data = good.clone();
        data[at] ^= 0x20;
        if by(&data, ED25519).is_ok_and(|by| by.is_some()) {
            assert_eq!(look(&data).unwrap().unwrap().header, ours);
        }
    }
    for end in [0, 50, 100, 500, 2000, good.len() - 1] {
        assert!(look(&good[..end]).is_err());
    }
    let more = [&good[..], b"x"].concat();
    assert!(why(look(&more)).contains("what is in it isn't what its header says"));
    // A header that says it is huge
    let mut data = good.clone();
    data[96 + 8..96 + 16].copy_from_slice(&[0xff; 8]);
    assert!(why(look(&data)).contains("its header is too large"));
}

#[test]
fn an_rpm_of_another_app() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("x.rpm");
    std::fs::write(&path, rpm("ed25519.rpm")).unwrap();
    assert!(
        why(as_arch_package(&path, &read(PROTON_MAIL).unwrap()))
            .contains("it is the package labapp, and not proton-mail")
    );
}

#[test]
fn an_rpm_that_runs_something() {
    let dir = tempfile::tempdir().unwrap();
    let made = |name: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, rpm(name)).unwrap();
        (path.clone(), why(as_arch_package(&path, &labapp("https://lab.example.org"))))
    };
    assert!(made("hidden.rpm").1.contains("it has .INSTALL, which means something else in an Arch package"));
    let (path, said) = made("trigger.rpm");
    assert!(said.contains("it has a script for the maker's own distribution"), "{said}");
    if std::process::Command::new("rpm").arg("--version").output().is_ok() {
        assert!(Family::Rpm.contents(&path).unwrap().script.contains("echo whenever bash comes"));
    }
}
