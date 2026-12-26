# To 1.0

What is left before tagalong is called 1.0, and what comes after. 1.0 means: the commands, the exit statuses, the JSON
and `~/.config/tagalong/repos.toml` stay as they are, and packages for it can go into distributions.

## Before 1.0

**Used, not only tested**

- [ ] A month of updates on a real computer, tagalong's own among them
- [ ] A real release that is refused, to see whether the message is enough to know what to do
- [ ] openSUSE: updating an installed package with zypper has never run (looking and following have)
- [ ] ARM: the packages are built and tried in containers, but nobody has used them on such a computer

**Your own projects**

- [x] `update --wait`, a skill for coding agents, `--json`
- [ ] `tagalong try ADDRESS`: install what a workflow built from the newest commit, without a release. It needs a
      signed commit and a token (GitHub gives artifacts only to somebody who is signed in), says that it's less proof
      than a release has, and remembers it, so that the next release replaces it even with the same version

**Who made it**

- [x] GitLab, Codeberg and other Forgejo servers, for signed files
- [ ] Private projects there: `tagalong login https://gitlab.com/owner`
- [ ] A key that has expired: say so, and what to do. Today its signatures count as before
- [ ] A maintainer who changes to a new key: accept it in one step if the old key signed the new one
- [x] `tagalong sign`: a signature on each package and on the list of checksums, made on the maintainer's computer
- [ ] The first releases of tagalong and Blocker that have them
- [ ] The same for bpfrag and chimp, whose workflows have no build record yet

**Apps with less rights**

- [x] Show the sandbox that Blocker makes for a new app
- [x] Point out a package that changes Blocker's rules

**The rest**

- [ ] A changelog in the repository; until now the notes are only in the tags
- [ ] The stable parts written down, with a test that notices when one changes
- [ ] Man page, and completions for fish, bash and zsh
- [ ] `SECURITY.md`: what counts as a hole, and where to report it
- [ ] The dependencies that Dependabot wants to update. Those that check signatures by hand, with a look at what changed

## After 1.0

- What the source says about an app, such as a Flatpak manifest in the repository, as a hint for its sandbox
- Sandboxes for services that run in your session
- Signatures made with SSH, minisign or cosign, if projects that matter use nothing else
- Image-based systems (Silverblue, Bazzite)

## Not planned

- Building from source. That is what the AUR, COPR and the like are for
- Installing files that no package manager knows about
- An account, a server or a list of recommended projects
