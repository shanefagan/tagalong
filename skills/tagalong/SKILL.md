---
name: tagalong
description: Publish a project's packages in its releases so that tagalong can install them, and get a new version onto this computer after a tag was pushed. Use for releasing, tagging or packaging (.pkg.tar.zst, .deb, .rpm) a project that tagalong follows, for "install what I just released", and when tagalong refuses something.
---

# tagalong

`tagalong` follows repositories, checks who signed their releases, and hands the packages to pacman, apt, dnf or
zypper. `tagalong --help` has every command.

What it expects of a repository is written down here. Read it before you set one up or change its release workflow, and
when tagalong refuses a release (it has a table of messages):

https://github.com/shanefagan/tagalong/blob/main/docs/your-repository.md

## What you don't decide

These are the person's decisions. Say what is needed and why, and let them do it.

- **Which key to trust.** Never answer the question about a key, and never add a repository with a `--key` that you
  found yourself. Show them the fingerprint and where it comes from.
- **`--allow-unsigned`.** Never add it to get past a refusal. The refusal says what is missing: fix that in the project.
- **The password.** Installing needs root, so `tagalong update` asks for a password. If you have no terminal in which
  the person can type it, do everything up to there and give them the command.
- **Their signing key.** It stays on their computer. Never put it into a workflow, a secret or a file. If signing asks
  for a passphrase, that is theirs too. Making a key, revoking or replacing one is up to them.
- **A release.** Push a tag only when they asked for a release. Nothing can be changed in an immutable one afterwards.

If `tagalong` says that a key was revoked or has changed, or that a file isn't the one that was uploaded, stop and tell
them. That is what it is for.

## Get a new version onto this computer

1. Run the project's checks. Raise the version where the project keeps it, and commit (`git commit -S`).
2. Push it: `git push origin main`. Write what is new into a file outside of the project.
3. If the project's workflow stops at a draft (`gh release create --draft`), one command does the rest, in the project's
   folder: `tagalong release v1.2.3 --notes FILE --install-notes`. It waits until the commit passed its checks, makes and
   pushes the signed tag, waits for the packages, checks and signs them, and publishes. That uses the person's key and
   can't be undone, so run it with `--yes` only if they asked you to publish, and let them run it otherwise. If it
   stops, the same command goes on. The tag has to be the version of the packages.
   Without a draft: `git tag -s v1.2.3 -F FILE`, then `git push origin v1.2.3`.
4. `tagalong update owner/name --wait --dry-run` waits until the release is there (30 minutes at most, `--wait=60` for
   more), downloads it and checks it, without root. It stops as soon as a workflow for the tag fails, with a link.
   Then read the log (`gh run view RUN --log-failed`), fix it, and use the next version for the next try. Don't move
   the tag.
5. `tagalong update owner/name` installs it. This is where the password comes.

If the person wants to use it before they decide on a release, leave the tag out. Commit signed (`git commit -S`),
`git push`, and `tagalong try owner/name --wait --dry-run`: it waits for the workflows of that commit, downloads what
they built and checks it. Without `--dry-run` it installs that, which takes the password. `list --json` then has the
commit under `trying`, and the next release replaces it. The project's workflow has to keep its packages with
`actions/upload-artifact`; the guide has a section about it.

To see where things are, `list --json` has what is followed and installed. `check --json` has what is newer under
`updates`, and what couldn't be checked under `failed`. `check` ends with 10 if there are updates. 1 is always an error
or a no. All fields are in <https://github.com/shanefagan/tagalong/blob/main/docs/stable.md>.

## Set up a project

1. Read [the guide](https://github.com/shanefagan/tagalong/blob/main/docs/your-repository.md). It has a workflow to
   copy.
2. Find out how the project is built and where its version is. Make packages at least for the person's own distribution.
3. Prefer that GitHub builds them, with `actions/attest-build-provenance` for every file, and that the workflow makes a
   draft for `tagalong sign`. Anything else (a private repository, GitLab, Codeberg, built by hand) needs a list of
   checksums that the person signs.
4. Tell the person what only they can do: a key in their account, and immutable releases in the repository's settings.
5. After the first release, `tagalong look https://github.com/owner/name --json` has to show their key as `signer`, and
   `signed` or `build` as `proof` of every package. Then they add it with `tagalong add` and the same address.

For an app, offer to ship a sandbox: if [Blocker](https://github.com/shanefagan/blocker) is installed, start from
`blockerctl recommend APP_ID --draft`, correct it, and install it with the package as
`/usr/share/blocker/apps/APP_ID.yaml`.
