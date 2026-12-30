//! The maintainer's side: signs what a workflow built for a release, and publishes it.
//!
//! One signature on the list of checksums is as good as one for each file, and leaves a page on which people still
//! find what they came for. The key stays on this computer, since whoever gets into the account could use one that a
//! workflow has. So the workflow stops at a draft. A signature says "this is mine", and the files come from somewhere
//! else: that is why each one has to be proven to come from the signed tag before it gets into the list.
//!
//! `gpg` signs, and asks for the passphrase as usual. GitHub's own program `gh` does everything that changes something.
//! tagalong borrows its token, but only to read.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::ask;
use crate::follow::{Sums, is_sums, repo_name, signs};
use crate::forges::{Forges, GITHUB, split};
use crate::github::{Building, Forge, GitHub, NoTag, Repo, SignIn, from_gh};
use crate::keys;
use crate::proof::{self, Level, TagCheck, Trust};
use crate::store::cache_dir;

/// How well a file is proven to come from a tag, by its name and its SHA-256.
type Prove<'a> = dyn Fn(&Repo, &TagCheck, &str, &str) -> Result<Level> + 'a;

pub struct Bench<'a> {
    pub forge: &'a dyn Forge,
    pub gh: PathBuf,
    pub gpg: PathBuf,
    /// Another place for keys than the usual one.
    pub keys: Option<PathBuf>,
    pub prove: Box<Prove<'a>>,
    /// Between two looks at a workflow that still runs.
    pub pause: Duration,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Draft {
    is_draft: bool,
    url: String,
}

/// What was signed.
pub struct Done {
    pub page: String,
    pub repo: String,
    pub key: String,
    /// The signed list of checksums.
    pub list: String,
    pub files: Vec<String>,
}

/// Where in the notes the part about installing goes, if not at the end.
const HERE: &str = "<!-- tagalong -->";

impl Done {
    /// The notes with a part about installing it. None if they have that.
    pub fn notes(&self, body: &str) -> Option<String> {
        let (repo, key, list) = (&self.repo, &self.key, &self.list);
        let follow = format!("tagalong add https://{repo}");
        if body.contains(&follow) {
            return None;
        }
        let has = |end: &[&str]| self.files.iter().any(|f| end.iter().any(|end| f.ends_with(end)));
        let mut on: Vec<&str> = Vec::new();
        for (end, names) in [
            (&[".pkg.tar.zst", ".pkg.tar.xz"][..], &["Arch"][..]),
            (&[".deb"], &["Debian", "Ubuntu"]),
            (&[".rpm"], &["Fedora"]),
        ] {
            on.extend(if has(end) { names } else { &[] });
        }
        let on = match &on[..] {
            [] => return None, // nothing that tagalong could install
            [one] => one.to_string(),
            [some @ .., last] => format!("{} and {last}", some.join(", ")),
        };
        let part = format!(
            "## Install it, and keep it up to date\n\n\
             [tagalong](https://github.com/shanefagan/tagalong) checks who made the package, hands it to your package \
             manager, and tells you when there is a new version. On {on}, once you \
             [have it](https://github.com/shanefagan/tagalong#install):\n\n\
             ```\n{follow} --key {key}\n```\n\n\
             Without it: download the package and `{list}`. `gpg --verify {list}` says who signed the checksums, which \
             has to be the key above, and `sha256sum -c --ignore-missing {list}` compares the package with them."
        );
        Some(match body.split_once(HERE) {
            Some((before, after)) => format!("{}\n\n{part}\n\n{}", before.trim_end(), after.trim_start()),
            None => format!("{}\n\n{part}\n", body.trim_end()),
        })
    }
}

/// What `gh` or `gpg` printed.
fn run(command: &mut Command) -> Result<Vec<u8>> {
    let name = Path::new(command.get_program()).file_name().unwrap_or_default().to_string_lossy().into_owned();
    // both may ask something, and say what is wrong by themselves
    let out = match command.stdin(Stdio::inherit()).stderr(Stdio::inherit()).output() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && name == "gh" => bail!(
            "this needs gh, GitHub's program, which many distributions call github-cli. Install it, and sign in once: \
             gh auth login"
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("this needs {name}"),
        out => out?,
    };
    ensure!(out.status.success(), "{name} couldn't do it");
    Ok(out.stdout)
}

impl Bench<'_> {
    fn gh(&self, what: &str, repo: &str, tag: &str) -> Command {
        let mut c = Command::new(&self.gh);
        c.args(["release", what, tag, "--repo", split(repo).1]);
        c
    }

    fn gpg(&self) -> Command {
        let mut c = Command::new(&self.gpg);
        if let Some(home) = &self.keys {
            c.arg("--homedir").arg(home);
        }
        c
    }

    /// The public halves of the keys that can sign here.
    fn my_keys(&self) -> Result<String> {
        let list = run(self.gpg().args(["--batch", "--with-colons", "--list-secret-keys"]))?;
        let list = String::from_utf8_lossy(&list).into_owned();
        let ids: Vec<&str> =
            list.lines().filter(|l| l.starts_with("fpr:")).filter_map(|l| l.split(':').nth(9)).collect();
        ensure!(!ids.is_empty(), "gpg has no key here that can sign");
        Ok(String::from_utf8(run(self.gpg().args(["--batch", "--armor", "--export"]).args(ids))?)?)
    }

    /// The draft, once the workflow for the tag is done. It makes the draft first, and then fills it.
    fn draft(&self, name: &str, tag: &str) -> Result<Draft> {
        let (mut said, mut looks) = (String::new(), 0);
        loop {
            match patient(self.pause, || self.forge.building(name, &|t: &str| t == tag))? {
                Building::Failed(_, page) => bail!("there is nothing to sign, because a workflow failed: {page}"),
                Building::Running(_, what) => {
                    if said != what {
                        println!("{tag}: {what} is running");
                        said = what;
                    }
                }
                // right after a push, GitHub may not know the tag yet
                Building::Nothing if looks < 4 => looks += 1,
                Building::Nothing | Building::Done(_) | Building::Unknown => break,
            }
            std::thread::sleep(self.pause);
        }
        let draft = run(self.gh("view", name, tag).args(["--json", "isDraft,url"]))
            .with_context(|| format!("{name} has no release for {tag}"))?;
        serde_json::from_slice(&draft).context("gh's answer about the release")
    }

    /// Puts a signed list of the checksums into the draft for `tag`. Returns where the draft is, and which key signed.
    pub fn sign(&self, name: &str, tag: &str, dir: &Path) -> Result<Done> {
        ensure!(split(name).0 == GITHUB, "only releases on GitHub have drafts that this could sign");
        run(Command::new(&self.gh).arg("--version"))?; // before anything else is asked
        let repo = self.forge.repo(name)?;
        let name = &repo.full_name;

        let object = self.forge.tag(name, tag).map_err(|e| match e.is::<NoTag>() {
            true => anyhow!(
                "{e} yet, and a workflow only builds the release once it's there. Make it with git tag -s {tag}, then \
                 git push origin {tag}, and run this again"
            ),
            false => e,
        })?;
        let signed = proof::check_tag(tag, &object, &self.my_keys()?, None)?;
        let TagCheck::Signed { by, .. } = &signed else {
            bail!("the tag {tag} isn't signed with a key that you have here");
        };
        let key = by.fingerprint.clone();
        let known = self.forge.keys(name, &repo.owner.login)?;
        ensure!(
            matches!(proof::check_tag(tag, &object, &known, None)?, TagCheck::Signed { .. }),
            "your key {key} isn't in the account of {}, so nobody could check a signature by it. Add it there first: \
             https://github.com/settings/gpg/new",
            repo.owner.login
        );

        let draft = self.draft(name, tag)?;
        ensure!(
            draft.is_draft,
            "{tag} is published already. Signatures belong into the draft before that: let the workflow use \
             gh release create --draft"
        );

        run(self.gh("download", name, tag).arg("--clobber").arg("--dir").arg(dir))?;
        let mut files: Vec<(String, String)> = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let file = entry.file_name().into_string().ok().context("a file with an odd name")?;
            if signs(&file).is_none() {
                files.push((file, hex::encode(Sha256::digest(std::fs::read(entry.path())?))));
            }
        }
        files.sort();
        ensure!(!files.is_empty(), "there is nothing in the draft for {tag}");
        for (file, sha256) in &files {
            let level = (self.prove)(&repo, &signed, file, sha256)?;
            ensure!(
                level == Level::Build,
                "nothing shows that {file} was built from {tag}, so it isn't signed. The workflow has to use \
                 actions/attest-build-provenance for every file"
            );
            println!("  {file}: built from {tag}");
        }
        // The workflow may have made a list. The signed one takes its place
        let (lists, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|(f, _)| is_sums(f));
        ensure!(!files.is_empty(), "there is nothing but checksums in the draft for {tag}");
        for (list, _) in &lists {
            let sums = Sums::read(list, &std::fs::read_to_string(dir.join(list))?);
            for (file, sha256) in &files {
                ensure!(sums.of(file) == Some(sha256), "{list} doesn't have {file} as it is in the draft");
            }
        }
        let list = lists.first().map_or("SHA256SUMS", |(list, _)| list);
        let signed_list = format!("{list}.asc");
        let (from, to) = (dir.join(list), dir.join(&signed_list));
        std::fs::write(&from, files.iter().map(|(file, sha256)| format!("{sha256}  {file}\n")).collect::<String>())?;
        run(self.gpg().args(["--yes", "--local-user", &key, "--clearsign", "--output"]).arg(&to).arg(&from))?;
        let (inside, by) = keys::who_signed_text(&std::fs::read_to_string(&to)?, &known)?;
        let sums = Sums::read(&signed_list, &inside);
        ensure!(
            by.is_some_and(|by| by.fingerprint == key) && files.iter().all(|(f, sha256)| sums.of(f) == Some(sha256)),
            "the signature on {list} doesn't check out"
        );
        run(self.gh("upload", name, tag).arg("--clobber").arg(&to))?;
        for (list, _) in &lists {
            run(self.gh("delete-asset", name, tag).arg("--yes").arg(list))?;
        }
        println!("Signed the checksums of {} files with {key}: {signed_list}", files.len());
        let files = files.into_iter().map(|(file, _)| file).collect();
        Ok(Done { page: draft.url, repo: name.clone(), key, list: signed_list, files })
    }

    /// Adds to the notes how to install it, unless they say so already.
    pub fn say_how(&self, tag: &str, done: &Done, dir: &Path) -> Result<()> {
        #[derive(Deserialize)]
        struct Notes {
            body: String,
        }
        let notes = run(self.gh("view", &done.repo, tag).args(["--json", "body"]))?;
        let Notes { body } = serde_json::from_slice(&notes).context("gh's answer about the notes")?;
        let Some(with) = done.notes(&body) else { return Ok(()) };
        let file = dir.join("notes.md");
        std::fs::write(&file, with)?;
        run(self.gh("edit", &done.repo, tag).arg("--notes-file").arg(&file))?;
        println!("The notes say how to install it with tagalong now.");
        Ok(())
    }

    pub fn publish(&self, name: &str, tag: &str) -> Result<()> {
        run(self.gh("edit", name, tag).arg("--draft=false")).map(drop)
    }
}

/// Asks again when there is no answer. Somebody who waits for a quarter of an hour loses the connection at some point.
pub fn patient<T>(pause: Duration, ask: impl Fn() -> Result<T>) -> Result<T> {
    let mut tries = 0;
    loop {
        match ask() {
            // unless only you could change something about it
            Err(e) if tries < 8 && !e.is::<SignIn>() => tries += 1,
            answer => return answer,
        }
        std::thread::sleep(pause);
    }
}

/// gh is signed in here, and its token isn't counted together with everybody else's questions.
pub fn forges() -> Result<Forges> {
    Ok(Forges::new(GitHub::with_token(from_gh())?))
}

pub fn needs_gh() -> Result<()> {
    run(Command::new("gh").arg("--version")).map(drop)
}

/// `tagalong sign`
pub fn command(repo: &str, tag: &str, yes: bool, how: bool) -> Result<u8> {
    let name = repo_name(repo)?;
    let forges = forges()?;
    let (cache, trust) = (cache_dir()?, OnceCell::new());
    let prove = |repo: &Repo, signed: &TagCheck, file: &str, sha256: &str| {
        if trust.get().is_none() {
            let _ = trust.set(Trust::fetch(&forges.github, &cache.join("trust"))?);
        }
        proof::check_file(&forges, repo, tag, signed, file, sha256, trust.get().expect("just set"))
    };
    let (gh, gpg) = ("gh".into(), "gpg".into());
    let bench = Bench { forge: &forges, gh, gpg, keys: None, prove: Box::new(prove), pause: Duration::from_secs(15) };

    let dir = cache.join("sign");
    let _ = std::fs::remove_dir_all(&dir);
    std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(&dir)?;
    let done = bench.sign(&name, tag, &dir).and_then(|done| {
        if how {
            bench.say_how(tag, &done, &dir)?;
        }
        Ok(done)
    });
    let _ = std::fs::remove_dir_all(&dir);
    let page = done?.page;
    if !yes && !ask("Publish it? In an immutable release, nothing can be changed afterwards.", "add --yes")? {
        println!("It is signed, and still a draft: {page}");
        return Ok(1);
    }
    bench.publish(&name, tag)?;
    println!("{name} {tag} is published.");
    Ok(0)
}
