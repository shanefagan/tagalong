//! Projects and series that get no updates any more.

use super::*;
use crate::over::Over;

/// chimp 0.10.2 of 0.10, which came out long ago, and 2.4.0.
fn old_series() -> (Fake, Followed) {
    let mut forge = fake(CHIMP);
    forge.release.published_at = Some("2026-01-03T10:00:00Z".into());
    forge.recent = vec!["v2.4.0".into(), "v0.10.2".into()];
    let f = Followed { series: Some("0.10".into()), ..followed(&forge, Level::Release) };
    (forge, f)
}

fn over(forge: &Fake, f: &Followed) -> Option<Over> {
    with(forge, &arch([("chimp", "0.10.2-1")]), |d| d.over(f)).unwrap()
}

#[test]
fn a_series_that_the_project_left_behind() {
    let (mut forge, f) = old_series();
    let words = over(&forge, &f).unwrap().words(&f);
    assert_eq!(
        words,
        "the last release of 0.10 is 0.10.2, from 2026-01-03, and the newest version is 2.4.0. If you are done with \
         0.10: tagalong unpin chimp"
    );
    // A project that rests as a whole hasn't left anything behind
    forge.recent = vec!["v0.10.2".into()];
    assert_eq!(over(&forge, &f), None);
    // and a series with something new goes on
    let (mut forge, f) = old_series();
    forge.release.published_at = Some(crate::words::day(crate::github::seconds() - 100 * 86400));
    assert_eq!(over(&forge, &f), None);
    forge.release.published_at = Some("some time".into());
    assert_eq!(over(&forge, &f), None);
    // Nothing among the last releases
    let (forge, f) = old_series();
    let f = Followed { series: Some("0.9".into()), ..f };
    assert!(over(&forge, &f).unwrap().words(&f).starts_with("0.9 had no release for a long time, and"));
}

#[test]
fn an_archived_project() {
    let mut forge = fake(CHIMP);
    let f = followed(&forge, Level::Release);
    assert_eq!(over(&forge, &f), None);
    forge.repo.archived = true;
    assert_eq!(over(&forge, &f), Some(Over::Archived));
    forge.repo.id += 1; // somebody else's
    assert_eq!(over(&forge, &f), None);
}

#[test]
fn you_are_told_once_and_it_is_asked_once_a_week() {
    let dir = tempfile::tempdir().unwrap();
    let (forge, f) = old_series();
    let config = dir.path().join("config");
    Store::at(config.clone()).unwrap().put(f.clone(), Some(KEYS)).unwrap();
    let system = arch([("chimp", "0.10.2-1")]);
    let check = |forge: &Fake| {
        let (store, notes) = (Store::at(config.clone()).unwrap(), Notes::at(dir.path().join("over.json")));
        let mut s = Session { desk: desk(forge, &system, dir.path()), store, notes };
        let found = s.look_around().unwrap();
        let news = found.over.iter().filter(|(f, _)| s.notes.is_news(f)).count();
        s.notes.save(&s.store.repos);
        (found.status(), found.json()["over"].clone(), news)
    };
    let (status, json, news) = check(&forge);
    assert_eq!((status, news), (0, 1));
    assert_eq!(
        json,
        serde_json::json!([{"repo": f.repo, "what": "series", "series": "0.10", "last": "0.10.2",
            "since": "2026-01-03", "newest": "2.4.0"}])
    );
    let asked = |forge: &Fake| forge.asked.borrow().iter().filter(|a| **a == "repo").count();
    let before = asked(&forge);
    assert_eq!(check(&forge), (0, json, 0));
    assert_eq!(asked(&forge), before);

    // You went on with the newest one, so there is nothing to say
    let mut store = Store::at(config.clone()).unwrap();
    store.put(Followed { series: None, ..f.clone() }, None).unwrap();
    let mut settled = fake(CHIMP);
    assert_eq!(check(&settled), (0, serde_json::json!([]), 0));
    // until the project ends, which is seen a week later
    settled.repo.archived = true;
    assert_eq!(check(&settled).2, 0);
    let path = dir.path().join("over.json");
    let mut notes: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    notes[&f.repo]["asked"] = 0.into();
    std::fs::write(&path, notes.to_string()).unwrap();
    let (status, json, news) = check(&settled);
    assert_eq!((status, &json[0]["what"], news), (0, &"archived".into(), 1));
    // What isn't followed any more is forgotten
    store.remove(&f.repo).unwrap();
    check(&settled);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
}

#[test]
fn a_package_that_you_removed() {
    let forge = fake(CHIMP);
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().join("config")).unwrap();
    store.put(followed(&forge, Level::Release), Some(KEYS)).unwrap();
    let gone = |system: Arch| {
        let store = Store::at(dir.path().join("config")).unwrap();
        let session =
            Session { desk: desk(&forge, &system, dir.path()), store, notes: Notes::at(dir.path().join("o")) };
        session.gone(&session.store.repos).unwrap()
    };
    assert!(gone(arch([("chimp", "0.10.2-1")])).is_empty());
    assert_eq!(
        gone(arch([])),
        ["github.com/shanefagan/chimp: nothing of it is installed. If you are done with it: tagalong remove chimp"]
    );
}
