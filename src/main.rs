//! tagalong follows GitHub repositories you choose, checks who made their packages, and hands them to
//! your distribution's package manager.

mod brings;
mod follow;
mod github;
mod package;
mod proof;
mod secret;
mod store;
#[cfg(test)]
mod tests;

use std::cell::OnceCell;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use anyhow::{Result, bail, ensure};
use clap::{Parser, Subcommand};

use crate::follow::{Ask, Checked, Desk, repo_name};
use crate::github::{GitHub, SignIn};
use crate::package::{Family, System, upstream};
use crate::proof::{Level, Trust, tidy_fingerprint};
use crate::secret::{Kept, Secrets};
use crate::store::{Followed, Store, cache_dir, config_dir};

/// There are updates (the exit status of `check`).
const UPDATES: u8 = 10;

#[derive(Parser)]
#[command(version, about = "Follows GitHub repositories and installs their signed packages", max_term_width = 100)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Say what a repository's packages would bring to this system, without following or installing it
    Look {
        /// owner/name, or the address on GitHub
        repo: String,
        /// Only this package, where a release has several (can be repeated)
        #[arg(long = "package", value_name = "NAME")]
        packages: Vec<String>,
    },
    /// Follow a repository, and install its package if it isn't there
    Add {
        /// owner/name, or the address on GitHub
        repo: String,
        /// The fingerprint of the maintainer's key, if you know it (from their README, say)
        #[arg(long)]
        key: Option<String>,
        /// The GitHub account whose key signs the tags, if it isn't the owner's
        #[arg(long, value_name = "ACCOUNT")]
        signer: Option<String>,
        /// Only this package, where a release has several (can be repeated)
        #[arg(long = "package", value_name = "NAME")]
        packages: Vec<String>,
        /// Accept releases that nobody signed. Whoever gets into the GitHub account can then install anything
        #[arg(long)]
        allow_unsigned: bool,
        /// Only follow it; don't install or update anything now
        #[arg(long)]
        no_install: bool,
    },
    /// Say which followed repositories have a newer release (exit status 10 if any has)
    Check {
        /// Also show a notification, for the timer
        #[arg(long)]
        notify: bool,
    },
    /// Check and install newer releases
    Update {
        /// Only these repositories
        repos: Vec<String>,
        /// Download and check everything, but install nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Show what you follow and whose key you trust for it
    List,
    /// Stop following a repository. Its packages stay installed
    Remove { repo: String },
    /// Keep a token from GitHub that reads somebody's private repositories. It is used for nothing else
    Login {
        /// Whose repositories: the first part of owner/name
        owner: String,
    },
    /// Forget that token
    Logout { owner: String },
    #[command(hide = true)]
    InstallChecked { files: Vec<String> },
}

fn main() -> ExitCode {
    match run(Cli::parse().command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("tagalong: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn ask(question: &str, otherwise: &str) -> Result<bool> {
    ensure!(std::io::stdin().is_terminal(), "{question} There is nobody to ask here; {otherwise}");
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

/// Four digits at a time, as gpg shows it.
fn spaced(fingerprint: &str) -> String {
    let parts: Vec<&str> =
        (0..fingerprint.len()).step_by(4).map(|i| &fingerprint[i..(i + 4).min(fingerprint.len())]).collect();
    parts.join(" ")
}

/// Prints what a package brings, or what is new in an update. Returns whether that includes something new
/// that runs as root.
fn show(desk: &Desk, p: &Checked) -> bool {
    let look = match desk.look(p) {
        Ok(look) => look,
        Err(e) => {
            println!("  ⚠ What {} brings can't be read: {e:#}", p.meta.name);
            return true;
        }
    };
    let indent = "    ";
    if let Some(new) = &look.new {
        for f in new {
            println!("{indent}{} new: {}", if f.root { "⚠" } else { "·" }, plain_line(&f.words));
        }
        if look.script_changed {
            println!("{indent}· the script that runs as root changed (tagalong look shows it)");
        }
        return new.iter().any(|f| f.root);
    }
    show_all(&look.all);
    false
}

/// Text from a package goes to the terminal, which must not take it for commands.
fn plain_line(text: &str) -> String {
    let turns = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    text.chars().map(|c| if c == '\t' { ' ' } else { c }).filter(|c| !c.is_control() && !turns(*c)).collect()
}

fn show_all(all: &brings::Brings) {
    let indent = "    ";
    for f in &all.findings {
        println!("{indent}{} {}", if f.root { "⚠" } else { "·" }, plain_line(&f.words));
    }
    if !all.findings.iter().any(|f| f.root) {
        println!("{indent}· nothing in it runs as root by itself");
    }
    for (what, names) in [("app", &all.apps), ("command", &all.commands)] {
        let (some, more) =
            (names.iter().take(6).map(|n| plain_line(n)).collect::<Vec<_>>().join(", "), names.len().saturating_sub(6));
        match names.len() {
            0 => {}
            1 => println!("{indent}· {what}: {some}"),
            _ if more > 0 => println!("{indent}· {what}s: {some} and {more} more"),
            _ => println!("{indent}· {what}s: {some}"),
        }
    }
}

/// The keys you trust for the owner of this repository.
fn known_keys(store: &Store, repo: &str) -> Vec<String> {
    let mut ids: Vec<&str> =
        store.trusted(repo.split('/').next().unwrap_or_default()).iter().map(|(_, k)| *k).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().filter_map(|id| store.key(id).ok()).collect()
}

fn install(packages: &[Checked], downloads: &std::path::Path) -> Result<bool> {
    let files: Vec<_> = packages.iter().map(|p| (p.sha256.clone(), p.path.clone())).collect();
    let done = package::hand_over(&files)?;
    if done {
        follow::clean(downloads);
        let here = std::env::current_exe().unwrap_or_default();
        if packages.iter().any(|p| p.meta.name == "tagalong") && !here.starts_with("/usr/bin") {
            println!("tagalong is in /usr/bin now. This was another one, which isn't updated: {}", here.display());
            println!("If `just install` put it there, remove it with: cargo uninstall tagalong");
        }
    }
    Ok(done)
}

fn tell(title: &str, text: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["--app-name=tagalong", "--icon=system-software-update", "--hint=boolean:suppress-sound:true"])
        .args([title, text])
        .status();
}

/// The owner in `owner`, `owner/name` or an address.
fn owner_name(text: &str) -> Result<String> {
    let whole = if text.contains('/') { text.to_string() } else { format!("{text}/x") };
    Ok(repo_name(&whole)?.split('/').next().unwrap_or_default().to_string())
}

fn login(github: &GitHub, owner: &str) -> Result<u8> {
    let owner = owner_name(owner)?;
    let mut text = String::new();
    if std::io::stdin().is_terminal() {
        println!("To read {owner}'s private repositories, GitHub wants a token. Make one here:\n");
        println!("  {}\n", secret::form(&owner));
        println!(
            "The form is filled in, so that it can only read. Choose the repositories under \"Repository access\"."
        );
        text = rpassword::prompt_password("The token (it isn't shown when you paste it): ")?;
    } else {
        std::io::stdin().read_line(&mut text)?;
    }
    let token = secret::tidy(&text)?;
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
    println!("Go on with: tagalong add {owner}/…");
    Ok(0)
}

fn logout(owner: &str) -> Result<u8> {
    let owner = owner_name(owner)?;
    ensure!(Secrets::at(config_dir()?, true).forget(&owner)?, "there is no token for {owner}");
    println!("The token for {owner} is gone from here. To end it for good, delete it on GitHub:");
    println!("  https://github.com/settings/personal-access-tokens");
    Ok(0)
}

fn run(command: Command) -> Result<u8> {
    if let Command::InstallChecked { files } = &command {
        return Ok(u8::from(!package::install_checked(files)?));
    }
    let mut store = Store::open()?;
    let secrets = Secrets::at(config_dir()?, true);
    let github = GitHub::new(Box::new(move |owner| secrets.find(owner)))?;
    match &command {
        Command::Login { owner } => return login(&github, owner),
        Command::Logout { owner } => return logout(owner),
        _ => {}
    }
    for f in store.repos.iter().filter(|f| f.private) {
        github.private(&f.repo);
    }
    let family = Family::detect()?;
    let cache = cache_dir()?;
    let desk = Desk {
        forge: &github,
        family,
        system: &family,
        machine: std::env::consts::ARCH,
        downloads: cache.join("files"),
        fetch_trust: Box::new(|| Trust::fetch(&github, &cache.join("trust"))),
        trust: OnceCell::new(),
    };
    match command {
        Command::InstallChecked { .. } | Command::Login { .. } | Command::Logout { .. } => {
            unreachable!("handled above")
        }
        Command::Look { repo, packages } => {
            let offer = {
                let name = repo_name(&repo)?;
                let known = known_keys(&store, &name);
                desk.offer(&name, &Ask { packages: &packages, known: &known, ..Ask::default() })?
            };
            println!("{} {}", offer.repo.full_name, offer.tag);
            for p in &offer.packages {
                println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
                let brings = brings::Brings::of(&desk.system.contents(&p.path)?);
                show_all(&brings);
                if !brings.script.is_empty() {
                    println!("    The script:");
                    for line in brings.script.lines() {
                        println!("    │ {}", plain_line(line));
                    }
                }
            }
            if !offer.unsigned.is_empty() {
                println!("  ⚠ Not signed: {}", offer.unsigned);
            }
            Ok(0)
        }
        Command::Add { repo, key, signer, packages, allow_unsigned, no_install } => {
            let name = repo_name(&repo)?;
            let key = key.as_deref().map(tidy_fingerprint).transpose()?;
            let known = known_keys(&store, &name);
            let ask_for = Ask { signer: signer.as_deref(), key: key.as_deref(), packages: &packages, known: &known };
            let offer = desk.offer(&name, &ask_for)?;
            println!("{} {}", offer.repo.full_name, offer.tag);
            for p in &offer.packages {
                println!("  {} {}: {}", p.meta.name, p.meta.version, p.level.words());
                show(&desk, p);
            }
            let before = store.get(&offer.repo.full_name).and_then(|f| f.key.clone());
            match &offer.signer {
                Some(by) => {
                    println!("  key {}\n      {}", spaced(&by.fingerprint), by.name);
                    let known = before.as_deref() == Some(by.fingerprint.as_str());
                    // Whose repository it is counts, and not who signed: anybody can copy a signed tag into theirs.
                    let trusted = store.trusted(&offer.repo.owner.login);
                    let same: Vec<&str> =
                        trusted.iter().filter(|(_, k)| *k == by.fingerprint).map(|(repo, _)| *repo).collect();
                    if let Some(old) = before.filter(|_| !known) {
                        println!("  ⚠ Until now you trusted another key for it: {}", spaced(&old));
                    } else if !known && !same.is_empty() {
                        println!("  You trust this key already, for {}.", same.join(" and "));
                    } else if !known && !trusted.is_empty() {
                        println!("  ⚠ For {} you trust another key.", trusted[0].0);
                    }
                    if key.is_none() && !known && same.is_empty() {
                        println!(
                            "  GitHub says this key is the maintainer's. Compare it with their website if you can."
                        );
                        if !ask("Trust this key for this repository from now on?", "give the key with --key")? {
                            return Ok(1);
                        }
                    }
                }
                None if key.is_some() => bail!("it can't be checked with that key: {}", offer.unsigned),
                None if before.is_some() => {
                    bail!("{}, but you trust a key for it. Remove it first if that's right", offer.unsigned)
                }
                None if !allow_unsigned => bail!(
                    "{}. Whoever gets into the GitHub account could replace it. To accept that for this repository: --allow-unsigned",
                    offer.unsigned
                ),
                None => println!("  ⚠ Not signed: {}", offer.unsigned),
            }
            let followed = Followed {
                repo: offer.repo.full_name.clone(),
                id: offer.repo.id,
                private: offer.repo.private,
                packages: offer.packages.iter().map(|p| p.meta.name.clone()).collect(),
                key: offer.signer.as_ref().map(|s| s.fingerprint.clone()),
                signed_by: offer.signer.as_ref().map(|s| s.name.clone()),
                proof: if offer.signer.is_some() { offer.level() } else { Level::Checksum },
            };
            store.put(followed, offer.signer.as_ref().map(|s| s.armored.as_str()))?;
            println!("Following {}.", offer.repo.full_name);
            let new = desk.only_newer(offer.packages, &offer.tag)?;
            if new.is_empty() || no_install {
                return Ok(0);
            }
            Ok(u8::from(!install(&new, &desk.downloads)?))
        }
        Command::Check { notify } => {
            let (mut found, mut failed, mut turned_away) = (Vec::new(), false, Vec::new());
            for f in &store.repos {
                match desk.newer(f) {
                    Ok(None) => {}
                    Ok(Some((new, have))) => {
                        println!("{} {} -> {new}", f.repo, upstream(&have));
                        found.push(format!("{} {new}", f.repo.split('/').nth(1).unwrap_or(&f.repo)));
                    }
                    Err(e) => {
                        eprintln!("tagalong: {}: {e:#}", f.repo);
                        failed = true;
                        if let Some(why) = e.downcast_ref::<SignIn>().map(SignIn::to_string) {
                            turned_away.push(why);
                        }
                    }
                }
            }
            if notify && !found.is_empty() {
                tell("New releases", &format!("{}\nInstall with: tagalong update", found.join(", ")));
            }
            turned_away.dedup();
            if notify && !turned_away.is_empty() {
                // otherwise there would just be no updates any more
                tell("Private repositories can't be checked", &turned_away.join("\n"));
            }
            if store.repos.is_empty() {
                println!("You follow nothing yet: tagalong add owner/name");
            } else if found.is_empty() && !failed {
                println!("Everything you follow is up to date.");
            }
            Ok(if failed {
                1
            } else if found.is_empty() {
                0
            } else {
                UPDATES
            })
        }
        Command::Update { repos, dry_run } => {
            let names = repos.iter().map(|r| repo_name(r)).collect::<Result<Vec<_>>>()?;
            for n in &names {
                ensure!(store.get(n).is_some(), "you don't follow {n}");
            }
            let (mut all, mut failed) = (Vec::new(), false);
            for f in
                store.repos.iter().filter(|f| names.is_empty() || names.iter().any(|n| n.eq_ignore_ascii_case(&f.repo)))
            {
                let one = || -> Result<Vec<Checked>> {
                    if desk.newer(f)?.is_none() {
                        return Ok(Vec::new());
                    }
                    let keys = f.key.as_deref().map(|k| store.key(k)).transpose()?.unwrap_or_default();
                    let new = desk.update(f, &keys)?;
                    let mut more = false;
                    for p in &new {
                        println!("{} {}: {}", p.meta.name, p.meta.version, p.level.words());
                        more |= show(&desk, p);
                    }
                    if more && !dry_run {
                        let question = format!("{} wants more than before. Install it anyway?", f.repo);
                        ensure!(ask(&question, "run tagalong update yourself")?, "you didn't want what's new in it");
                    }
                    Ok(new)
                };
                match one() {
                    Ok(new) => all.extend(new),
                    Err(e) => {
                        eprintln!("tagalong: {} is left as it is: {e:#}", f.repo);
                        failed = true;
                    }
                }
            }
            if all.is_empty() {
                if !failed {
                    println!("Everything you follow is up to date.");
                }
            } else if dry_run {
                println!("Checked, not installed.");
            } else if !install(&all, &desk.downloads)? {
                failed = true;
            }
            Ok(u8::from(failed))
        }
        Command::List => {
            if store.repos.is_empty() {
                println!("You follow nothing yet: tagalong add owner/name");
            }
            for f in &store.repos {
                println!("{}{}", f.repo, if f.private { " (private)" } else { "" });
                for p in &f.packages {
                    println!("  {p} {}", family.installed(p)?.unwrap_or_else(|| "(not installed)".into()));
                }
                match (&f.key, &f.signed_by) {
                    (Some(key), by) => {
                        println!("  {}\n  {} {}", f.proof.words(), spaced(key), by.as_deref().unwrap_or(""))
                    }
                    _ => println!("  ⚠ not signed, you allowed that"),
                }
            }
            Ok(0)
        }
        Command::Remove { repo } => {
            let name = repo_name(&repo)?;
            ensure!(store.remove(&name)?, "you don't follow {name}");
            println!("{name} isn't followed any more. Its packages are still installed.");
            Ok(0)
        }
    }
}
