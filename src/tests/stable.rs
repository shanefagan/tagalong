//! What 1.x promises to keep (docs/stable.md). `tests/data/stable.json` records it, and `tests/data/old` has the files
//! that earlier versions wrote.

use std::collections::BTreeMap;

use clap::CommandFactory;
use serde_json::json;

use super::*;
use crate::commands::look_json;
use crate::over::Over;
use crate::store::Trying;

/// What there is in some JSON, by its place: `packages[].name` is a "string".
type Shape = BTreeMap<String, String>;

fn shape(value: &Value, at: &str, out: &mut Shape) {
    match value {
        Value::Object(all) => {
            for (key, value) in all {
                shape(value, &format!("{at}{}{key}", if at.is_empty() { "" } else { "." }), out);
            }
        }
        Value::Array(all) => all.iter().for_each(|value| shape(value, &format!("{at}[]"), out)),
        _ => {
            let kind = match value {
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Bool(_) => "bool",
                _ => "null",
            };
            let known = out.entry(at.to_string()).or_insert_with(|| kind.into());
            if known == "null" {
                *known = kind.into(); // it isn't always there
            }
        }
    }
}

fn shapes(values: &[Value]) -> Value {
    let mut out = Shape::new();
    values.iter().for_each(|v| shape(v, "", &mut out));
    json!(out)
}

fn commands() -> Value {
    let all = crate::Cli::command();
    let visible = all.get_subcommands().filter(|c| !c.is_hide_set());
    let options = |c: &clap::Command| {
        let mut all: Vec<String> = c
            .get_arguments()
            .filter(|a| a.get_long().is_none_or(|long| !["help", "version"].contains(&long)))
            .map(|a| match a.get_long() {
                Some(long) => format!("--{long}{}", if a.get_action().takes_values() { "=" } else { "" }),
                None => format!("<{}>", a.get_id().as_str().trim_end_matches('s')),
            })
            .collect();
        all.sort();
        all
    };
    visible.map(|c| (c.get_name().to_string(), json!(options(c)))).collect::<serde_json::Map<_, _>>().into()
}

fn look() -> Value {
    let signed = fake(BLOCKER);
    let mut unsigned = fake(CHIMP);
    unsigned.tag = TagRef::Light;
    let mut contents = holding(&[("usr/bin/x", ""), ("usr/share/applications/x.desktop", "[Desktop Entry]\nExec=x\n")]);
    contents.script = "true\n".into();
    let system = Arch(HashMap::new(), contents, Contents::default());
    let mut all: Vec<Value> = [&signed, &unsigned]
        .map(|forge| {
            with(forge, &system, |d| {
                let mut offer = d.offer("a/b", &Ask::default()).unwrap();
                offer.passed_over = Some("v0.1".into());
                look_json(&offer, d).unwrap()
            })
        })
        .into();
    // Each of these is a list of words
    for p in all.iter_mut().flat_map(|v| v["packages"].as_array_mut().unwrap()) {
        for key in ["as_root", "in_your_session", "apps", "commands"] {
            p[key].as_array_mut().unwrap().push("x".into());
        }
    }
    shapes(&all)
}

/// Everything that `check` and `list` can have to say, from three repositories.
fn check_and_list() -> [Value; 2] {
    let (mut checks, mut lists) = (Vec::new(), Vec::new());
    let mut see = |s: &mut Session| {
        checks.push(s.look_around().unwrap().json());
        lists.push(s.list_json().unwrap());
    };
    // Something newer than what was tried, and a key that was revoked
    let dir = tempfile::tempdir().unwrap();
    let mut forge = by_a_life(life::BY_KEY);
    forge.published = Some(life::STOLEN.into());
    session(&forge, dir.path(), |s| {
        let trying =
            Trying { commit: "abc".into(), branch: "main".into(), version: "0.10.0-1".into(), after: "0.9".into() };
        let f = Followed { series: Some("0.10".into()), signed_by: Some("Jo".into()), ..s.store.repos[0].clone() };
        s.store.put(Followed { trying: Some(trying), ..f }, None).unwrap();
        see(s);
    });
    // An old series
    let dir = tempfile::tempdir().unwrap();
    let mut forge = fake(CHIMP);
    forge.release.published_at = Some("2026-01-03T10:00:00Z".into());
    forge.recent = vec!["v2.4.0".into(), "v0.10.0".into()];
    session(&forge, dir.path(), |s| {
        let f = Followed { series: Some("0.10.0".into()), ..s.store.repos[0].clone() };
        s.store.put(f, None).unwrap();
        see(s);
    });
    // Nobody answers
    let dir = tempfile::tempdir().unwrap();
    let nobody = crate::forges::Forges::at(internet(None).1, "http", "127.0.0.1:1");
    session(&fake(CHIMP), dir.path(), |s| s.store.save().unwrap());
    let system = arch([("chimp", "0.10.0-1")]);
    let mut store = Store::at(dir.path().join("config")).unwrap();
    let f = store.repos[0].clone();
    store.remove(&f.repo).unwrap();
    store.put(Followed { repo: "127.0.0.1:1/a/b".into(), ..f }, None).unwrap();
    let notes = Notes::at(dir.path().join("over.json"));
    see(&mut Session { desk: desk(&nobody, &system, dir.path()), store, notes });
    [shapes(&checks), shapes(&lists)]
}

fn versions() -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut forge = fake(CHIMP);
    forge.release.published_at = Some("2026-01-03T10:00:00Z".into());
    session(&forge, dir.path(), |s| {
        s.pin("chimp", None, false, false).unwrap();
        shapes(&[s.versions_json("chimp").unwrap()])
    })
}

fn everything() -> Value {
    let [check, list] = check_and_list();
    let file: Value = toml::from_str(include_str!("../../tests/data/old/0.5.0/repos.toml")).unwrap();
    let statuses = json!({"done": 0, "failed": 1, "wrong use": 2, "updates": crate::UPDATES});
    let proofs = [Level::Checksum, Level::Release, Level::Build, Level::Signed].map(|l| json!(l));
    let newest = String::new;
    let over =
        [Over::Archived, Over::Series { last: None, since: None, newest: newest() }, Over::Pinned { newest: newest() }]
            .map(|o| json!(o)["what"].clone());
    json!({
        "commands": commands(), "exit statuses": statuses, "look --json": look(), "check --json": check,
        "list --json": list, "versions --json": versions(), "values of proof": proofs, "values of over[].what": over, "repos.toml": shapes(&[file]),
    })
}

#[test]
fn nothing_that_others_go_by_is_gone() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/stable.json");
    let now = everything();
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or_default();
    // An option, a field and so on in a line of its own
    let lines = |value: &Value| -> Vec<String> {
        let mut out = Vec::new();
        for (what, all) in value.as_object().into_iter().flatten() {
            match all {
                Value::Object(all) => out.extend(all.iter().flat_map(|(key, value)| match value {
                    Value::Array(all) => all.iter().map(|v| format!("{what}: {key} {v}")).collect(),
                    value => vec![format!("{what}: {key} {value}")],
                })),
                all => out.extend(all.as_array().into_iter().flatten().map(|v| format!("{what}: {v}"))),
            }
        }
        out
    };
    let (text, now, recorded) = (serde_json::to_string_pretty(&now).unwrap(), lines(&now), lines(&recorded));
    let gone: Vec<_> = recorded.iter().filter(|l| !now.contains(l)).collect();
    assert!(gone.is_empty(), "docs/stable.md promises that these stay as they are: {gone:#?}");
    if std::env::var_os("TAGALONG_RECORD").is_some() {
        return std::fs::write(path, text + "\n").unwrap();
    }
    let new: Vec<_> = now.iter().filter(|l| !recorded.contains(l)).collect();
    assert!(new.is_empty(), "these are new. If they shall stay, record them with `just record`: {new:#?}");
}

#[test]
fn files_from_earlier_versions() {
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/old");
    let mut versions: Vec<_> = std::fs::read_dir(old).unwrap().map(|d| d.unwrap()).collect();
    versions.sort_by_key(std::fs::DirEntry::file_name);
    assert!(versions.len() >= 5);
    for version in versions {
        let name = version.file_name().into_string().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::create_dir_all(config.join("keys")).unwrap();
        for file in ["repos.toml".to_string(), format!("keys/{KEY}.asc")] {
            std::fs::copy(version.path().join(&file), config.join(&file)).unwrap();
        }
        let store = Store::at(config.clone()).unwrap();
        let repos: Vec<_> = store.repos.iter().map(|f| f.repo.as_str()).collect();
        let github = ["github.com/shanefagan/blocker", "github.com/shanefagan/chimp", "github.com/someone/unsigned"];
        assert_eq!(repos[..3], github, "{name}");
        let [blocker, chimp, unsigned] = [0, 1, 2].map(|n| store.repos[n].clone());
        assert_eq!(blocker.packages, ["blocker", "blocker-core"]);
        assert_eq!((blocker.key.as_deref(), blocker.proof > Level::Release), (Some(KEY), true));
        assert_eq!((chimp.private, chimp.proof), (true, Level::Release));
        assert_eq!((unsigned.key, unsigned.proof), (None, Level::Checksum));
        assert!(is_in(&store.key(KEY).unwrap(), KEY));
        // It still checks a release with that, and saves it for this version
        let forge = fake(CHIMP);
        let f = Followed { id: forge.repo.id, private: false, ..chimp };
        let new = with(&forge, &arch([("chimp", "0.10.0-1")]), |d| d.update(&f, &store.key(KEY).unwrap())).unwrap();
        assert_eq!(new.len(), 1);
        store.save().unwrap();
        let again: Value = toml::from_str(&std::fs::read_to_string(config.join("repos.toml")).unwrap()).unwrap();
        assert_eq!(again["repo"][0]["repo"], "github.com/shanefagan/blocker", "which Blocker reads");
        assert_eq!(again["repo"][0]["packages"], json!(["blocker", "blocker-core"]));
    }
}
