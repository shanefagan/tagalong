//! Choosing a version, and staying with it.

use super::*;
use crate::over::Over;
use crate::package::is_same;
use crate::pin::Chosen;

/// Releases with these tags. What is asked about each is the same: chimp 0.10.2, signed.
fn releases(tags: &[&str]) -> Fake {
    let mut forge = fake(CHIMP);
    forge.recent = tags.iter().map(ToString::to_string).collect();
    forge.release.tag_name = tags[0].into();
    forge
}

fn pinned<T>(forge: &Fake, have: &'static str, then: impl FnOnce(&mut Session, Followed) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    let f = followed(forge, Level::Release);
    let mut store = Store::at(dir.path().join("config")).unwrap();
    store.put(f.clone(), Some(KEYS)).unwrap();
    let system = arch([("chimp", have)]);
    let notes = Notes::at(dir.path().join("over.json"));
    then(&mut Session { desk: desk(forge, &system, dir.path()), store, notes }, f)
}

fn choose(forge: &Fake, have: &'static str, version: Option<&str>, only: bool) -> Result<(String, String, bool)> {
    let Chosen { with, tag, packages } = pinned(forge, have, |s, f| s.choose(&f, version, only, true))?;
    Ok((with.series.unwrap(), tag, packages.is_some()))
}

#[test]
fn the_same_version_in_other_words() {
    for (a, b) in [("1.2-rc.1", "1.2~rc1"), ("1.2", "1.2"), ("1.2-b1234", "1.2_b1234"), ("1.0-rc1", "1.0_rc.1")] {
        assert!(is_same(a, b), "{a} {b}");
    }
    for (a, b) in [("1.2", "1.20"), ("1.2", "1.2.0"), ("1.2", "1.2-rc1"), ("12", "1.2"), ("1.2", "")] {
        assert!(!is_same(a, b), "{a} {b}");
    }
}

#[test]
fn a_version_that_you_chose() {
    let forge = releases(&["v0.11.0", "v0.10.2", "v0.10.1", "v0.10.1-rc1", "v0.9.4"]);
    let pick = |have, version, only| choose(&forge, have, version, only).unwrap();
    let is = |series: &str, tag: &str, install| (series.to_string(), tag.to_string(), install);
    // An older one than the one you have
    assert_eq!(pick("0.11.0-1", Some("0.10.2"), false), is("=0.10.2", "v0.10.2", true));
    assert_eq!(pick("0.11.0-1", Some("v0.10.2"), false), is("=0.10.2", "v0.10.2", true));
    // The newest of all that begin like that
    assert_eq!(pick("0.11.0-1", Some("0.10"), false), is("0.10", "v0.10.2", true));
    // What you have already isn't installed again
    assert_eq!(pick("0.10.2-1", Some("0.10.2"), false), is("=0.10.2", "v0.10.2", false));
    assert_eq!(pick("0.10.2-1", None, false), is("=0.10.2", "0.10.2", false));
    // One that isn't finished counts as well, if you say so; but it makes no series of 0.10.1
    assert_eq!(pick("0.10.1-1", Some("0.10.1"), false), is("=0.10.1", "v0.10.1", false));
    assert_eq!(pick("0.10.1_rc1-1", Some("0.10.1-rc1"), false), is("=0.10.1-rc1", "v0.10.1-rc1", false));
}

#[test]
fn what_is_no_version_or_isnt_there() {
    let forge = releases(&["v0.10.2", "v0.10.2.1", "v0.9.4"]);
    let no = |version| why(choose(&forge, "0.10.2-1", Some(version), false));
    assert!(no("newest").contains("is no version. One looks like 1.9.5"));
    assert!(no("0.9.4\u{1b}[2J").contains("is no version"));
    // Some of 0.10.2 came later, so it means these as well, unless you want only that one
    assert_eq!(choose(&forge, "0.10.2.1-1", Some("0.10.2"), false).unwrap().0, "0.10.2");
    assert_eq!(choose(&forge, "0.9.4-1", Some("0.10.2"), true).unwrap().1, "v0.10.2");
    // The tag that was signed is for one version only
    assert!(why(choose(&forge, "0.10.2-1", Some("0.9.4"), false)).contains("the signature is for another tag"));
    // and where the file is signed, it can't be put into another release
    let mut forge = by_a_life(life::BY_KEY);
    forge.recent = vec!["v0.9.4".into()];
    let dir = tempfile::tempdir().unwrap();
    let no = session(&forge, dir.path(), |s| why(s.choose(&s.store.repos[0], Some("0.9.4"), false, true)));
    assert_eq!(no, "chimp says it is version 0.10.2-1, and not 0.9.4");

    let forge = releases(&["v0.10.2"]);
    let gone = pinned(&forge, "0.10.2-1", |s, _| s.desk.exactly("a/b", "0.3(none)").unwrap());
    assert_eq!(gone, None);
    // older than all that are listed, but named like them
    let old = pinned(&forge, "0.10.2-1", |s, _| s.desk.exactly("a/b", "0.3").unwrap());
    assert_eq!(old.as_deref(), Some("v0.3"));
}

#[test]
fn a_chosen_version_needs_a_signature_too() {
    let tags = ["v0.11.0", "v0.10.2"];
    let choose = |forge: &Fake, proof| {
        pinned(forge, "0.11.0-1", |s, f| s.choose(&Followed { proof, ..f }, Some("0.10.2"), false, true))
            .map(|c| c.with)
    };
    // It proved less at that time than today. You are asked, and what you need for updates stays
    assert_eq!(choose(&releases(&tags), Level::Signed).unwrap().proof, Level::Signed);
    let mut unsigned = releases(&tags);
    unsigned.tag = TagRef::Light;
    assert!(why(choose(&unsigned, Level::Signed)).contains("nobody signed"));
    let mut other = releases(&tags);
    other.release.assets[0].digest = Some(format!("sha256:{}", "0".repeat(64)));
    assert!(choose(&other, Level::Signed).is_err());
}

#[test]
fn updates_pass_by_what_is_pinned() {
    let forge = releases(&["v0.11.0", "v0.10.2", "v0.10.1"]);
    pinned(&forge, "0.10.2-1", |s, f| {
        assert_eq!(s.desk.newer(&f).unwrap().unwrap().0, "0.11.0");
        s.pin("chimp", None, false, false).unwrap();
        let f = s.store.repos[0].clone();
        assert_eq!((f.series.as_deref(), f.only()), (Some("=0.10.2"), Some("0.10.2")));
        assert_eq!(s.desk.newer(&f).unwrap(), None);
        assert!(s.update_one(&f, false).unwrap().is_empty());
        // but you hear of what is there, once for each version
        let found = s.look_around().unwrap();
        assert_eq!((found.status(), found.over[0].1.clone()), (0, Over::Pinned { newest: "0.11.0".into() }));
        assert_eq!(
            found.over[0].1.words(&f),
            "you stay at 0.10.2, and there is 0.11.0. To go on: tagalong unpin chimp"
        );
        assert_eq!(found.json()["over"][0]["what"], "pinned");
        assert!(s.notes.is_news(&f) && !s.notes.is_news(&f));
        // What would end it by accident is refused
        assert!(why(s.try_out("chimp", None, None, true)).contains("tagalong unpin chimp"));
        s.unpin("chimp").unwrap();
        assert_eq!(s.store.repos[0].series, None);
        assert_eq!(s.desk.newer(&s.store.repos[0]).unwrap().unwrap().0, "0.11.0");
        assert_eq!(s.unpin("chimp").unwrap(), 0);
    });
}

#[test]
fn the_way_on_from_an_old_tagalong() {
    let forge = releases(&["v0.10.2"]);
    pinned(&forge, "0.10.2-1", |s, f| {
        assert_eq!(s.way_on(&f, "v0.8.0").unwrap(), "tagalong unpin chimp");
        let me = Followed { repo: "github.com/a/tagalong".into(), packages: vec!["tagalong".into()], ..f };
        assert!(s.way_on(&me, "v0.8.0").unwrap().starts_with("tagalong add https://github.com/a/tagalong ("));
        assert_eq!(s.way_on(&me, "v0.9.0").unwrap(), "tagalong unpin tagalong");
    });
}

#[test]
fn what_you_try_is_no_version_to_stay_with() {
    let forge = releases(&["v0.10.2"]);
    let trying = crate::store::Trying {
        commit: "abc".into(),
        branch: "main".into(),
        version: "0.10.2-1".into(),
        after: "0.10.2".into(),
    };
    pinned(&forge, "0.10.2-1", |s, f| {
        let f = Followed { trying: Some(trying), ..f };
        let no = why(s.choose(&f, None, false, true));
        assert_eq!(no, "what you have isn't a release. Say which one you want: tagalong pin chimp 0.10.2");
        // The release has the same version, and still isn't what you have
        assert!(s.choose(&f, Some("0.10.2"), false, true).unwrap().packages.is_some());
    });
}

#[test]
fn the_versions_there_are() {
    let forge =
        releases(&["v0.9.10", "v0.10.2", "v0.9.9", "v1.0-rc1", "v1.0(early)", "lib-v3.0", "v0.10.10", "v2024.1"]);
    let found = pinned(&forge, "0.10.2-1", |s, f| {
        s.store.put(Followed { series: Some("0.10".into()), ..f }, None).unwrap();
        s.versions_json("chimp").unwrap()
    });
    let versions = found["versions"].as_array().unwrap();
    let are = |key: &str| -> Vec<&str> {
        versions.iter().filter(|v| v[key] == true).map(|v| v["version"].as_str().unwrap()).collect()
    };
    let all: Vec<_> = versions.iter().map(|v| v["version"].as_str().unwrap()).collect();
    assert_eq!(all, ["1.0", "1.0-rc1", "0.10.10", "0.10.2", "0.9.10", "0.9.9"]);
    assert_eq!(are("installed"), ["0.10.2"]);
    assert_eq!(are("finished"), ["0.10.10", "0.10.2", "0.9.10", "0.9.9"]);
    assert_eq!((are("for_this_system").len(), found["series"].as_str()), (6, Some("0.10")));
}
