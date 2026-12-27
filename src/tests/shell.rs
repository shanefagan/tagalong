//! What the program says about itself: to a shell that completes its commands, and in the man page.

use clap::CommandFactory;

use super::*;
use crate::completion::{Shell, offer, script};
use crate::manual::page;

#[test]
fn what_tab_offers() {
    let follow = ["github.com/me/blocker", "github.com/me/bpfrag", "github.com/other/bpfrag", "gitlab.com/a/b/chimp"];
    let tab = |begins: &str| -> Vec<String> {
        let all = offer(&follow, begins);
        all.iter().map(|c| c.get_value().to_str().unwrap().to_string()).collect()
    };
    assert_eq!(tab(""), ["blocker", "me/bpfrag", "other/bpfrag", "chimp"], "the shortest that is only one");
    assert_eq!(tab("bl"), ["blocker"]);
    assert_eq!(tab("BL"), ["blocker"]);
    assert_eq!(tab("bp"), ["me/bpfrag", "other/bpfrag"]);
    assert_eq!(tab("me/"), ["me/blocker", "me/bpfrag"]);
    assert_eq!(tab("b/"), ["b/chimp"]);
    assert_eq!(tab("gitlab"), ["gitlab.com/a/b/chimp"]);
    assert_eq!(tab("https://gitlab"), ["https://gitlab.com/a/b/chimp"]);
    assert!(tab("x").is_empty());
    // Each of them has to mean the same to the command
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(dir.path().into()).unwrap();
    for repo in follow {
        store.put(Followed { repo: repo.into(), ..followed(&fake(CHIMP), Level::Release) }, None).unwrap();
    }
    for (begins, at) in
        ["", "bp", "me/", "g", "https"].iter().flat_map(|b| (0..offer(&follow, b).len()).map(move |n| (b, n)))
    {
        let one = &offer(&follow, begins)[at];
        let is = store.find(one.get_value().to_str().unwrap()).unwrap().repo.clone();
        assert_eq!(one.get_help().unwrap().to_string(), is);
    }
}

#[test]
fn each_shell_gets_its_script() {
    let script = |shell| String::from_utf8(script(shell).unwrap()).unwrap();
    assert!(script(Shell::Fish).contains("--command tagalong --arguments \"(TAGALONG_COMPLETE=fish tagalong --"));
    assert!(script(Shell::Bash).contains("-F _clap_complete_tagalong tagalong"));
    let zsh = script(Shell::Zsh);
    assert!(zsh.starts_with("#compdef tagalong\n"));
    assert!(zsh.ends_with("[ \"$funcstack[1]\" = _tagalong ] && _clap_dynamic_completer_tagalong \"$@\"\n"));
}

#[test]
fn the_man_page_has_everything() {
    let page = page(crate::Cli::command());
    for command in crate::Cli::command().get_subcommands() {
        let name = command.get_name().replace('-', "\\-");
        assert_eq!(page.contains(&format!(".SS tagalong {name}")), !command.is_hide_set(), "{name}");
        for option in command.get_arguments().filter_map(|a| a.get_long()) {
            assert!(page.contains(&format!("\\fB\\-\\-{}", option.replace('-', "\\-"))), "{name} {option}");
        }
    }
    // A line that begins like this would be a command to roff
    let known = [".TH ", ".SH ", ".SS ", ".TP", ".PP", ".nh", ".ad l"];
    for line in page.lines().filter(|l| l.starts_with(['.', '\''])) {
        assert!(known.iter().any(|k| line.starts_with(k)), "{line}");
    }
    assert!(!page.contains('`'));
}
