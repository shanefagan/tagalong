//! tagalong follows repositories you choose, on GitHub and elsewhere, checks who made their packages, and hands them to
//! your distribution's package manager.

mod blocker;
mod brings;
mod follow;
mod forges;
mod github;
mod package;
mod proof;
mod secret;
mod sign;
mod store;
#[cfg(test)]
mod tests;

use std::cell::OnceCell;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};

use serde_json::json;

use crate::follow::{Ask, Checked, Desk, repo_name};
use crate::forges::Forges;
use crate::github::{Building, GitHub, SignIn};
use crate::package::{Family, System, upstream};
use crate::proof::{Level, Trust, key_in, tidy_fingerprint};
use crate::secret::{Kept, Secrets};
use crate::store::{Followed, Store, cache_dir, config_dir};

/// There are updates (the exit status of `check`).
const UPDATES: u8 = 10;

#[derive(Parser)]
#[command(
    version,
    about = "Follows repositories on GitHub and elsewhere, and installs their signed packages",
    max_term_width = 100
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Say what a repository's packages would bring to this system, without following or installing it
    Look {
        /// Its address: https://github.com/owner/name, https://gitlab.com/group/project …
        repo: String,
        /// Only this package, where a release has several (can be repeated)
        #[arg(long = "package", value_name = "NAME")]
        packages: Vec<String>,
        /// For programs
        #[arg(long)]
        json: bool,
    },
    /// Follow a repository, and install its package if it isn't there
    Add {
        /// Its address: https://github.com/owner/name, https://gitlab.com/group/project …
        repo: String,
        /// The fingerprint of the maintainer's key, if you know it (from their README, say), or a file with the key
        #[arg(long)]
        key: Option<String>,
        /// The account whose key signs, if it isn't the owner's
        #[arg(long, value_name = "ACCOUNT")]
        signer: Option<String>,
        /// Only this package, where a release has several (can be repeated)
        #[arg(long = "package", value_name = "NAME")]
        packages: Vec<String>,
        /// Accept releases that nobody signed. Whoever gets into the maintainer's account can then install anything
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
        /// For programs
        #[arg(long, conflicts_with = "notify")]
        json: bool,
    },
    /// Check and install newer releases
    Update {
        /// Only these: their addresses, or the ends of them, such as owner/name
        repos: Vec<String>,
        /// Download and check everything, but install nothing
        #[arg(long)]
        dry_run: bool,
        /// Wait until the newer release is there, for so many minutes at most (30 if you don't say).
        /// For your own project, after you pushed a tag
        #[arg(long, value_name = "MINUTES", num_args = 0..=1, require_equals = true, default_missing_value = "30", requires = "repos")]
        wait: Option<u64>,
    },
    /// Show what you follow and whose key you trust for it
    List {
        /// For programs
        #[arg(long)]
        json: bool,
    },
    /// For your own project: sign the files of a release that a workflow built and left as a draft, and publish it
    Sign {
        /// Its address: https://github.com/owner/name
        repo: String,
        /// Such as v1.2.3
        tag: String,
        /// Publish it without asking
        #[arg(long)]
        yes: bool,
    },
    /// Print a skill for AI coding agents: how to publish packages for tagalong, and how to test them
    Skill,
    /// Stop following a repository. Its packages stay installed
    Remove {
        /// Its address, or the end of it: owner/name
        repo: String,
    },
    /// Keep a token from GitHub that reads somebody's private repositories. It is used for nothing else
    Login {
        /// Whose repositories: https://github.com/owner
        owner: String,
    },
    /// Forget that token
    Logout {
        /// The same address
        owner: String,
    },
    #[command(hide = true)]
    InstallChecked { files: Vec<String> },
}

/// `tagalong list | head` closes the pipe early. That is no error, and nothing to report as one.
fn end_with_the_pipe() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let text = panic.payload().downcast_ref::<String>().map_or("", String::as_str);
        if text.starts_with("failed printing to stdout") && text.contains("Broken pipe") {
            std::process::exit(141); // as other programs, which are ended by SIGPIPE
        }
        usual(panic);
    }));
}

fn main() -> ExitCode {
    end_with_the_pipe();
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
    let mut ids: Vec<&str> = store.trusted(&forges::owner(repo)).iter().map(|(_, k)| *k).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().filter_map(|id| store.key(id).ok()).collect()
}

fn install(packages: &[Checked], desk: &Desk, new: bool) -> Result<bool> {
    let files: Vec<_> = packages.iter().map(|p| (p.sha256.clone(), p.path.clone())).collect();
    let done = package::hand_over(&files)?;
    if done {
        if blocker::is_here() {
            let contents = packages.iter().filter_map(|p| desk.system.contents(&p.path).ok());
            let apps: Vec<String> = contents.flat_map(|c| brings::Brings::of(&c).app_ids).collect();
            blocker::tell(&apps, new);
        }
        follow::clean(&desk.downloads);
        let here = std::env::current_exe().unwrap_or_default();
        if packages.iter().any(|p| p.meta.name == "tagalong") && !here.starts_with("/usr/bin") {
            println!("tagalong is in /usr/bin now. This was another one, which isn't updated: {}", here.display());
            println!("If `just install` put it there, remove it with: cargo uninstall tagalong");
        }
    }
    Ok(done)
}

/// What `look` finds, for programs.
fn look_json(offer: &follow::Offer, desk: &Desk) -> Result<String> {
    let mut packages = Vec::new();
    for p in &offer.packages {
        let brings = brings::Brings::of(&desk.system.contents(&p.path)?);
        let words = |root: bool| -> Vec<&str> {
            brings.findings.iter().filter(|f| f.root == root).map(|f| f.words.as_str()).collect()
        };
        packages.push(json!({
            "name": p.meta.name, "version": p.meta.version, "sha256": p.sha256, "proof": p.level,
            "as_root": words(true), "in_your_session": words(false), "apps": brings.apps,
            "commands": brings.commands, "script": brings.script,
        }));
    }
    let signer = offer.signer.as_ref().map(|s| json!({"fingerprint": s.fingerprint, "name": s.name}));
    let out = json!({
        "repo": offer.repo.full_name, "tag": offer.tag, "signer": signer, "why_unsigned": offer.unsigned,
        "packages": packages,
    });
    Ok(serde_json::to_string_pretty(&out)?)
}

/// Waits until a repository has a newer release, and says meanwhile what is happening. If there is one already, but
/// a workflow runs for an even newer tag, it waits for that.
fn wait_for(desk: &Desk, f: &Followed, most: Duration) -> Result<()> {
    let start = Instant::now();
    let have = f.packages.iter().find_map(|p| desk.system.installed(p).ok().flatten()).unwrap_or_default();
    ensure!(
        !have.is_empty(),
        "nothing of {0} is installed, so there is nothing to update: tagalong add https://{0}",
        f.repo
    );
    let first = desk.newer(f)?.map(|(new, _)| new);
    let than = first.as_deref().unwrap_or(upstream(&have)).to_string();
    let newer = |tag: &str| desk.system.newer(package::tag_version(tag), &than).unwrap_or(false);
    let (mut said, mut failed, mut next, mut quiet) = (String::new(), None, Instant::now(), false);
    loop {
        // GitHub counts this question, so it is asked less often than whether there is a release
        if Instant::now() >= next {
            next = Instant::now() + Duration::from_secs(60);
            // right after a push, it may not know the new tag yet
            let soon = Instant::now() + Duration::from_secs(15);
            let building = desk.forge.building(&f.repo, &newer).unwrap_or_else(|e| {
                eprintln!("tagalong: what runs for {} can't be seen: {e:#}", f.repo);
                Building::Unknown
            });
            let now = match building {
                Building::Failed(tag, page) if failed.as_ref() == Some(&page) => {
                    bail!("there won't be a release of {} {tag}, because a workflow failed: {page}", f.repo)
                }
                Building::Failed(tag, page) => {
                    (failed, next) = (Some(page), soon);
                    format!("{} {tag}: a workflow failed. Looking whether there is a newer tag", f.repo)
                }
                Building::Running(tag, name) => format!("{} {tag}: {name} is running", f.repo),
                Building::Done(tag) => format!(
                    "{0} {tag}: it's built, and not published yet. If it waits for your signature: tagalong sign \
                     https://{0} {tag}",
                    f.repo
                ),
                Building::Unknown if first.is_some() => return Ok(()),
                Building::Nothing if first.is_some() && quiet => return Ok(()),
                Building::Nothing if first.is_some() => {
                    (quiet, next) = (true, soon);
                    format!("{} {than} is there. Looking whether a newer one is on its way", f.repo)
                }
                Building::Nothing if start.elapsed() > Duration::from_secs(180) => {
                    bail!("{} has nothing newer than {than}, and nothing runs for a newer tag", f.repo)
                }
                Building::Unknown | Building::Nothing => format!("{}: waiting for something newer than {than}", f.repo),
            };
            if now != said {
                println!("{now}");
                said = now;
            }
        }
        ensure!(start.elapsed() < most, "{} still has no newer release after {} minutes", f.repo, most.as_secs() / 60);
        std::thread::sleep(Duration::from_secs(5));
        if desk.newer(f)?.is_some_and(|(new, _)| first.as_ref() != Some(&new)) {
            return Ok(());
        }
    }
}

fn tell(title: &str, text: &str) {
    let _ = std::process::Command::new("notify-send")
        .args(["--app-name=tagalong", "--icon=system-software-update", "--hint=boolean:suppress-sound:true"])
        .args([title, text])
        .status();
}

/// The owner in `https://github.com/owner`, or in the address of a repository.
fn owner_name(text: &str) -> Result<String> {
    ensure!(text.contains('.'), "say where that is, with an address: https://github.com/{text}");
    let name = repo_name(text).or_else(|_| repo_name(&format!("{}/x", text.trim_end_matches('/'))))?;
    let (host, path) = forges::split(&name);
    ensure!(host == forges::GITHUB, "private repositories are only supported on GitHub for now");
    Ok(path.split('/').next().unwrap_or_default().to_string())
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
    println!("Go on with: tagalong add https://github.com/{owner}/…");
    Ok(0)
}

fn sign(repo: &str, tag: &str, yes: bool) -> Result<u8> {
    let name = repo_name(repo)?;
    // gh is signed in here, and its token isn't counted together with everybody else's questions
    let forges = Forges::new(GitHub::with_token(sign::token())?);
    let (cache, trust) = (cache_dir()?, OnceCell::new());
    let prove = |repo: &github::Repo, signed: &proof::TagCheck, file: &str, sha256: &str| {
        if trust.get().is_none() {
            let _ = trust.set(Trust::fetch(&forges.github, &cache.join("trust"))?);
        }
        proof::check_file(&forges, repo, tag, signed, file, sha256, trust.get().expect("just set"))
    };
    let (gh, gpg) = ("gh".into(), "gpg".into());
    let bench =
        sign::Bench { forge: &forges, gh, gpg, keys: None, prove: Box::new(prove), pause: Duration::from_secs(15) };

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
    let forges = Forges::new(GitHub::new(Box::new(move |owner| secrets.find(owner)))?);
    let github = &forges.github;
    match &command {
        Command::Skill => {
            print!("{}", include_str!("../skills/tagalong/SKILL.md"));
            return Ok(0);
        }
        Command::Sign { repo, tag, yes } => return sign(repo, tag, *yes),
        Command::Login { owner } => return login(github, owner),
        Command::Logout { owner } => return logout(owner),
        _ => {}
    }
    for f in store.repos.iter().filter(|f| f.private) {
        github.private(forges::split(&f.repo).1);
    }
    let family = Family::detect()?;
    let cache = cache_dir()?;
    let desk = Desk {
        forge: &forges,
        family,
        system: &family,
        machine: std::env::consts::ARCH,
        downloads: cache.join("files"),
        fetch_trust: Box::new(|| Trust::fetch(github, &cache.join("trust"))),
        trust: OnceCell::new(),
    };
    match command {
        Command::InstallChecked { .. }
        | Command::Sign { .. }
        | Command::Login { .. }
        | Command::Logout { .. }
        | Command::Skill => {
            unreachable!("handled above")
        }
        Command::Look { repo, packages, json } => {
            let offer = {
                let name = repo_name(&repo)?;
                let known = known_keys(&store, &name);
                desk.offer(&name, &Ask { packages: &packages, known: &known, ..Ask::default() })?
            };
            if json {
                println!("{}", look_json(&offer, &desk)?);
                return Ok(0);
            }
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
            let mut known = known_keys(&store, &name);
            let key = match key {
                Some(file) if std::path::Path::new(&file).is_file() => {
                    let found = key_in(&std::fs::read_to_string(&file)?).with_context(|| file.clone())?;
                    known.push(found.armored);
                    Some(found.fingerprint)
                }
                other => other.as_deref().map(tidy_fingerprint).transpose()?,
            };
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
                            "  {} says this key is the maintainer's. Compare it with their website if you can.",
                            desk.forge.name(&offer.repo.full_name)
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
                    "{}. Whoever gets into the maintainer's account could replace it. To accept that for this repository: --allow-unsigned",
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
            Ok(u8::from(!install(&new, &desk, true)?))
        }
        Command::Check { notify, json } => {
            let (mut found, mut failed, mut turned_away) = (Vec::new(), false, Vec::new());
            let mut rows = Vec::new();
            for f in &store.repos {
                match desk.newer(f) {
                    Ok(None) => {}
                    Ok(Some((new, have))) => {
                        if !json {
                            println!("{} {} -> {new}", f.repo, upstream(&have));
                        }
                        rows.push(json!({"repo": f.repo, "installed": upstream(&have), "newest": new}));
                        found.push(format!("{} {new}", f.repo.rsplit('/').next().unwrap_or(&f.repo)));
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
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else if store.repos.is_empty() {
                println!("You follow nothing yet: tagalong add https://github.com/owner/name");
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
        Command::Update { repos, dry_run, wait } => {
            let named = repos.iter().map(|r| store.find(r)).collect::<Result<Vec<_>>>()?;
            if let Some(minutes) = wait {
                for f in &named {
                    wait_for(&desk, f, Duration::from_secs(60 * minutes))?;
                }
            }
            let names: Vec<String> = named.iter().map(|f| f.repo.clone()).collect();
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
            } else if !install(&all, &desk, false)? {
                failed = true;
            }
            Ok(u8::from(failed))
        }
        Command::List { json: true } => {
            let mut rows = Vec::new();
            for f in &store.repos {
                let mut packages = Vec::new();
                for p in &f.packages {
                    packages.push(json!({"name": p, "installed": family.installed(p)?}));
                }
                rows.push(json!({"repo": f.repo, "private": f.private, "packages": packages, "key": f.key,
                                 "signed_by": f.signed_by, "proof": f.proof}));
            }
            println!("{}", serde_json::to_string_pretty(&rows)?);
            Ok(0)
        }
        Command::List { json: false } => {
            if store.repos.is_empty() {
                println!("You follow nothing yet: tagalong add https://github.com/owner/name");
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
            let name = store.find(&repo)?.repo.clone();
            store.remove(&name)?;
            println!("{name} isn't followed any more. Its packages are still installed.");
            Ok(0)
        }
    }
}
