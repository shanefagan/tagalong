//! What was built between two releases.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::package::{Than, numbers};
use crate::proof::check_commit;
use crate::store::Trying;

/// The same person in a repository that uses SHA-256, and in one that uses SHA-1.
fn commits() -> [Commit; 2] {
    let all: Vec<Value> = serde_json::from_str(include_str!("../../tests/data/commits.json")).unwrap();
    let word = |c: &Value, key: &str| c[key].as_str().unwrap().to_string();
    [0, 1].map(|n| Commit {
        sha: word(&all[n], "sha"),
        text: word(&all[n], "payload"),
        signature: word(&all[n], "signature"),
    })
}

fn unsigned() -> Commit {
    Commit { sha: "a".repeat(40), text: "tree 1\ncommitter Jo <x@y> 1 +0000\n\nMerge".into(), signature: String::new() }
}

fn zip(files: &[&str]) -> Vec<u8> {
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in files {
        out.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        out.write_all(format!("this is {name}").as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// chimp, whose last commits and what was built from them are known. Each archive has a name and files.
fn between(archives: &[(&str, &[&str])]) -> Fake {
    let mut forge = fake(CHIMP);
    forge.repo.default_branch = "main".into();
    forge.commits = vec![unsigned(), commits()[1].clone()];
    let mut kept = Vec::new();
    for (name, files) in archives {
        let data = zip(files);
        let digest = Some(format!("sha256:{}", hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data))));
        kept.push(Asset { id: 1, size: Some(data.len() as u64), digest, ..asset(name) });
        forge.archives.insert((*name).into(), data);
    }
    forge.built = Built { state: Building::Done("x".into()), kept, elsewhere: None };
    forge
}

const PACKAGES: (&str, &[&str]) =
    ("packages-ubuntu-24.04", &["deb/chimp_0.10.2_all.deb", "arch/chimp-0.10.2-1-any.pkg.tar.zst", "notes.txt"]);

/// Follows it with this version installed.
fn trial(forge: &Fake, have: &'static str) -> Result<Option<Vec<Checked>>> {
    let dir = tempfile::tempdir().unwrap();
    let f = followed(forge, Level::Release);
    let mut store = Store::at(dir.path().join("config")).unwrap();
    store.put(f.clone(), Some(KEYS)).unwrap();
    let system = arch([("chimp", have)]);
    let session =
        Session { desk: desk(forge, &system, dir.path()), store, notes: Notes::at(dir.path().join("over.json")) };
    let found = session.trial(&f, None, None, true)?;
    Ok(found.map(|(newest, packages)| {
        assert_eq!((newest.branch.as_str(), newest.passed_over, newest.commit.short()), ("main", 1, "5402c24"));
        for p in &packages {
            assert!(std::fs::read_to_string(&p.path).unwrap().ends_with(p.path.file_name().unwrap().to_str().unwrap()));
        }
        packages
    }))
}

#[test]
fn who_signed_a_commit() {
    for good in commits() {
        assert_eq!(check_commit(&good, KEYS).unwrap().unwrap().fingerprint, KEY);
        assert!(check_commit(&good, MAKERS_KEY).unwrap().is_none());
        let other = Commit { text: good.text.replace("tree ", "tree 0"), ..good.clone() };
        assert!(why(check_commit(&other, KEYS)).contains("isn't what its ID says"));
        let other = Commit { sha: "0".repeat(good.sha.len()), ..good.clone() };
        assert!(why(check_commit(&other, KEYS)).contains("isn't what its ID says"));
        let other = Commit { signature: "-----BEGIN SSH SIGNATURE-----".into(), ..good };
        assert!(check_commit(&other, KEYS).unwrap().is_none());
    }
    assert!(check_commit(&unsigned(), KEYS).unwrap().is_none());
    let [new, _] = commits();
    assert_eq!((new.subject(), new.made()), ("Take the newest version, and not the last release", 1_798_315_027));
    assert_eq!((Commit::default().subject(), Commit::default().made(), Commit::default().short()), ("", 0, ""));
}

#[test]
fn what_was_built_from_the_newest_signed_commit() {
    let forge = between(&[("desktops", &["1.png"]), PACKAGES]);
    let found = trial(&forge, "0.10.2-1").unwrap().unwrap();
    let [p] = &found[..] else { panic!("{found:?}") };
    assert_eq!(
        (p.meta.name.as_str(), p.level, p.by.as_ref().unwrap().fingerprint.as_str()),
        ("chimp", Level::Build, KEY)
    );
    assert!(trial(&forge, "0.11.0-1").is_ok(), "it may be older, since you asked for it");

    // The likely ones first, and no more than needed
    let archives = [("a", &["x"][..]), ("chimp-arm64", &["x"]), ("chimp-deb", &["x"]), ("chimp-arch", PACKAGES.1)];
    let forge = between(&archives);
    trial(&forge, "0.10.2-1").unwrap();
    assert_eq!(*forge.opened.borrow(), ["chimp-arch"]);
    let forge = between(&[archives[2], archives[1], archives[0]]);
    let said = why(trial(&forge, "0.10.2-1"));
    assert_eq!(*forge.opened.borrow(), ["a", "chimp-deb", "chimp-arm64"]);
    let end = "no Arch package of chimp for x86_64 in what was built from 5402c24: a, chimp-arm64, chimp-deb";
    assert!(said.contains(end), "{said}");
    assert!(why(trial(&between(&[]), "0.10.2-1")).contains("have to upload the packages with actions/upload-artifact"));
}

#[test]
fn an_archive_that_isnt_right() {
    let mut forge = between(&[PACKAGES]);
    let digest = forge.built.kept[0].digest.take();
    assert!(why(trial(&forge, "0.10.2-1")).contains("GitHub has no checksum for packages-ubuntu-24.04"));
    forge.built.kept[0].digest = digest;
    forge.archives.insert(PACKAGES.0.into(), zip(&["chimp-0.10.2-1-any.pkg.tar.zst"]));
    assert!(why(trial(&forge, "0.10.2-1")).contains("its checksum is another one"));
    let odd = between(&[("arch", &["x/-chimp-0.10.2-1-any.pkg.tar.zst"])]);
    assert!(why(trial(&odd, "0.10.2-1")).contains("is no name for a file"));
    let outside = between(&[("arch", &["../../../chimp-0.10.2-1-any.pkg.tar.zst"])]);
    assert_eq!(trial(&outside, "0.10.2-1").unwrap().unwrap().len(), 1, "the folder says nothing");
    let mut broken = between(&[]);
    let data = b"not an archive".to_vec();
    let digest = Some(format!("sha256:{}", hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&data))));
    broken.built.kept.push(Asset { digest, ..asset("arch") });
    broken.archives.insert("arch".into(), data);
    assert!(why(trial(&broken, "0.10.2-1")).contains("arch can't be unpacked"));
}

#[test]
fn a_commit_that_isnt_built_or_not_signed() {
    let mut forge = between(&[PACKAGES]);
    let mut say = |state: Building| {
        forge.built.state = state;
        why(trial(&forge, "0.10.2-1"))
    };
    assert!(say(Building::Running("x".into(), "CI".into())).contains("CI is still running for 5402c24"));
    assert!(say(Building::Failed("x".into(), "https://x/1".into())).contains("a workflow failed: https://x/1"));
    assert!(say(Building::Nothing).contains("GitHub ran nothing for 5402c24"));

    forge.commits.truncate(1);
    assert!(why(trial(&forge, "0.10.2-1")).contains("none of the last 1 commits on main is signed with the key"));
    let moved = Commit { sha: "0".repeat(40), ..commits()[1].clone() };
    forge.commits.push(moved);
    assert!(why(trial(&forge, "0.10.2-1")).contains("the commit 0000000 isn't what its ID says"));

    // The key you trust counts, and not those that are in the account now
    let mut other = between(&[PACKAGES]);
    let f = Followed { key: Some(MAKER.into()), ..followed(&other, Level::Release) };
    let newest = |f: &Followed, keys: &str| with(&other, &arch([]), |d| d.newest_commit(f, keys, None).map(|n| n.by));
    assert!(why(newest(&f, MAKERS_KEY)).contains("none of the last 2 commits"));
    assert!(why(newest(&f, KEYS)).contains("none of the last 2 commits"), "whatever else is in the list");
    assert_eq!(newest(&followed(&other, Level::Release), KEYS).unwrap().fingerprint, KEY);
    let f = followed(&other, Level::Release);
    other.repo.id += 1;
    assert!(
        why(with(&other, &arch([]), |d| d.newest_commit(&f, KEYS, None).map(|n| n.by))).contains("another repository")
    );
}

#[test]
fn a_release_takes_the_place_of_what_you_try() {
    let forge = fake(CHIMP); // 0.10.2 is out
    let what = |have: &'static str, version: &str, after: &str| {
        let trying =
            Trying { commit: "abc".into(), branch: "main".into(), version: version.into(), after: after.into() };
        let f = Followed { trying: Some(trying), ..followed(&forge, Level::Release) };
        with(&forge, &arch([("chimp", have)]), |d| {
            let newer = d.newer(&f).unwrap().map(|(new, _)| new);
            if newer.is_some() {
                assert_eq!(d.update(&f, KEYS).unwrap().len(), 1);
            }
            newer
        })
    };
    let out = || Some("0.10.2".to_string());
    assert_eq!(what("0.10.2-1", "0.10.2-1", "0.10.2"), None, "it was built after that release");
    assert_eq!(what("0.10.2-1", "0.10.2-1", "0.10.1"), out(), "it had the version of the next one already");
    assert_eq!(what("0.10.1-1", "0.10.1-1", "0.10.1"), out());
    assert_eq!(what("0.10.2.r3.gabc-1", "0.10.2.r3.gabc-1", "0.10.1"), out());
    assert_eq!(what("0.11.0-1", "0.11.0-1", "0.10.1"), None, "this one is further already");
    assert_eq!(what("0.10.2-1", "0.10.1-1", "0.10.0"), None, "another one was installed since");
    assert_eq!(what("0.10.0-1", "0.10.1-1", "0.10.2"), out(), "and an older one gets updates as usual");

    // What is remembered, and that it's still there after it was written down
    let dir = tempfile::tempdir().unwrap();
    let f = followed(&forge, Level::Release);
    let now = with(&forge, &arch([("chimp", "0.10.2-1")]), |d| d.trying(&f, "abc", "main")).unwrap();
    let is = Trying { commit: "abc".into(), branch: "main".into(), version: "0.10.2-1".into(), after: "0.10.2".into() };
    assert_eq!(now, Some(is));
    let mut store = Store::at(dir.path().into()).unwrap();
    store.put(f.clone(), None).unwrap();
    store.put(Followed { repo: "github.com/x/y".into(), ..f.clone() }, None).unwrap();
    store.try_out(&f.repo, now.clone()).unwrap();
    let mut store = Store::at(dir.path().into()).unwrap();
    assert_eq!(store.repos.iter().map(|f| f.trying.clone()).collect::<Vec<_>>(), [now, None]);
    store.try_out(&f.repo, None).unwrap();
    assert!(Store::at(dir.path().into()).unwrap().repos.iter().all(|f| f.trying.is_none()));

    // Going back takes the last release, whatever is there
    let packages = with(&forge, &arch([("chimp", "0.11.0-1")]), |d| d.newest_packages(&f, KEYS, None)).unwrap().0;
    assert_eq!(packages[0].meta.version, "0.10.2-1");
}

#[test]
fn each_package_manager_is_told_what_is_there() {
    let paths: Vec<PathBuf> = ["a", "b", "c"].map(PathBuf::from).into();
    let ask = |family: Family, zypper: bool, than: &[Than]| {
        let files: Vec<_> = paths.iter().map(PathBuf::as_path).zip(than.iter().copied()).collect();
        family.install(&files, zypper).into_iter().map(|argv| argv.join(" ")).collect::<Vec<_>>()
    };
    use Than::{Newer, Older, Same};
    assert_eq!(ask(Family::Pacman, false, &[Older, Same, Newer]), ["pacman -U a b c"]);
    assert_eq!(ask(Family::Deb, false, &[Older, Older]), ["apt-get install a b"]);
    assert_eq!(ask(Family::Deb, false, &[Older, Same]), ["apt-get install --reinstall a b"]);
    assert_eq!(ask(Family::Deb, false, &[Newer, Same]), ["apt-get install --reinstall --allow-downgrades a b"]);
    assert_eq!(ask(Family::Rpm, false, &[Older, Older]), ["dnf install a b"]);
    assert_eq!(ask(Family::Rpm, false, &[Same, Newer, Older]), ["dnf install c", "dnf reinstall a", "dnf downgrade b"]);
    assert_eq!(ask(Family::Rpm, true, &[Older]), ["zypper install --allow-unsigned-rpm a"]);
    assert_eq!(ask(Family::Rpm, true, &[Same]), ["zypper install --allow-unsigned-rpm --force --oldpackage a"]);
}

#[test]
fn versions_and_names_in_what_was_built() {
    for (version, is) in [("0.5.0", "0.5.0"), ("0.5.0.r12.gabc", "0.5.0"), ("0.5.0-dev3", "0.5.0"), ("0.5b1", "0.5")] {
        assert_eq!(numbers(version), is);
    }
    assert_eq!(["", "x", "7", "7."].map(numbers), ["", "", "7", "7"]);
    let at = |name: &str| Family::Deb.guess_at(name, "x86_64");
    assert_eq!(["Deb", "packages", "blocker-rpm", "packages-ubuntu-24.04-arm"].map(at), [0, 1, 2, 3]);
    assert_eq!(Family::Rpm.guess_at("rpm-x86_64", "aarch64"), 3);
    assert_eq!(Family::Rpm.guess_at("rpm-x86_64-aarch64", "aarch64"), 0);
}

#[test]
fn github_says_what_was_built_from_a_commit() {
    let run = |id: u64, event: &str, branch: &str, sha: &str, end: &str| {
        json!({"id": id, "name": "CI", "event": event, "head_branch": branch, "head_sha": sha, "status": "completed",
               "conclusion": end, "html_url": format!("https://x/{id}")})
    };
    let runs = json!({"workflow_runs": [
        run(1, "push", "main", "c0", "success"), run(2, "push", "main", "c0", "skipped"),
        // somebody's pull request, a run by hand, another branch and another commit
        run(3, "pull_request", "main", "c0", "failure"), run(4, "workflow_dispatch", "main", "c0", "failure"),
        run(5, "push", "x", "c0", "failure"), run(6, "push", "main", "c1", "failure"),
    ]});
    let kept = |id: u64, expired: bool| {
        json!({"id": id, "name": format!("a{id}"), "size_in_bytes": 8, "digest": "sha256:00", "expired": expired,
               "archive_download_url": ""})
    };
    let artifacts = json!({"artifacts": [kept(7, false), kept(8, true)]});
    let heard = Arc::default();
    let files = serve("files", &heard, |_, _| (200, String::new(), "the file".into()));
    let to = files.address.clone();
    let api = serve("api", &heard, move |path, token| {
        let ok = |body: Value| (200, String::new(), body.to_string());
        match path.split('?').next().unwrap() {
            _ if token != "mine" => (401, String::new(), "{}".into()),
            "/repos/me/x/commits" if path.contains("sha=a%26b&") => {
                ok(json!([{"sha": "c0", "commit": {"verification": {"payload": null, "signature": null}}}]))
            }
            "/repos/me/x/actions/runs" => ok(runs.clone()),
            "/repos/me/x/actions/runs/1/artifacts" => ok(artifacts.clone()),
            "/repos/me/x/actions/runs/2/artifacts" => ok(json!({"artifacts": []})),
            "/repos/me/x/actions/runs/1/jobs" => {
                let first = vec![json!({"runner_name": "GitHub Actions 1", "runner_group_id": 0}); 100];
                let more = [
                    json!({"runner_name": null, "runner_group_id": null}),
                    json!({"runner_name": "cellar", "runner_group_id": 1}),
                ];
                ok(json!({"jobs": if path.ends_with("&page=1") { &first[..] } else { &more }}))
            }
            "/repos/me/x/actions/artifacts/7/zip" => (302, format!("location: {to}/f?once\r\n"), String::new()),
            _ => (404, String::new(), "{}".into()),
        }
    });
    let github = |owner: &'static str| {
        let find = move |who: &str| (who == owner).then(|| "mine".to_string());
        GitHub::at(&api.address, &api.address, None, Box::new(find)).unwrap()
    };
    // Nothing is asked without a token
    let none = github("other").commits("me/x", "main").unwrap_err();
    assert!(none.downcast_ref::<SignIn>().is_some() && none.to_string().contains("gh auth login"));
    assert!(files.heard().is_empty());

    let github = github("me");
    assert_eq!(github.commits("me/x", "a&b").unwrap()[0].sha, "c0");
    // This token is for what is theirs, and for nobody else's
    api.heard();
    assert!(github.commits("other/x", "main").unwrap_err().downcast_ref::<SignIn>().is_some());
    assert!(github.repo("other/x").is_err());
    let heard = api.heard();
    assert!(!heard.is_empty() && heard.iter().all(|h| h.ends_with(" -")), "{heard:?}");
    assert!(why(github.commits("me/x", "gone")).contains("has no branch gone"));
    let built = github.built("me/x", "main", "c0").unwrap();
    assert_eq!(built.state, Building::Done("c0".into()));
    assert_eq!(built.kept.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["a7"]);
    assert_eq!(built.elsewhere.as_deref(), Some("cellar"));
    assert_eq!(github.built("me/x", "main", "c2").unwrap().state, Building::Nothing);
    assert_eq!(github.built("me/x", "main", "c1").unwrap().state, Building::Failed("c1".into(), "https://x/6".into()));

    files.heard();
    let mut got = Vec::new();
    github.archive("me/x", &built.kept[0], &mut got).unwrap();
    assert_eq!(got, b"the file");
    assert_eq!(files.heard(), ["api /repos/me/x/actions/artifacts/7/zip mine", "files /f?once -"]);
}

#[test]
fn only_what_has_a_key_and_isnt_there_yet_is_tried() {
    let forge = between(&[PACKAGES]);
    let dir = tempfile::tempdir().unwrap();
    let system = arch([("chimp", "0.10.2-1")]);
    let session = |change: &dyn Fn(&mut Followed)| {
        let mut f = followed(&forge, Level::Release);
        change(&mut f);
        let mut store = Store::at(dir.path().join("config")).unwrap();
        store.put(f, Some(KEYS)).unwrap();
        let mut session =
            Session { desk: desk(&forge, &system, dir.path()), store, notes: Notes::at(dir.path().join("over.json")) };
        let tried = session.try_out("chimp", None, Some(Duration::from_secs(60)), true);
        (tried, session.back("chimp", true))
    };
    let (tried, back) = session(&|_| {});
    assert_eq!(tried.unwrap(), 0);
    assert!(why(back).contains("is a release"));
    assert!(why(session(&|f| f.key = None).0).contains("nothing says whose commits those are"));
    let before = forge.opened.borrow().len();
    let trying = |f: &mut Followed| {
        let [_, commit] = commits().map(|c| c.sha);
        f.trying = Some(Trying { commit, branch: "main".into(), version: "0.10.2-1".into(), after: "0.10.2".into() });
    };
    let (tried, back) = session(&trying);
    assert_eq!((tried.unwrap(), back.unwrap()), (0, 0));
    assert_eq!(forge.opened.borrow().len(), before, "you have it already");
}
