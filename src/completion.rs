//! What a shell offers when you press Tab. The shell runs tagalong to find out, so it knows what you follow.

use std::ffi::OsStr;
use std::io::Write;

use anyhow::Result;
use clap_complete::CompleteEnv;
use clap_complete::engine::CompletionCandidate;
use clap_complete::env::{Bash, EnvCompleter, Fish, Shells, Zsh};

use crate::store::Store;

/// The shell sets this when it asks. It isn't the usual COMPLETE, which might mean something to other programs.
const ASKS: &str = "TAGALONG_COMPLETE";
const SHELLS: Shells<'static> = Shells(&[&Bash, &Fish, &Zsh]);

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Shell {
    Fish,
    Bash,
    Zsh,
}

/// Answers the shell and ends, if it was the shell that asked.
pub fn answer(program: fn() -> clap::Command) {
    CompleteEnv::with_factory(program).var(ASKS).shells(SHELLS).complete();
}

/// What the shell has to know, so that it asks.
pub fn script(shell: Shell) -> Result<Vec<u8>> {
    let (name, mut out) = ("tagalong", Vec::new());
    let shell: &dyn EnvCompleter = match shell {
        Shell::Fish => &Fish,
        Shell::Bash => &Bash,
        Shell::Zsh => &Zsh,
    };
    shell.write_registration(ASKS, name, name, name, &mut out)?;
    if shell.name() == "zsh" {
        // zsh runs the file for the first Tab, which has to be answered as well
        writeln!(out, "[ \"$funcstack[1]\" = _{name} ] && _clap_dynamic_completer_{name} \"$@\"")?;
    }
    Ok(out)
}

/// What you follow, in the shortest way to say it that begins like this.
pub fn followed(begins: &OsStr) -> Vec<CompletionCandidate> {
    let repos = Store::open().map(|s| s.repos).unwrap_or_default();
    offer(&repos.iter().map(|f| f.repo.as_str()).collect::<Vec<_>>(), &begins.to_string_lossy())
}

/// The same as addresses, where a command wants one.
pub fn addresses(begins: &OsStr) -> Vec<CompletionCandidate> {
    let begins = begins.to_string_lossy();
    let repos = Store::open().map(|s| s.repos).unwrap_or_default();
    let all = repos.iter().map(|f| format!("https://{}", f.repo));
    all.filter(|a| a.starts_with(begins.as_ref())).map(CompletionCandidate::new).collect()
}

pub fn offer(repos: &[&str], begins: &str) -> Vec<CompletionCandidate> {
    let begins = begins.to_lowercase();
    let mut out = Vec::new();
    for repo in repos {
        // name, owner/name, and with the server. If that is somebody else's name too, it takes a longer one
        let starts = repo.rmatch_indices('/').map(|(at, _)| at + 1).chain([0]);
        let ends = starts.map(|at| &repo[at..]).skip_while(|end| !end.to_lowercase().starts_with(&begins));
        let same = |end: &str| repos.iter().filter(|r| format!("/{r}").ends_with(&format!("/{end}"))).count();
        let short = ends.map(str::to_string).find(|end| same(end) == 1);
        let address = Some(format!("https://{repo}")).filter(|a| a.starts_with(&begins));
        out.extend(short.or(address).map(|it| CompletionCandidate::new(it).help(Some(repo.to_string().into()))));
    }
    out
}
