//! The man page: what `--help` says about each command, and what doesn't fit in there.

use clap::{Arg, Command};

const DESCRIPTION: &str = "\
tagalong follows repositories that you choose, on GitHub, GitLab, Codeberg and other Forgejo servers. It checks who \
made their packages, says what these bring that acts by itself or runs as root, and hands them to your distribution's \
package manager.

The first time you follow a repository, you decide whether you trust the key that signs its releases. From then on, \
only what is signed with this key is installed, and nothing that proves less than before.

A repository that you follow can be given by its address or by the end of it: github.com/owner/name, owner/name, or \
name.";

/// Headings with entries: a term, and what it means.
const MORE: [(&str, &[(&str, &str)]); 4] = [
    (
        "EXIT STATUS",
        &[
            ("0", "All went well."),
            ("1", "Something went wrong, or was refused."),
            ("2", "The command isn't one that tagalong knows."),
            ("10", "From tagalong check: there are updates."),
        ],
    ),
    (
        "ENVIRONMENT",
        &[
            (
                "GITHUB_TOKEN, GH_TOKEN",
                "A token for GitHub's API. Without one, GitHub answers 60 questions an hour, and nothing about private \
             repositories. tagalong login keeps one that is only used for those, and for tagalong try.",
            ),
            ("XDG_CONFIG_HOME, XDG_CACHE_HOME", "Where the files are, if not in ~/.config and ~/.cache."),
        ],
    ),
    (
        "FILES",
        &[
            ("~/.config/tagalong/repos.toml", "What you follow, and which key you trust for it."),
            ("~/.config/tagalong/keys", "The keys themselves."),
            (
                "~/.config/tagalong/tokens",
                "Tokens from tagalong login, if there is no keyring. Only you can read them.",
            ),
            ("~/.cache/tagalong", "Packages while they are checked. It can be deleted."),
        ],
    ),
    (
        "EXAMPLES",
        &[
            ("tagalong look https://github.com/shanefagan/blocker", "See what a repository would bring, first."),
            ("tagalong add https://github.com/shanefagan/blocker", "Follow it, and install its package."),
            ("tagalong update", "Install what is new."),
            ("tagalong pin blocker 0.42.0", "Go back to this version, and stay with it until tagalong unpin blocker."),
            ("tagalong try blocker --wait", "Install what is built from the commit that was just pushed."),
            ("systemctl --user enable --now tagalong.timer", "Look for updates once a day, with a notification."),
        ],
    ),
];

pub fn page(mut program: Command) -> String {
    program.build();
    let version = program.get_version().unwrap_or_default().to_string();
    let about = program.get_about().map(ToString::to_string).unwrap_or_default();
    let mut out = format!(".TH TAGALONG 1 \"\" \"tagalong {version}\" \"User Commands\"\n.nh\n.ad l\n.SH NAME\n");
    out += &format!("tagalong \\- {}\n", text(&about.replacen('F', "f", 1)));
    out += ".SH SYNOPSIS\n\\fBtagalong\\fR \\fICOMMAND\\fR [\\fIOPTIONS\\fR]\n.SH DESCRIPTION\n";
    out += &format!("{}\n.SH COMMANDS\n", paragraphs(DESCRIPTION));
    for command in program.get_subcommands_mut().filter(|c| !c.is_hide_set() && c.get_name() != "help") {
        let usage = command.render_usage().to_string();
        out += &format!(".SS {}\n", text(usage.trim_start_matches("Usage: ")));
        let about = command.get_long_about().or(command.get_about()).map(ToString::to_string).unwrap_or_default();
        out += &format!("{}\n", sentence(&about));
        for arg in command.get_arguments().filter(|a| !a.is_hide_set() && a.get_id() != "help") {
            out += &entry(&arg.to_string(), &sentence(&help(arg)));
        }
    }
    for (heading, entries) in MORE {
        out += &format!(".SH {heading}\n");
        for (term, meaning) in entries {
            out += &entry(term, &text(meaning));
        }
    }
    out + ".SH SEE ALSO\nhttps://github.com/shanefagan/tagalong\n"
}

fn help(arg: &Arg) -> String {
    let mut out = arg.get_long_help().or(arg.get_help()).map(ToString::to_string).unwrap_or_default();
    let values = arg.get_possible_values();
    if arg.get_action().takes_values() && !values.is_empty() {
        let names: Vec<&str> = values.iter().map(|v| v.get_name()).collect();
        out += &format!(": {}", names.join(", "));
    }
    out
}

fn entry(term: &str, meaning: &str) -> String {
    format!(".TP\n\\fB{}\\fR\n{meaning}\n", text(term))
}

/// `--help` leaves out the last full stop.
fn sentence(words: &str) -> String {
    let end = if words.ends_with(['.', '…', ':']) { "" } else { "." };
    text(&format!("{words}{end}"))
}

fn paragraphs(words: &str) -> String {
    words.split("\n\n").map(text).collect::<Vec<_>>().join("\n.PP\n")
}

/// As roff wants it: nothing in it is a command, and a hyphen can be copied into a terminal.
fn text(words: &str) -> String {
    let mut out = String::new();
    let mut bold = false;
    for c in words.replace('\n', " ").chars() {
        match c {
            '\\' => out += "\\e",
            '-' => out += "\\-",
            '`' => {
                bold = !bold;
                out += if bold { "\\fB" } else { "\\fR" };
            }
            _ => out.push(c),
        }
    }
    if out.starts_with(['.', '\'']) { format!("\\&{out}") } else { out }
}
