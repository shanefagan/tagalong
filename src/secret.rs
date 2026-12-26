//! The tokens for private repositories, one for each owner: in the desktop's keyring, or on a system without
//! one in a file that only you can read.

use std::io::{IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

use crate::follow::repo_name;
use crate::forges;
use crate::github::GitHub;
use crate::store::config_dir;

pub struct Secrets {
    dir: PathBuf,
    keyring: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Kept {
    Keyring,
    File(PathBuf),
}

/// Runs libsecret's own tool, which speaks to GNOME's keyring, KWallet and KeePassXC alike.
fn keyring(action: &str, owner: &str, more: &[&str], input: Option<&str>) -> Option<String> {
    let mut tool = Command::new("secret-tool");
    tool.arg(action).args(more).args(["application", "tagalong", "owner", owner]);
    tool.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut run = tool.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    if let Some(input) = input {
        run.stdin.take()?.write_all(input.as_bytes()).ok()?;
    }
    let out = run.wait_with_output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

impl Secrets {
    pub fn at(config: PathBuf, keyring: bool) -> Self {
        Self { dir: config.join("tokens"), keyring }
    }

    fn file(&self, owner: &str) -> PathBuf {
        self.dir.join(owner.to_lowercase())
    }

    pub fn find(&self, owner: &str) -> Option<String> {
        let owner = owner.to_lowercase();
        let kept = if self.keyring { keyring("lookup", &owner, &[], None) } else { None };
        kept.or_else(|| std::fs::read_to_string(self.file(&owner)).ok().map(|t| t.trim().to_string()))
            .filter(|t| !t.is_empty())
    }

    pub fn keep(&self, owner: &str, token: &str) -> Result<Kept> {
        let owner = owner.to_lowercase();
        self.forget(&owner)?;
        let label = format!("--label=tagalong: reading {owner}'s private repositories");
        // read back: a keyring that is locked, or keeps nothing, may not say so
        if self.keyring
            && keyring("store", &owner, &[&label], Some(token)).is_some()
            && keyring("lookup", &owner, &[], None).as_deref() == Some(token)
        {
            return Ok(Kept::Keyring);
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
        let (path, new) = (self.file(&owner), self.file(&format!("{owner}.new")));
        let _ = std::fs::remove_file(&new);
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        file.write_all(token.as_bytes())?;
        std::fs::rename(&new, &path).with_context(|| format!("{} can't be written", path.display()))?;
        Ok(Kept::File(path))
    }

    /// Returns whether there was one.
    pub fn forget(&self, owner: &str) -> Result<bool> {
        let owner = owner.to_lowercase();
        let had = self.find(&owner).is_some();
        if self.keyring && keyring("lookup", &owner, &[], None).is_some_and(|t| !t.is_empty()) {
            ensure!(keyring("clear", &owner, &[], None).is_some(), "the token can't be removed from your keyring");
        }
        let path = self.file(&owner);
        if path.exists() {
            std::fs::remove_file(&path).with_context(|| format!("{} can't be removed", path.display()))?;
        }
        Ok(had)
    }
}

/// Where to make a token that can do only what is needed. GitHub fills in its form from the address.
pub fn form(owner: &str) -> String {
    let name: String = format!("tagalong-{owner}").chars().take(40).collect();
    format!(
        "https://github.com/settings/personal-access-tokens/new?name={name}&description=Reads+releases+for+tagalong\
         &target_name={owner}&expires_in=365&contents=read&attestations=read&actions=read"
    )
}

pub fn tidy(text: &str) -> Result<&str> {
    let token = text.trim();
    ensure!(!token.is_empty(), "no token was given");
    ensure!(
        token.len() < 1000 && token.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)),
        "that isn't a token from GitHub; one looks like github_pat_…"
    );
    Ok(token)
}

/// The owner in `https://github.com/owner`, or in the address of a repository.
fn owner_name(text: &str) -> Result<String> {
    ensure!(text.contains('.'), "say where that is, with an address: https://github.com/{text}");
    let name = repo_name(text).or_else(|_| repo_name(&format!("{}/x", text.trim_end_matches('/'))))?;
    let (host, path) = forges::split(&name);
    ensure!(host == forges::GITHUB, "private repositories are only supported on GitHub for now");
    Ok(path.split('/').next().unwrap_or_default().to_string())
}

pub fn login(github: &GitHub, owner: &str) -> Result<u8> {
    let owner = owner_name(owner)?;
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        println!("To read {owner}'s private repositories, GitHub wants a token. Make one here:\n");
        println!("  {}\n", form(&owner));
        println!(
            "The form is filled in, so that it can only read. Choose the repositories under \"Repository access\"."
        );
        text = rpassword::prompt_password("The token (it isn't shown when you paste it): ")?;
    } else {
        std::io::stdin().read_line(&mut text)?;
    }
    let token = tidy(&text)?;
    let about = github.whose(token)?;
    print!("GitHub knows it as a token of {}", about.login);
    println!("{}", about.ends.map(|day| format!(", until {day}.")).unwrap_or_else(|| ". It has no end.".into()));
    if let Some(scopes) = about.scopes {
        println!(
            "⚠ It is one of the old kind, which may do more than read ({scopes}). One made with the form is safer."
        );
    }
    match Secrets::at(config_dir()?, true).keep(&owner, token)? {
        Kept::Keyring => println!("It is in your keyring now."),
        Kept::File(path) => {
            println!("There is no keyring here that takes it, so it is in a file only you can read: {}", path.display())
        }
    }
    println!("Go on with: tagalong add https://github.com/{owner}/…");
    Ok(0)
}

pub fn logout(owner: &str) -> Result<u8> {
    let owner = owner_name(owner)?;
    ensure!(Secrets::at(config_dir()?, true).forget(&owner)?, "there is no token for {owner}");
    println!("The token for {owner} is gone from here. To end it for good, delete it on GitHub:");
    println!("  https://github.com/settings/personal-access-tokens");
    Ok(0)
}
