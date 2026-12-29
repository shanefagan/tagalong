# To 1.0

What is left before tagalong is called 1.0, and what comes after. 1.0 means: the commands, the exit statuses, the JSON
and `~/.config/tagalong/repos.toml` stay as they are, and packages for it can go into distributions.

## Before 1.0

**Used, not only tested**

- [ ] A month of updates on a real computer, tagalong's own among them
- [x] Releases that are refused, played through on a Forgejo and a GitLab server, to see whether each message is
  enough to know what to do. Six weren't
- [x] openSUSE: installing, updating, going back and the same version again, with a real zypper in a container
- [ ] ARM: the packages are built and tried in containers, but nobody has used them on such a computer

**Your own projects**

- [x] `update --wait`, a skill for coding agents, `--json`
- [x] `tagalong try`: install what a workflow built from the newest signed commit, without a release

**Which version**

- [x] The newest by its version, and not what the server calls the latest; `--series` to stay with an older one
- [x] Say when a series gets no more updates, so that nobody stays with it by accident, or when a project was archived

**Who made it**

- [x] GitLab, Codeberg and other Forgejo servers, for signed files
- [x] Private projects there: `tagalong login https://gitlab.com/owner`
- [x] Keys that change: renewed, ended, with new subkeys, replaced or revoked
- [x] A maintainer who changes to a new key: accept it in one step if the old key signed the new one
- [x] `tagalong sign`: a signature on each package and on the list of checksums, made on the maintainer's computer
- [x] The first release of tagalong that has them (0.3.0)
- [ ] The first release of Blocker that has them
- [x] The same for bpfrag (0.20.0)
- [ ] And for chimp, whose workflow is ready

**Apps with less rights**

- [x] Show the sandbox that Blocker makes for a new app
- [x] Point out a package that changes Blocker's rules

**The rest**

- [x] [A changelog](CHANGELOG.md), from which the notes of a release are made
- [x] [The stable parts written down](docs/stable.md), with a test that notices when one changes
- [x] Man page, and completions for fish, bash and zsh that know what you follow
- [x] `SECURITY.md`: what counts as a hole, and where to report it
- [x] [What tagalong expects of a repository](docs/your-repository.md), for people and for agents
- [x] A review of everything, for security, sense and style ([what it found](#the-review-of-december-2026))
- [ ] Another one by somebody who didn't write it, before 1.0
- [x] CI that compares the dependencies with the known vulnerabilities, for every change and once a week
- [x] Newer major versions of the dependencies
- [x] The licences of the 253 libraries whose code is in the program, in every package

## The review of December 2026

Fixed in 0.3.0:

- A key that its owner revoked went on counting, because tagalong never looked at it again. This was the worst one.
- Signatures with SHA-1 were accepted. They can be forged.
- Keys that somebody else had signed too were ignored, and so were subkeys added after you accepted the key.
- A key's name, a tag or the name of a file could have commands for the terminal in it, and so change what you see
  when you are asked whether to trust something.
- A package could hide that its service runs as root, by writing `User=` where systemd doesn't look, and polkit rules by
  writing them in an unusual way. Files in more than a dozen other places where they act by themselves are named now.
- For an update, a package was opened before it was clear that it proves less than the one before.
- A server could send an answer without an end.
- `box64` for ARM was offered on a PC, since `x64` is in its name.

Looked at, and fine: which commit and workflow a build record has to be from, names of files and what reaches a shell,
the way from your files to root, tokens and where they are sent, going back to older versions, and the 354
dependencies, of which none has a known vulnerability.

## After 1.0

- **Packages from elsewhere, in a sandbox from the start.** Apps that their maker offers on a website of their own, and
  packages that were made for another distribution.
  - The first step is done, on the branch [`apps`](https://github.com/shanefagan/tagalong/tree/apps). A small file says
    where an app's list of versions is and whose key signs its RPM. The signature inside is checked, and on Arch an Arch
    package is made from the files. Proton Mail was installed and updated that way.
  - The same on Debian and Ubuntu.
  - Packages from other distributions' repositories, which are signed as well.
  - What wasn't made for your distribution runs in a sandbox by itself (bwrap, through
    [Blocker](https://github.com/shanefagan/blocker)), and you see what it gets.
- What the source says about an app, such as a Flatpak manifest in the repository, as a hint for its sandbox
- Sandboxes for services that run in your session
- Signatures made with SSH, minisign or cosign, if projects that matter use nothing else
- Image-based systems (Silverblue, Bazzite)

## Not planned

- Building from source. That is what the AUR, COPR and the like are for
- Installing files that no package manager knows about
- An account, a server or a list of recommended projects
