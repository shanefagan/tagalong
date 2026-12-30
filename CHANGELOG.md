# Changelog

What changed for people who use tagalong. The notes of each release are taken from here.

## Not released yet

After a review of the whole program. The first four matter if somebody gets into a maintainer's account.

- A key that you saw being revoked could count again: `tagalong add` took an old copy of it from the maintainer's
  account, and forgot what it knew. Whatever is known about a key stays now.
- A release can say that it's 99.0 and have an old package in it, with its real signature. `add` and `update` say so, and
  `update` asks before it installs that.
- `tagalong add` for something you follow already says if its new release proves less than before, and asks.
- You are told if a key was stolen after its owner had already replaced it. That was shown once for both.
- What a package brings: triggers in an RPM, which run as root when *other* packages come, weren't shown. Nor were
  files in an Arch package with some of root's rights, and files that stand for a device. A Debian package with
  a service that is a second name of another file couldn't be read.
- A signature or a key that has ended counts as in gpg, also if a name was added to the key later.
- If the maintainer calls a release candidate the latest one, you aren't offered it unless you have one already.
- Two `tagalong update` at the same time wait for each other. They took away each other's files.
- Your token for one owner's private repositories was also used to ask GitHub about builds in other public ones. It
  isn't any more.
- An RPM with files that mean something else to pacman isn't made into an Arch package.
- `check` and `update` say when nothing of a repository is installed any more, because you removed the package. Before,
  they passed it by in silence.
- The notes of tagalong's own releases begin with how to install it the first time. They told you to do it with tagalong.

## 0.9.0, 2026-12-30

Choose a version, go back to an older one, and stay with it.

- `tagalong pin name 1.9.5` gets that version, also if it's older than what you have, and stays with it. `pin name 1.9`
  stays with all of 1.9, `pin name` with what you have now, and `unpin name` goes on with the newest.
- `tagalong versions name` shows which versions there are, when they came out, and which one you have.
- The packages for Debian, Fedora, openSUSE and Arch say that they need `ca-certificates`. Without it, tagalong couldn't
  reach anything, and its words for that were hard to understand.
- An update right after a release came out could say that there is no release. It says now to try again in a few minutes.

## 0.8.0, 2026-12-29

A release with one command, and apps from their maker's website.

- `tagalong release v1.2.3`, in the folder of your own project, does all of it: it waits until the commit passed its
  checks, makes and pushes the signed tag, waits for the packages, signs their checksums and publishes. You are only
  needed at the start. After an interruption, the same command goes on.
- `tagalong add https://proton.me/mail` follows Proton Mail, straight from Proton. The signature inside their RPM is
  checked, and on Arch an Arch package is made from it. [How that works, and how to describe another
  app](docs/apps.md).
- An RPM that has the maintainer's signature inside counts as signed, from any repository. Until now the signature had to
  be next to it or in a list.

## 0.7.1, 2026-12-29

Release pages on which you find the packages again.

- `tagalong sign` adds one file to a release, `SHA256SUMS.asc`, with the checksums of all packages and one signature. It
  proves as much as a signature for each file, which made twice as many files.
- `tagalong sign --install-notes` writes into the release's notes how to install the project with tagalong and keep it
  up to date, and how to check a download without it.

## 0.7.0, 2026-12-29

New keys, private projects on GitLab and Codeberg, and a word when something is over.

- A maintainer with a new key: if the old key signed the new one, `update` shows both and asks once. Before, you had to
  add the repository again. [How maintainers do that](docs/your-repository.md#a-new-key).
- `tagalong login https://gitlab.com/group` for private projects on GitLab, Codeberg and other Forgejo servers. The
  token only needs to read, and goes to that server only.
- `check`, `update` and `list` say when a maintainer archived a project, or when the series you stay with had no release
  for half a year while newer versions came out. The daily check shows that once.
- If a repository on GitLab or Codeberg was deleted or made private, `check` says so. It said that all was up to date.
- What an update proves is asked of the next one. If a project began to sign its files after you added it, a release
  without that was still accepted, as long as it proved as much as the first one.
- An account on GitLab with several keys: only the first one was looked at.
- A refused release says what is wrong with its signature: by another key, for a file that was changed, or a list that
  doesn't name the package. It said that nobody signed it. Errors from the network are shorter.
- **Changed:** `check --json` is an object now, with `updates`, `failed`, `revoked` and `over`. It was a list of the
  updates, and said nothing about what went wrong. `why_unsigned` in `look --json` is `null` for a signed release.
- [What stays the same](docs/stable.md) from 1.0 on is written down, and a test holds tagalong to it.

## 0.6.0, 2026-12-29

Tab completes what you follow, and a man page.

- Press Tab in fish, bash or zsh: it completes commands, options and what you follow, so `tagalong update bl` becomes
  `blocker`. The packages bring this along. If you built tagalong yourself: `tagalong completions fish`.
- `man tagalong` has every command, the exit statuses, the files and some examples.
- `tagalong sign` says what to do if the tag isn't on GitHub yet.
- The packages name the licences of the libraries that are part of the program.
- Newer versions of the libraries that check signatures, and a check for known vulnerabilities once a week.

## 0.5.0, 2026-12-26

Use something before it is released.

- `tagalong try owner/name` installs what GitHub's workflows built from the newest signed commit. `--wait` waits for
  them, for your own project right after a push. `--branch` takes another branch.
- The next release takes its place, even with the same version. `--back` goes back to the last release right away.
- GitHub gives these files only to somebody who is signed in, also for a public repository: `gh auth login`, or
  `tagalong login`. If you have a token for private repositories, `try` needs a new one that may read Actions.
- What a repository needs for this is in [docs/your-repository.md](docs/your-repository.md).

## 0.4.0, 2026-12-26

The newest version, and not simply the last release.

- For projects that look after several versions at a time: tagalong compares the versions of the last releases.
  Before, it took what GitHub or GitLab call the latest, which is often a patch for an old version. Then you got the
  old one, or didn't hear about a new one.
- `tagalong add ADDRESS --series 1.9` stays with a version that still gets updates.
- Alphas, betas and release candidates are left out, even where a project calls one its latest release, unless you
  have one already.

## 0.3.0, 2026-12-26

Keys that are revoked, a signature on every package, and a guide for maintainers.

- A key that its maintainer revoked doesn't count any more. `check` and every `update` look for a newer copy of it, in
  the maintainer's account and on keys.openpgp.org. You are told if somebody else may have it. **Before, tagalong went
  on trusting such a key: please update.**
- A key that lasts longer or has new subkeys goes on without a word, and one that is gone from the account is asked
  about.
- `tagalong sign`, for your own project: signs each file of a release after checking that it was built from your
  signed tag, and publishes it.
- [docs/your-repository.md](docs/your-repository.md) says exactly what tagalong expects of a repository, for people
  and for coding agents.
- From a review: signatures with SHA-1 are refused, names from others can't change what the terminal shows, a service
  can't hide that it runs as root, and more places where files act by themselves are named. [SECURITY.md](SECURITY.md)
  says what counts as a hole.
- `update --wait` sees a new release within seconds.
- openSUSE: a package that was installed isn't called a failure any more when zypper has a remark.

## 0.2.0, 2026-12-26

GitLab and Codeberg, a wait for your own releases, and sandboxes from Blocker.

- Repositories are named by their address, wherever they are: `tagalong add https://gitlab.com/group/project`. What
  you follow already stays. For that, the end of the address is enough, as in `tagalong update owner/name`.
- GitLab, Codeberg and other Forgejo servers: the maintainer has to sign the packages or their checksums, since these
  servers don't say anything signed about them. `--key` also takes a file with the maintainer's key.
- For your own projects: `tagalong update you/project --wait` waits for the release of the tag you just pushed, says
  what runs, and stops with a link if a workflow fails.
- `tagalong skill` prints instructions for coding agents: how to set up a project, release it and install the result.
  They leave keys, passwords and unsigned packages to you.
- `look`, `check` and `list` have `--json`.
- With Blocker 0.43 or newer, tagalong shows the sandbox it has for a new app. A package that changes what Blocker
  allows is pointed out.
- A list cut short, as in `tagalong list | head`, isn't a crash any more.

## 0.1.0, 2026-12-25

The first release. tagalong follows GitHub repositories that you choose, checks who made their packages, and hands
them to pacman, apt, dnf or zypper.

- A package needs proof: the maintainer's OpenPGP key signed the file, its checksum, the commit it was built from, or
  the tag it was released under. You are asked about a key once for each maintainer.
- Before anything is installed you see what it brings that runs as root or starts by itself. An update shows what is
  new, and asks if that includes something with root's rights.
- Private repositories work with a token that can only read, kept in your keyring.
- `tagalong look` shows all of that without installing anything.
- A check once a day, with a notification: `systemctl --user enable --now tagalong.timer`
