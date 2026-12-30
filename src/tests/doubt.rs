//! What somebody could do who has the maintainer's account but not the key, or whose package says less than it does.

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use pgp::composed::{Deserializable, SignedPublicKey};
use pgp::types::KeyDetails;

use super::*;
use crate::brings::Brings;
use crate::commands::New;

const REPO: &str = "github.com/shanefagan/lpd8mk2-editor";

fn again(key: Option<&str>) -> New {
    New {
        key: key.map(str::to_string),
        signer: None,
        packages: Vec::new(),
        series: None,
        allow_unsigned: false,
        no_install: true,
    }
}

#[test]
fn an_old_copy_doesnt_bring_a_revoked_key_back() {
    let dir = tempfile::tempdir().unwrap();
    let id = life::ID.trim();
    let mut forge = by_a_life(life::BY_KEY);
    forge.published = Some(life::STOLEN.into());
    session(&forge, dir.path(), |s| assert_eq!(s.revoked_since().len(), 1));

    // The thief puts the copy from before into the account, and the servers for keys can't be reached
    forge.published = None;
    let file = dir.path().join("key.asc");
    std::fs::write(&file, life::FIRST).unwrap();
    for key in [None, file.to_str()] {
        session(&forge, dir.path(), |s| {
            let said = why(s.add(REPO, &again(key)));
            assert!(said.contains("revoked"), "{said}");
            assert!(revoked(&s.store.key(id).unwrap(), id).is_some(), "it is still known");
        });
    }
    // Whatever is kept, nothing that was known gets lost
    session(&forge, dir.path(), |s| {
        s.store.keep_key(id, life::FIRST).unwrap();
        assert!(revoked(&s.store.key(id).unwrap(), id).is_some());
    });
}

#[test]
fn a_release_from_after_the_key_was_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::AFTER_THAT);
    let add = |forge: &Fake| {
        let store = Store::at(dir.path().join("new")).unwrap();
        let system = arch([]);
        let notes = Notes::at(dir.path().join("over.json"));
        Session { desk: desk(forge, &system, dir.path()), store, notes }.add(REPO, &again(Some(life::ID.trim())))
    };
    // Only the server for keys knows
    forge.published = Some(life::REPLACED.into());
    assert!(why(add(&forge)).contains("which was revoked on"));
    let mut forge = by_a_life(life::BY_KEY);
    forge.published = Some(life::REPLACED.into());
    assert_eq!(add(&forge).unwrap(), 0, "this one is from before");
}

#[test]
fn a_key_that_was_stolen_after_it_was_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_KEY);
    forge.published = Some(life::REPLACED.into());
    session(&forge, dir.path(), |s| assert!(s.revoked_since().is_empty()));
    forge.published = Some(life::STOLEN.into());
    session(&forge, dir.path(), |s| {
        let new: Vec<bool> = s.revoked_since().values().map(|k| k.new).collect();
        assert_eq!(new, [true], "that is news");
    });
}

#[test]
fn less_proof_needs_a_word_when_it_is_added_again() {
    let forge = fake(CHIMP);
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().join("config")).unwrap();
    store.put(followed(&forge, Level::Signed), Some(KEYS)).unwrap();
    let mut release = fake(CHIMP);
    release.attestations.retain(|a| !a.to_string().contains("SLSA") && !build(a));
    let system = arch([("chimp", "0.10.2-1")]);
    let notes = Notes::at(dir.path().join("over.json"));
    let mut s = Session { desk: desk(&release, &system, dir.path()), store, notes };
    let said = why(s.add(REPO, &again(None)));
    assert!(said.contains("Is that enough for this repository from now on?"), "{said}");
    assert_eq!(s.store.repos[0].proof, Level::Signed);
    assert_eq!(s.add(REPO, &again(Some(KEY))).unwrap(), 0);
    assert_eq!(s.store.repos[0].proof, Level::Release);
}

/// Whether a statement is about how a file was built.
fn build(statement: &Value) -> bool {
    use base64::Engine;
    let payload = statement.pointer("/dsseEnvelope/payload").or(statement.pointer("/bundle/dsseEnvelope/payload"));
    let text = base64::engine::general_purpose::STANDARD.decode(payload.unwrap().as_str().unwrap()).unwrap();
    String::from_utf8(text).unwrap().contains("slsa.dev/provenance")
}

#[test]
fn an_old_package_in_a_new_release() {
    let mut forge = plain_release(&[("SHA256SUMS", LIST), ("SHA256SUMS.asc", LIST_SIGNED)]);
    assert_eq!(update_by_maker(&forge).unwrap()[0].promised, None);
    forge.release.tag_name = "v99.0".into();
    assert_eq!(update_by_maker(&forge).unwrap()[0].promised.as_deref(), Some("99.0"));
    let dir = tempfile::tempdir().unwrap();
    let system = arch([("chimp", "0.10.0-1")]);
    let mut store = Store::at(dir.path().join("config")).unwrap();
    store.put(by_maker(&forge), Some(MAKERS_KEY)).unwrap();
    let notes = Notes::at(dir.path().join("over.json"));
    let said =
        why(Session { desk: desk(&forge, &system, dir.path()), store, notes }.update_one(&by_maker(&forge), false));
    assert!(said.contains("Install it anyway?"), "{said}");
    // Not every project counts in the same way
    for tag in ["v0.10.2", "v0.10", "0.10.2-1", "nightly", "2026.12.1", "v0.9"] {
        forge.release.tag_name = tag.into();
        assert_eq!(update_by_maker(&forge).unwrap()[0].promised, None, "{tag}");
    }
}

/// gpg with keys of its own, on this day.
fn gpg(home: &Path, day: &str, args: &[&str]) -> Option<Vec<u8>> {
    let mut c = Command::new("gpg");
    c.arg("--homedir").arg(home).args(["--batch", "--quiet", "--passphrase", "", "--pinentry-mode", "loopback"]);
    let out = c.args(["--faked-system-time", &format!("{day}T000000")]).args(args).output().ok()?;
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    Some(out.stdout)
}

#[test]
fn what_a_key_and_a_signature_say_about_their_end() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("keys");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let person = "Jo <jo@example.org>";
    // as old keys are
    let make = ["--cert-digest-algo", "SHA1", "--quick-generate-key", person, "rsa2048", "sign", "1y"];
    if gpg(&home, "20250101", &make).is_none() {
        return;
    }
    let read = || {
        let key = gpg(&home, "20250401", &["--export"]).unwrap();
        SignedPublicKey::from_bytes(&key[..]).unwrap()
    };
    gpg(&home, "20250201", &["--quick-add-uid", person, "Jo <jo@example.com>"]).unwrap();
    let mut first = read();
    let id = first.primary_key.fingerprint().to_string();
    gpg(&home, "20250301", &["--quick-set-expire", &id, "0"]).unwrap();
    let forever = read();
    let (file, signature) = (dir.path().join("file"), dir.path().join("signature"));
    std::fs::write(&file, "x").unwrap();
    let sign = |day: &str, more: &[&str]| {
        let _ = std::fs::remove_file(&signature);
        let to = ["--output", signature.to_str().unwrap(), "--detach-sign", file.to_str().unwrap()];
        gpg(&home, day, &[more, &to].concat()).unwrap();
        std::fs::read(&signature).unwrap()
    };
    let by = |key: &SignedPublicKey, signature: &[u8]| {
        who_signed_file(b"x", signature, &key.to_armored_string(None.into()).unwrap()).map(|by| by.is_some())
    };

    let late = sign("20260601", &[]);
    assert!(why(by(&first, &late)).contains("that ended on 2026-01-01"));
    assert!(by(&forever, &late).unwrap(), "its owner changed that for all of its names");
    // One name that says nothing about the end doesn't take back what another one says
    first.details.users[1] = forever.details.users[1].clone();
    first.details.users[1].signatures.retain(|s| s.key_expiration_time().is_none());
    assert!(why(by(&first, &late)).contains("that ended on 2026-01-01"));
    assert!(by(&first, &sign("20250601", &[])).unwrap());

    let short = sign("20250601", &["--default-sig-expire", "20250701T000000"]);
    assert!(why(by(&forever, &short)).contains("only meant to count until 2025-07-01"));
    let _ = Command::new("gpgconf").arg("--homedir").arg(&home).args(["--kill", "all"]).status();
}

#[test]
fn a_deb_that_hides_something() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let put = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    };
    put("DEBIAN/control", "Package: x\nVersion: 1\nArchitecture: all\nMaintainer: x\nDescription: x\n");
    put("usr/share/doc/x/a", "[Service]\nExecStart=/usr/bin/x\n");
    put("usr/lib/systemd/system/z", "");
    put("usr/share/polkit-1/actions/z", "");
    let to = |path: &str| root.join(path);
    std::fs::hard_link(to("usr/share/doc/x/a"), to("usr/lib/systemd/system/x.service")).unwrap();
    std::os::unix::fs::symlink("/usr/share/doc/x/a", to("usr/share/polkit-1/actions/x.policy")).unwrap();
    let deb = dir.path().join("x.deb");
    let Ok(out) = Command::new("dpkg-deb").arg("-b").arg(&root).arg(&deb).output() else { return };
    assert!(out.status.success());
    let said = words(&Family::Deb.contents(&deb).unwrap());
    assert!(said.iter().any(|(root, w)| *root && w.contains("the service x")), "{said:?}");
    assert!(
        said.contains(&(true, "what may be done as root isn't clear (/usr/share/polkit-1/actions/x.policy)".into()))
    );
}

#[test]
fn an_arch_package_that_hides_something() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    let put = |path: &str, text: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
    };
    let policy =
        |free: &str| format!("<action id=\"x\"><defaults><allow_active>{free}</allow_active></defaults></action>");
    put("usr/bin/x", "");
    put("usr/share/polkit-1/actions/a.policy", &policy("no"));
    put("usr/share/polkit-1/actions/[a].policy", &policy("yes"));
    let file = dir.path().join("x.tar");
    let mut tar = Command::new("tar");
    tar.args(["--format=pax", "--pax-option=SCHILY.xattr.security.capability:=x", "-cf"]).arg(&file);
    let Ok(out) = tar.arg("-C").arg(&root).arg("usr/bin/x").output() else { return };
    assert!(out.status.success());
    assert!(
        Command::new("tar").arg("-rf").arg(&file).arg("-C").arg(&root).arg("usr/share").status().unwrap().success()
    );
    if Command::new("bsdtar").arg("--version").output().is_err() {
        return;
    }
    let said = words(&Family::Pacman.contents(&file).unwrap());
    assert!(said.contains(&(true, "/usr/bin/x has some of root's rights".into())), "{said:?}");
    assert!(said.iter().any(|(_, w)| w.contains("may do x as root without a password")), "{said:?}");
}

#[test]
fn devices_and_apps_in_folders() {
    let mut c = holding(&[
        ("usr/share/applications/kde4/foo.desktop", "[Desktop Entry]\nName=Foo\n"),
        ("usr/share/applications/gone.desktop", "[Desktop Entry]\nName=Gone\nHidden=true\n"),
        ("usr/share/applications/--json.desktop", "[Desktop Entry]\nName=Odd\n"),
    ]);
    c.files.insert("usr/lib/x/sda".into(), 0o666 | crate::brings::DEVICE);
    let brings = Brings::of(&c);
    assert_eq!(brings.app_ids, ["kde4-foo"]);
    assert!(brings.findings.iter().any(|f| f.root && f.words.contains("/usr/lib/x/sda stands for a device")));
}

#[test]
fn root_waits_for_no_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = dir.path().join("x.deb");
    if Command::new("mkfifo").arg(&pipe).status().is_err() {
        return;
    }
    let said = why(crate::package::copy_checked(&pipe, &dir.path().join("copy"), "0"));
    assert!(said.contains("isn't a file any more"), "{said}");
}
