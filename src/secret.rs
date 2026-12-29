//! The tokens for private repositories, one for each owner: in the desktop's keyring, or on a system without
//! one in a file that only you can read.

use std::io::{IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};

use crate::follow::repo_name;
use crate::forges::{self, Forges, Kind};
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
        // on another server than GitHub, it is that and a name: gitlab.com/jo
        self.dir.join(owner.to_lowercase().replace(['/', ':'], "_"))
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

/// What to do to get a token that can do only what is needed. GitHub and GitLab fill in their form from the address.
pub fn how(kind: Kind, host: &str, owner: &str) -> String {
    match kind {
        Kind::GitHub => {
            let name: String = format!("tagalong-{owner}").chars().take(40).collect();
            format!(
                "To read {owner}'s private repositories, GitHub wants a token. Make one here:\n\n  \
                 https://github.com/settings/personal-access-tokens/new?name={name}&description=Reads+releases+for+\
                 tagalong&target_name={owner}&expires_in=365&contents=read&attestations=read&actions=read\n\n\
                 The form is filled in, so that it can only read. Choose the repositories under \"Repository access\"."
            )
        }
        Kind::GitLab => format!(
            "To read {owner}'s private projects, {host} wants a token. Make one here:\n\n  \
             https://{host}/-/user_settings/personal_access_tokens?name=tagalong&description=Reads+releases&\
             scopes=read_api\n\n\
             The form is filled in, so that it can only read, but it can read everything that you can. If a project\n\
             is yours, one from its own settings (Access tokens, with read_api, as a Reporter) reads only that."
        ),
        Kind::Forgejo => format!(
            "To read {owner}'s private repositories, {host} wants a token. Make one here:\n\n  \
             https://{host}/user/settings/applications\n\n\
             Under its permissions, choose \"Read\" for \"repository\" and nothing else. Newer servers let you choose\n\
             the repositories, too."
        ),
    }
}

pub fn tidy(text: &str) -> Result<&str> {
    let token = text.trim();
    ensure!(!token.is_empty(), "no token was given");
    ensure!(
        token.len() < 1000 && token.chars().all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c)),
        "that isn't a token; one looks like github_pat_…, glpat-… or 40 digits and letters"
    );
    Ok(token)
}

/// The server, and the owner there, in `https://github.com/owner` or in the address of a repository.
pub fn owner_name(text: &str) -> Result<(String, String)> {
    ensure!(text.contains('.'), "say where that is, with an address: https://github.com/{text}");
    let name = repo_name(text).or_else(|_| repo_name(&format!("{}/x", text.trim_end_matches('/'))))?;
    let (host, path) = forges::split(&name);
    Ok((host.into(), path.split('/').next().unwrap_or_default().into()))
}

/// What a token is kept under.
fn key(host: &str, owner: &str) -> String {
    if host == forges::GITHUB { owner.into() } else { format!("{host}/{owner}") }
}

pub fn login(forges: &Forges, owner: &str) -> Result<u8> {
    let (host, owner) = owner_name(owner)?;
    let kind = forges.kind(&host)?;
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        println!("{}", how(kind, &host, &owner));
        text = rpassword::prompt_password("The token (it isn't shown when you paste it): ")?;
    } else {
        std::io::stdin().read_line(&mut text)?;
    }
    let token = tidy(&text)?;
    let about = if kind == Kind::GitHub { forges.github.whose(token)? } else { forges.whose(&host, token)? };
    let server = if kind == Kind::GitHub { "GitHub" } else { &host };
    match about.login.as_str() {
        "" => print!("{server} accepts it"), // it may not say whose it is
        login => print!("{server} knows it as a token of {login}"),
    }
    match about.ends {
        Some(day) => println!(", until {day}."),
        None if kind == Kind::Forgejo => println!("."), // which doesn't have that
        None => println!(". It has no end."),
    }
    if let Some(scopes) = about.scopes {
        println!("⚠ It may do more than read ({scopes}). One made with that form is safer.");
    }
    match Secrets::at(config_dir()?, true).keep(&key(&host, &owner), token)? {
        Kept::Keyring => println!("It is in your keyring now."),
        Kept::File(path) => {
            println!("There is no keyring here that takes it, so it is in a file only you can read: {}", path.display())
        }
    }
    println!("Go on with: tagalong add https://{host}/{owner}/…");
    Ok(0)
}

pub fn logout(owner: &str) -> Result<u8> {
    let (host, owner) = owner_name(owner)?;
    ensure!(Secrets::at(config_dir()?, true).forget(&key(&host, &owner))?, "there is no token for {owner} on {host}");
    println!("The token for {owner} is gone from here. To end it for good, delete it on {host}, in your settings.");
    Ok(0)
}
