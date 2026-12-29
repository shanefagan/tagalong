//! A whole release of your own project with one command, from a commit that is pushed to a page with signed packages.
//!
//! What needs you comes first: the notes, the passphrase and the question whether to go on. After that it waits for the
//! checks of the commit, pushes the tag, waits for the packages, signs them and publishes. If it stops anywhere, the same
//! command goes on from there.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};

use crate::commands::tell;
use crate::follow::repo_name;
use crate::forges::{GITHUB, owner, split};
use crate::github::{Building, Forge, Tag, TagRef, short};
use crate::proof::{TagCheck, check_tag};
use crate::sign::patient;
use crate::words::plain;
use crate::{ask, sign};

pub struct Git {
    pub dir: PathBuf,
    /// Another place for keys than the usual one, and nothing of your own settings, for the tests.
    pub keys: Option<PathBuf>,
}

impl Git {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.current_dir(&self.dir).args(args);
        if let Some(home) = &self.keys {
            c.env("GNUPGHOME", home).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1");
        }
        c
    }

    /// What it answers, or why it doesn't.
    pub fn run(&self, args: &[&str]) -> Result<String> {
        let out = self.command(args).stdin(Stdio::null()).output().context("git can't be started")?;
        let words = String::from_utf8_lossy(&out.stderr).trim().trim_start_matches("fatal: ").to_string();
        ensure!(out.status.success(), "git {}: {words}", args[0]);
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    fn says_yes(&self, args: &[&str]) -> bool {
        self.command(args).output().is_ok_and(|out| out.status.success())
    }
}

/// What will be released.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub repo: String,
    pub branch: String,
    pub commit: String,
    pub subject: String,
    /// The tag is there already, here or also on GitHub.
    pub tagged: bool,
    pub pushed: bool,
}

pub struct Release<'a> {
    pub forge: &'a dyn Forge,
    pub git: &'a Git,
    /// Between two looks at what runs.
    pub pause: Duration,
}

impl Release<'_> {
    /// Finds out what there is, and changes nothing.
    pub fn plan(&self, tag: &str) -> Result<Plan> {
        let git = self.git;
        ensure!(!tag.is_empty() && !tag.starts_with('-') && plain(tag) == tag, "{tag:?} is no name for a tag");
        git.run(&["rev-parse", "--show-toplevel"]).context("run this in the folder of your project")?;
        let origin =
            git.run(&["config", "--get", "remote.origin.url"]).ok().context("it has no remote called origin")?;
        let repo = repo_name(&origin)?;
        ensure!(split(&repo).0 == GITHUB, "only GitHub has drafts of releases, and origin is {repo}");

        let name = format!("refs/tags/{tag}");
        let here = git.run(&["rev-parse", "--quiet", "--verify", &format!("{name}^{{commit}}")]).ok();
        let pushed = !git.run(&["ls-remote", "origin", &name])?.is_empty();
        let head = git.run(&["rev-parse", "HEAD"])?;
        let commit = here.clone().unwrap_or_else(|| head.clone());
        let subject = plain(&git.run(&["log", "-1", "--format=%s", &commit])?);
        let branch = git.run(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        let plan = Plan { repo, branch, commit, subject, tagged: here.is_some(), pushed };
        if pushed {
            return Ok(plan); // what is here doesn't matter any more
        }

        let (commit, branch) = (&plan.commit, &plan.branch);
        ensure!(branch != "HEAD", "you aren't on a branch, so it can't be seen whether the commit passed its checks");
        if plan.tagged {
            ensure!(
                *commit == head,
                "{tag} is at {} here, and you are at {} now. It isn't on GitHub yet, so you can make it again: git tag -d \
                 {tag}",
                short(commit),
                short(&head)
            );
        }
        let changed = git.run(&["status", "--porcelain", "--untracked-files=no"])?;
        ensure!(changed.is_empty(), "there are changes that aren't committed:\n{changed}");
        git.run(&["fetch", "--quiet", "origin"])?;
        ensure!(
            git.says_yes(&["merge-base", "--is-ancestor", commit, &format!("refs/remotes/origin/{branch}")]),
            "{} isn't on GitHub yet: git push origin {branch}",
            short(commit)
        );
        Ok(plan)
    }

    /// Makes the tag, unless there is one, and checks that others can check it. Returns whether it is new.
    pub fn tag(&self, plan: &Plan, tag: &str, notes: Option<&Path>) -> Result<bool> {
        if !plan.tagged {
            match notes {
                Some(file) => {
                    let file = file.to_str().context("a file with an odd name")?;
                    // git would leave out lines with a #, which are headings here
                    self.git.run(&["tag", "--sign", "--cleanup=whitespace", "--file", file, tag])?;
                }
                // in your editor, as without tagalong
                None => {
                    let done = self.git.command(&["tag", "--sign", tag]).status()?;
                    ensure!(
                        done.success(),
                        "there is no tag, so nothing happened. --notes takes a file with what is new"
                    );
                }
            }
        }
        let checked = self.is_signed(plan, tag);
        if checked.is_err() && !plan.tagged {
            self.forget(tag);
        }
        checked.map(|()| !plan.tagged)
    }

    fn is_signed(&self, plan: &Plan, tag: &str) -> Result<()> {
        let name = format!("refs/tags/{tag}");
        let object = match self.git.run(&["cat-file", "-t", &name])?.as_str() {
            "tag" => {
                // to the last byte, which run() doesn't keep
                let out = self.git.command(&["cat-file", "tag", &name]).output()?;
                let text = String::from_utf8(out.stdout).context("the tag isn't written in UTF-8")?;
                let at = text.find("-----BEGIN PGP SIGNATURE-----").unwrap_or(text.len());
                let (text, signature) = text.split_at(at);
                let sha = self.git.run(&["rev-parse", &name])?;
                TagRef::Annotated(Tag { sha, text: text.into(), signature: signature.into() })
            }
            _ => TagRef::Light,
        };
        let keys = self.forge.keys(&plan.repo, &owner(&plan.repo))?;
        match check_tag(tag, &object, &keys, None)? {
            TagCheck::Signed { .. } => Ok(()),
            TagCheck::Unsigned(why) => bail!("nobody could check this release: {why}"),
        }
    }

    pub fn forget(&self, tag: &str) {
        let _ = self.git.run(&["tag", "--delete", tag]);
    }

    /// Waits for everything that runs for the commit. A tag with a commit that fails would be lost.
    pub fn wait(&self, plan: &Plan) -> Result<()> {
        let (mut said, mut looks, short) = (String::new(), 0, short(&plan.commit));
        loop {
            let built = patient(self.pause, || self.forge.built(&plan.repo, &plan.branch, &plan.commit))?;
            match built.state {
                Building::Done(_) => {
                    println!("  {short}: all checks passed");
                    return Ok(());
                }
                Building::Failed(_, page) => bail!("the checks of {short} failed: {page}"),
                Building::Running(_, what) if said != what => {
                    println!("  {short}: {} is running", plain(&what));
                    said = what;
                }
                Building::Running(..) => {}
                // right after a push, it may not have started
                Building::Nothing | Building::Unknown if looks < 6 => looks += 1,
                Building::Nothing | Building::Unknown => {
                    println!("  {short}: GitHub runs nothing for it, so there is nothing to wait for");
                    return Ok(());
                }
            }
            std::thread::sleep(self.pause);
        }
    }

    pub fn push(&self, tag: &str) -> Result<()> {
        self.git.run(&["push", "--quiet", "origin", &format!("refs/tags/{tag}")])?;
        println!("  {tag}: pushed");
        Ok(())
    }

    /// All that comes before the packages. Returns the plan, or None if you didn't want to go on.
    pub fn begin(&self, tag: &str, notes: Option<&Path>, yes: bool) -> Result<Option<Plan>> {
        let plan = self.plan(tag)?;
        if plan.pushed {
            println!("{} {tag} is on GitHub already. Going on with its packages.", plan.repo);
        } else {
            println!("{} {tag}: {} on {}, {}", plan.repo, short(&plan.commit), plan.branch, plan.subject);
        }
        let question = "Publish it as soon as it is built and signed? In an immutable release, nothing can be changed \
                        afterwards.";
        if !yes && !ask(question, "add --yes")? {
            return Ok(None);
        }
        if plan.pushed {
            return Ok(Some(plan));
        }
        let new = self.tag(&plan, tag, notes)?;
        if let Err(e) = self.wait(&plan) {
            if new {
                self.forget(tag);
                bail!("{e:#}. The tag is gone again, and nothing was pushed");
            }
            return Err(e);
        }
        self.push(tag)?;
        Ok(Some(plan))
    }
}

/// `tagalong release`
pub fn command(tag: &str, notes: Option<&Path>, yes: bool, how: bool) -> Result<u8> {
    let git = Git { dir: std::env::current_dir()?, keys: None };
    let forges = sign::forges()?;
    let release = Release { forge: &forges, git: &git, pause: Duration::from_secs(15) };
    sign::needs_gh()?; // before anything is waited for
    let mut name = String::from("The release");
    let done = release.begin(tag, notes, yes).and_then(|plan| {
        let Some(plan) = plan else { return Ok(1) };
        name = format!("{} {tag}", plan.repo.rsplit('/').next().unwrap_or_default());
        sign::command(&plan.repo, tag, true, how)
    });
    // you may be doing something else by now
    match &done {
        Ok(0) => tell(&format!("{name} is published"), "It is signed, and tagalong update finds it."),
        Ok(_) => {}
        Err(e) => tell(&format!("{name} isn't published"), &plain(&format!("{e:#}"))),
    }
    done
}
