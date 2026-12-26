---
name: tagalong
description: Publish a project's packages in its releases so that tagalong can install them, and get a new version onto this computer after a tag was pushed. Use for releasing, tagging or packaging (.pkg.tar.zst, .deb, .rpm) a project that tagalong follows, for "install what I just released", and when tagalong refuses something.
---

# tagalong

`tagalong` follows repositories, checks who signed their releases, and hands the packages to pacman, apt, dnf or
zypper. `tagalong --help` has every command.

## What you don't decide

These are the person's decisions. Say what is needed and why, and let them do it.

- **Which key to trust.** Never answer the question about a key, and never add a repository with a `--key` that you
  found yourself. Show them the fingerprint and where it comes from.
- **`--allow-unsigned`.** Never add it to get past a refusal. The refusal says what is missing: fix that in the project.
- **The password.** Installing needs root, so `tagalong update` asks for a password. If you have no terminal in which
  the person can type it, do everything up to there and give them the command.
- **Their signing key.** It stays on their computer. Never put it into a workflow, a secret or a file. If signing asks
  for a passphrase, that is theirs too.
- **A release.** Push a tag only when they asked for a release. Nothing can be changed in an immutable one afterwards.

If `tagalong` says that a key has changed or that a file isn't the one that was uploaded, stop and tell them. That is
what it is for.

## Get a new version onto this computer

1. Run the project's checks. Raise the version where the project keeps it, and commit (`git commit -S`).
2. `git tag -s v1.2.3 -m "What is new"`, then `git push origin main v1.2.3`. The tag has to have the version of the
   packages in it.
3. If the project's workflow stops at a draft (`gh release create --draft`), the person finishes it:
   `tagalong sign https://github.com/owner/name v1.2.3` waits for the workflow, checks the files, signs them and
   publishes. It uses their key and can't be undone, so run it with `--yes` only if they asked you to publish.
4. `tagalong update owner/name --wait --dry-run` waits until the release is there (30 minutes at most, `--wait=60` for
   more), downloads it and checks it, without root. It stops as soon as a workflow for the tag fails, with a link.
   Then read the log (`gh run view RUN --log-failed`), fix it, and use the next version for the next try. Don't move
   the tag.
5. `tagalong update owner/name` installs it. This is where the password comes.

To see where things are: `tagalong list --json` (what is followed, what is installed), `tagalong check --json` (what
has something newer), `tagalong look https://github.com/owner/name --json` (what the packages bring, and what of it runs as root). `check`
ends with 10 if there is something newer. 1 is always an error or a no.

## Set up a project

It needs three things.

**Packages in the release.** At least one of `.pkg.tar.zst`, `.deb` and `.rpm`, for each kind of processor, with the
usual names (`app-1.2.3-1-x86_64.pkg.tar.zst`, `app_1.2.3-1_amd64.deb`, `app-1.2.3-1.x86_64.rpm`). `makepkg`, `dpkg-deb`
and `rpmbuild` make them, or nfpm makes all three from one file. Take the version from one place in the project, and
let the workflow compare it with the tag.

**A signature by the maintainer.** One of these:

- *GitHub builds the packages:* tags are signed (`git tag -s`), and the workflow that runs for them ends with
  `actions/attest-build-provenance` for all packages (`permissions:` `id-token: write`, `attestations: write`,
  `contents: write`). A public repository doesn't need more. Better: the workflow makes a draft, and the maintainer runs
  `tagalong sign`, so that each package has a signature that `gpg` alone can check. Every file in the draft needs the
  build record for that.
- *Anything else* (built by hand, a private repository, GitLab, Codeberg): the maintainer signs the list of checksums
  on their computer, and both files go into the release:
  `sha256sum *.pkg.tar.zst *.deb *.rpm > SHA256SUMS; gpg --armor --detach-sign SHA256SUMS`

The public key has to be in the maintainer's account (on GitHub: Settings, SSH and GPG keys).

**A release that appears at once.** `gh release create v1.2.3 --verify-tag packages/*` uploads to a draft and then
publishes it, so nobody gets half of it. Suggest immutable releases in the repository's settings; the person turns
them on.

A workflow that does all of it is tagalong's own:
https://github.com/shanefagan/tagalong/blob/main/.github/workflows/release.yml. Copy its shape, and pin actions to
commits as it does.

Afterwards `tagalong look https://github.com/owner/name` says for each package how it is signed, and `tagalong add`
with the same address follows it.
The person runs the second one, since it asks about the key.

## When it refuses

| It says | It means |
|---|---|
| the tag … is only a name for a commit | `git tag -s`, not `git tag`; the next version repairs it |
| … isn't in the maintainer's account | the public key isn't uploaded there, or another key signed |
| the releases before were signed, or built from a commit | this one has less proof than the last: the workflow lost a step |
| … has no … package for … | wrong names, or none for this distribution or processor |
| nothing shows that … was built from … | `tagalong sign` found a file without a build record: the workflow has to attest every file it uploads |
| … is older than what you have | the tag's version is lower than the installed package's |

## Less rights for apps

If [Blocker](https://github.com/shanefagan/blocker) is installed, `tagalong` ends with the sandbox Blocker has for a new
app. For your own app, start from `blockerctl recommend APP_ID --draft`, correct it, and install it with the package as
`/usr/share/blocker/apps/APP_ID.yaml`. Accepting it is up to the person.
