//! tagalong follows repositories you choose, on GitHub and elsewhere, checks who made their packages, and hands them to
//! your distribution's package manager.

mod apps;
mod blocker;
mod brings;
mod commands;
mod completion;
mod follow;
mod forges;
mod github;
mod keys;
mod manual;
mod over;
mod package;
mod pin;
mod proof;
mod release;
mod rpm;
mod secret;
mod sign;
mod store;
#[cfg(test)]
mod tests;
mod trial;
mod words;

use std::cell::OnceCell;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Result, ensure};
use clap::{CommandFactory, Parser, Subcommand, ValueHint};
use clap_complete::engine::ArgValueCompleter;

use crate::commands::Session;
use crate::follow::Desk;
use crate::forges::Forges;
use crate::github::GitHub;
use crate::over::Notes;
use crate::package::Family;
use crate::proof::Trust;
use crate::secret::Secrets;
use crate::store::{Store, cache_dir, config_dir};

/// There are updates (the exit status of `check`).
pub const UPDATES: u8 = 10;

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
        #[arg(add = ArgValueCompleter::new(completion::addresses))]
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
        #[arg(add = ArgValueCompleter::new(completion::addresses))]
        repo: String,
        /// The fingerprint of the maintainer's key, if you know it (from their README, say), or a file with the key
        #[arg(long, value_hint = ValueHint::FilePath)]
        key: Option<String>,
        /// The account whose key signs, if it isn't the owner's
        #[arg(long, value_name = "ACCOUNT")]
        signer: Option<String>,
        /// Only this package, where a release has several (can be repeated)
        #[arg(long = "package", value_name = "NAME")]
        packages: Vec<String>,
        /// Stay with a series that still gets updates: `--series 1.9` takes 1.9.5, but not 2.0
        #[arg(long)]
        series: Option<String>,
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
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repos: Vec<String>,
        /// Download and check everything, but install nothing
        #[arg(long)]
        dry_run: bool,
        /// Wait until the newer release is there, for so many minutes at most (30 if you don't say).
        /// For your own project, after you pushed a tag
        #[arg(long, value_name = "MINUTES", num_args = 0..=1, require_equals = true, default_missing_value = "30", requires = "repos")]
        wait: Option<u64>,
    },
    /// Install what GitHub's workflows built from the newest commit, before it is released. The next release takes its
    /// place. GitHub wants you to be signed in for that: gh auth login
    Try {
        /// One that you follow: its address, or the end of it, such as owner/name
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repo: String,
        /// Another branch than the main one
        #[arg(long)]
        branch: Option<String>,
        /// Wait until it is built, for so many minutes at most (30 if you don't say). For your own project, after a push
        #[arg(long, value_name = "MINUTES", num_args = 0..=1, require_equals = true, default_missing_value = "30")]
        wait: Option<u64>,
        /// Download and check everything, but install nothing
        #[arg(long)]
        dry_run: bool,
        /// Go back to the newest release now
        #[arg(long, conflicts_with_all = ["branch", "wait"])]
        back: bool,
    },
    /// Show the versions of a repository that you could have
    Versions {
        /// One that you follow, or the address of any
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repo: String,
        /// All that are known, and not only the last ones
        #[arg(long)]
        all: bool,
        /// For programs
        #[arg(long)]
        json: bool,
    },
    /// Stay with a version, also an older one: updates pass it by until you say `unpin`
    Pin {
        /// One that you follow: its address, or the end of it, such as owner/name
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repo: String,
        /// Such as 1.9.5, or 1.9 for the newest of 1.9 and what is still to come in it. Without one, what you have now
        version: Option<String>,
        /// Only this version, even if there are more that begin like that
        #[arg(long, requires = "version")]
        only: bool,
        /// Download and check everything, but install nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Go on with the newest version
    Unpin {
        /// Its address, or the end of it: owner/name
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repo: String,
    },
    /// Show what you follow and whose key you trust for it
    List {
        /// For programs
        #[arg(long)]
        json: bool,
    },
    /// For your own project, in its folder: make a release of the commit you are at, all by itself. Waits for its checks,
    /// tags it, waits for the packages, signs and publishes them. After an interruption, the same command goes on
    Release {
        /// Such as v1.2.3
        tag: String,
        /// A file with what is new in it. Without one, your editor asks for that
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        notes: Option<PathBuf>,
        /// Say in the release's notes how to install it with tagalong, at the end or in place of <!-- tagalong -->
        #[arg(long)]
        install_notes: bool,
        /// Go on without asking
        #[arg(long)]
        yes: bool,
    },
    /// For your own project: only the end of that. Check and sign what a workflow built for a tag, and publish it
    Sign {
        /// Its address: https://github.com/owner/name
        #[arg(add = ArgValueCompleter::new(completion::addresses))]
        repo: String,
        /// Such as v1.2.3
        tag: String,
        /// Say in the release's notes how to install it with tagalong, at the end or in place of <!-- tagalong -->
        #[arg(long)]
        install_notes: bool,
        /// Publish it without asking
        #[arg(long)]
        yes: bool,
    },
    /// Print a skill for AI coding agents: how to publish packages for tagalong, and how to test them
    Skill,
    /// Stop following a repository. Its packages stay installed
    Remove {
        /// Its address, or the end of it: owner/name
        #[arg(add = ArgValueCompleter::new(completion::followed))]
        repo: String,
    },
    /// Keep a token that reads somebody's private repositories, on GitHub or another server. Only that and `try` use it
    Login {
        /// Whose repositories: https://github.com/owner, https://gitlab.com/group
        owner: String,
    },
    /// Forget that token
    Logout {
        /// The same address
        owner: String,
    },
    /// Print what a shell needs to complete tagalong's commands and what you follow. Packages bring it along
    Completions {
        /// For which one
        shell: completion::Shell,
    },
    #[command(hide = true)]
    Man,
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
    completion::answer(Cli::command);
    end_with_the_pipe();
    match run(Cli::parse().command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            complain(&e);
            ExitCode::FAILURE
        }
    }
}

/// Part of what went wrong may be in the words of a server or a package.
fn complain(e: &anyhow::Error) {
    eprintln!("tagalong: {}", words::plain_lines(&format!("{e:#}")));
}

fn ask(question: &str, otherwise: &str) -> Result<bool> {
    let somebody = std::io::stdin().is_terminal() && !cfg!(test);
    ensure!(somebody, "{question} There is nobody to ask here; {otherwise}");
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn run(command: Command) -> Result<u8> {
    match &command {
        Command::InstallChecked { files } => return Ok(u8::from(!package::install_checked(files)?)),
        Command::Skill => {
            print!("{}", include_str!("../skills/tagalong/SKILL.md"));
            return Ok(0);
        }
        Command::Completions { shell } => {
            std::io::stdout().write_all(&completion::script(*shell)?)?;
            return Ok(0);
        }
        Command::Man => {
            print!("{}", manual::page(Cli::command()));
            return Ok(0);
        }
        Command::Sign { repo, tag, yes, install_notes } => return sign::command(repo, tag, *yes, *install_notes),
        Command::Release { tag, notes, yes, install_notes } => {
            return release::command(tag, notes.as_deref(), *yes, *install_notes);
        }
        _ => {}
    }
    let secrets = Rc::new(Secrets::at(config_dir()?, true));
    let find = || -> github::Find {
        let secrets = secrets.clone();
        Box::new(move |owner| secrets.find(owner))
    };
    let forges = Forges::new(GitHub::new(find())?).with_tokens(find());
    let github = &forges.github;
    match &command {
        Command::Login { owner } => return secret::login(&forges, owner),
        Command::Logout { owner } => return secret::logout(owner),
        _ => {}
    }
    let store = Store::open()?;
    for f in store.repos.iter().filter(|f| f.private) {
        forges.private(&f.repo);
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
    let mut session = Session { desk, store, notes: Notes::at(cache.join("over.json")) };
    match command {
        Command::Look { repo, packages, json } => session.look(&repo, &packages, json),
        Command::Add { repo, key, signer, packages, series, allow_unsigned, no_install } => {
            let new = commands::New { key, signer, packages, series, allow_unsigned, no_install };
            session.add(&repo, &new)
        }
        Command::Check { notify, json } => session.check(notify, json),
        Command::Update { repos, dry_run, wait } => session.update(&repos, dry_run, wait),
        Command::Try { repo, dry_run, back: true, .. } => session.back(&repo, dry_run),
        Command::Try { repo, branch, wait, dry_run, .. } => {
            session.try_out(&repo, branch.as_deref(), wait.map(|m| Duration::from_secs(60 * m)), dry_run)
        }
        Command::Versions { repo, all, json } => session.versions(&repo, all, json),
        Command::Pin { repo, version, only, dry_run } => session.pin(&repo, version.as_deref(), only, dry_run),
        Command::Unpin { repo } => session.unpin(&repo),
        Command::List { json } => session.list(json),
        Command::Remove { repo } => session.remove(&repo),
        Command::InstallChecked { .. }
        | Command::Skill
        | Command::Completions { .. }
        | Command::Man
        | Command::Sign { .. }
        | Command::Release { .. }
        | Command::Login { .. }
        | Command::Logout { .. } => unreachable!("done above"),
    }
}
