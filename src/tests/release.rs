//! `tagalong release`, in a real project whose GitHub is a folder next to it.

use std::time::Duration;

use super::*;
use crate::release::{Git, Release};

struct Project {
    shop: Workshop,
    git: Git,
}

impl Project {
    /// One commit, which is pushed. None where there is no gpg.
    fn new() -> Option<Self> {
        let shop = Workshop::new()?;
        let [github, dir] = ["github", "project"].map(|name| shop.path(name));
        std::fs::create_dir(&dir).unwrap();
        let git = Git { dir, keys: Some(shop.path("keys")) };
        git.run(&["init", "--quiet", "--bare", "--initial-branch=main", github.to_str().unwrap()]).unwrap();
        git.run(&["init", "--quiet", "--initial-branch=main"]).unwrap();
        for (key, value) in [
            ("user.name", "Me"),
            ("user.email", "me@example.org"),
            ("user.signingkey", "me@example.org"),
            ("commit.gpgsign", "false"),
            ("gpg.format", "openpgp"),
            ("remote.origin.url", "git@github.com:me/x.git"),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
            (&format!("url.{}.insteadOf", github.display()), "git@github.com:me/x.git"),
        ] {
            git.run(&["config", key, value]).unwrap();
        }
        let project = Self { shop, git };
        std::fs::write(project.shop.path("notes"), "x 1.0\n\n## New\n\n- All of it\n").unwrap();
        project.commit("The first one");
        project.git.run(&["push", "--quiet", "origin", "main"]).unwrap();
        Some(project)
    }

    fn commit(&self, subject: &str) {
        std::fs::write(self.git.dir.join("file"), subject).unwrap();
        self.git.run(&["add", "file"]).unwrap();
        self.git.run(&["commit", "--quiet", "--message", subject]).unwrap();
    }

    fn begin(&self, tag: &str) -> Result<Option<crate::release::Plan>> {
        let release = Release { forge: &self.shop.forge, git: &self.git, pause: Duration::ZERO };
        release.begin(tag, Some(&self.shop.path("notes")), true)
    }

    fn will(&self, states: &[Building]) {
        *self.shop.forge.building.borrow_mut() = states.iter().rev().cloned().collect();
    }

    fn tags(&self) -> [String; 2] {
        let there = self.git.run(&["ls-remote", "--tags", "--refs", "origin"]).unwrap();
        [self.git.run(&["tag"]).unwrap(), there.rsplit('/').next().unwrap().to_string()]
    }
}

fn running() -> Building {
    Building::Running("x".into(), "CI".into())
}

#[test]
fn a_release_begins_with_the_checks_of_its_commit() {
    let Some(project) = Project::new() else { return };
    std::fs::write(project.git.dir.join("not mine"), "").unwrap(); // which is no reason to stop
    // Right after the push, GitHub doesn't know of anything yet
    project.will(&[Building::Nothing, running(), running(), Building::Done("x".into())]);
    let plan = project.begin("v1.0").unwrap().unwrap();
    assert!(project.shop.forge.building.borrow().is_empty());
    assert_eq!(
        (plan.repo.as_str(), plan.branch.as_str(), plan.subject.as_str()),
        ("github.com/me/x", "main", "The first one")
    );
    assert_eq!(project.tags(), ["v1.0", "v1.0"]);
    let notes = project.git.run(&["tag", "--list", "v1.0", "--format=%(contents:subject)%0a%(contents:body)"]).unwrap();
    assert_eq!(notes, "x 1.0\n## New\n\n- All of it", "the heading is still there");

    // The same command goes on, also when there are newer commits
    project.commit("Another one");
    let again = project.begin("v1.0").unwrap().unwrap();
    assert!(again.pushed && again.commit == plan.commit);

    // A project without any checks
    project.git.run(&["push", "--quiet", "origin", "main"]).unwrap();
    project.begin("v1.1").unwrap().unwrap();
    assert_eq!(project.git.run(&["tag"]).unwrap(), "v1.0\nv1.1");
}

#[test]
fn a_commit_that_isnt_right_gets_no_tag() {
    let Some(mut project) = Project::new() else { return };
    let nothing = ["".to_string(), "".to_string()];
    project.will(&[running(), Building::Failed("x".into(), "https://x/run/1".into())]);
    let said = why(project.begin("v1.0"));
    assert!(said.contains("the checks of") && said.contains("https://x/run/1. The tag is gone again"), "{said}");
    assert_eq!(project.tags(), nothing);

    let known = std::mem::replace(&mut project.shop.forge.keys, MAKERS_KEY.into());
    assert!(
        why(project.begin("v1.0")).contains("nobody could check this release: the tag v1.0 is signed with a key that")
    );
    assert_eq!(project.tags(), nothing);
    project.shop.forge.keys = known;

    std::fs::write(project.git.dir.join("file"), "changed").unwrap();
    assert!(why(project.begin("v1.0")).contains("there are changes that aren't committed:\nM file"));
    project.commit("Not pushed");
    assert!(why(project.begin("v1.0")).contains("isn't on GitHub yet: git push origin main"));
    assert!(why(project.begin("--force")).contains("is no name for a tag"));
    assert_eq!(project.tags(), nothing);

    // A tag that you made yourself, and one that nobody signed
    project.git.run(&["push", "--quiet", "origin", "main"]).unwrap();
    project.git.run(&["tag", "v1.0"]).unwrap();
    assert!(why(project.begin("v1.0")).contains("only a name for a commit"));
    assert_eq!(project.tags(), ["v1.0", ""], "that one is yours");
    project.git.run(&["tag", "--delete", "v1.0"]).unwrap();
    project.git.run(&["tag", "--sign", "--message", "by hand", "v1.0"]).unwrap();
    project.commit("One more");
    assert!(why(project.begin("v1.0")).contains("so you can make it again: git tag -d v1.0"));
    project.git.run(&["reset", "--quiet", "--hard", "HEAD~1"]).unwrap();
    project.will(&[Building::Failed("x".into(), "https://x/run/2".into())]);
    assert!(why(project.begin("v1.0")).ends_with("https://x/run/2"));
    assert_eq!(project.tags(), ["v1.0", ""]);
    assert!(project.begin("v1.0").is_ok());
    assert_eq!(project.tags(), ["v1.0", "v1.0"]);

    project.git.run(&["config", "remote.origin.url", "https://gitlab.com/me/x"]).unwrap();
    assert!(why(project.begin("v2.0")).contains("only GitHub has drafts of releases, and origin is gitlab.com/me/x"));
    let nowhere = Git { dir: project.shop.path("draft"), keys: None };
    let release = Release { forge: &project.shop.forge, git: &nowhere, pause: Duration::ZERO };
    assert!(why(release.plan("v1.0")).contains("run this in the folder of your project"));
}
