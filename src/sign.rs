//! The maintainer's side: signs the files of a release that a workflow built, and publishes it.
//!
//! The key stays on this computer, since whoever gets into the account could use one that a workflow has. So the
//! workflow stops at a draft. A signature says "this is mine", and the files come from somewhere else: that is why
//! each one has to be proven to come from the signed tag before it gets one.
//!
//! `gpg` signs, and asks for the passphrase as usual. GitHub's own program `gh` does everything that changes something.
//! tagalong borrows its token, but only to read.

use std::cell::OnceCell;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::ask;
use crate::follow::{Sums, is_sums, repo_name, signs};
use crate::forges::{Forges, GITHUB, split};
use crate::github::{Building, Forge, GitHub, Repo};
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

/// The token that `gh` has, for questions that would otherwise be counted.
fn token() -> Option<String> {
    let out = Command::new("gh").args(["auth", "token"]).stderr(Stdio::null()).output().ok()?;
    let token = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !token.is_empty()).then_some(token)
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
            match self.forge.building(name, &|t: &str| t == tag)? {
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

    /// Signs every file in the draft for `tag`. Returns where it is.
    pub fn sign(&self, name: &str, tag: &str, dir: &Path) -> Result<String> {
        ensure!(split(name).0 == GITHUB, "only releases on GitHub have drafts that this could sign");
        run(Command::new(&self.gh).arg("--version"))?; // before anything else is asked
        let repo = self.forge.repo(name)?;
        let name = &repo.full_name;

        let object = self.forge.tag(name, tag)?;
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
        for (list, _) in files.iter().filter(|(f, _)| is_sums(f)) {
            let text = std::fs::read_to_string(dir.join(list))?;
            let sums = Sums::read(list, &text);
            for (file, sha256) in files.iter().filter(|(f, _)| !is_sums(f)) {
                ensure!(sums.of(file) == Some(sha256), "{list} doesn't have {file} as it is in the draft");
            }
        }

        let mut upload = self.gh("upload", name, tag);
        upload.arg("--clobber");
        for (file, _) in &files {
            // pacman wants the short form next to a package; a list is for people, too
            let end = if is_sums(file) { ".asc" } else { ".sig" };
            let (from, to) = (dir.join(file), dir.join(format!("{file}{end}")));
            let mut c = self.gpg();
            c.args(["--yes", "--local-user", &key, "--detach-sign"]);
            if is_sums(file) {
                c.arg("--armor");
            }
            run(c.arg("--output").arg(&to).arg(&from))?;
            let by = keys::who_signed_file(&std::fs::read(&from)?, &std::fs::read(&to)?, &known)?;
            ensure!(by.is_some_and(|by| by.fingerprint == key), "the signature for {file} doesn't check out");
            upload.arg(to);
        }
        run(&mut upload)?;
        println!("Signed {} files with {key}.", files.len());
        Ok(draft.url)
    }

    pub fn publish(&self, name: &str, tag: &str) -> Result<()> {
        run(self.gh("edit", name, tag).arg("--draft=false")).map(drop)
    }
}

/// `tagalong sign`
pub fn command(repo: &str, tag: &str, yes: bool) -> Result<u8> {
    let name = repo_name(repo)?;
    // gh is signed in here, and its token isn't counted together with everybody else's questions
    let forges = Forges::new(GitHub::with_token(token())?);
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
    let done = bench.sign(&name, tag, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    let page = done?;
    if !yes && !ask("Publish it? In an immutable release, nothing can be changed afterwards.", "add --yes")? {
        println!("It is signed, and still a draft: {page}");
        return Ok(1);
    }
    bench.publish(&name, tag)?;
    println!("{name} {tag} is published.");
    Ok(0)
}
