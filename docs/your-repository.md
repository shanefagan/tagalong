# What tagalong expects of a repository

For maintainers who want `tagalong add https://…/you/project` to work, and for coding agents who set it up for them.
Everything here is what version 0.5 checks, no more and no less.

- [In short](#in-short)
- [The release](#the-release)
- [The tag](#the-tag)
- [The packages](#the-packages)
- [The proof](#the-proof): one of four
- [The key](#the-key), and [what to do when it changes](#when-your-key-changes)
- [A workflow that does it](#a-workflow-that-does-it)
- [Between releases](#between-releases)
- [Look at it as others will](#look-at-it-as-others-will)
- [When it refuses](#when-it-refuses)

## In short

1. A **release** with packages in it: `.pkg.tar.zst`, `.deb` or `.rpm`.
2. Its **tag** is the version, and signed: `git tag -s v1.2.3`.
3. Something signed says that the **files** belong to you: your own signature on them, or GitHub's record of the build.
4. The public half of your **key** is in your account.

Then check it with `tagalong look https://github.com/you/project`. It changes nothing on your computer.

Who follows you is asked once whether to trust your key. From then on, every release needs a signature by the same key
and as good a proof as the one before. So decide on a way, and keep it.

## The release

- tagalong takes the release with the **highest version** among the last ones, and not simply the one that came out
  last. So a 1.9.5 for those who stay with the old version can come out after 2.1 without getting in the way.
  - Drafts and pre-releases don't count, and neither does a version that says it isn't finished (`-rc.1`, `-beta`,
    `-alpha` …), whatever the website calls it. If you have no others, the latest one of those is taken.
  - If the repository releases several things, only tags like that of the latest release are compared: `app-v1.2` with
    `app-v1.1`, not with `lib-v5.0`. So mark the release of the main one as latest.
  - "The last ones" are the ten newest in GitHub's feed of releases, and twenty elsewhere.
- **If you support several versions at a time,** people can stay with one: `tagalong pin name 1.9` takes every
  1.9.x. That works best if the tags are complete versions, as in `v1.9.5`.
- It has to be whole when it appears. Upload to a draft, then publish: `gh release create` with the files does that.
- On GitHub, turn on *immutable releases* in the repository's settings. Then nobody can exchange a file afterwards,
  whoever gets into your account.
- On GitLab, the packages have to be links in the release. The name of the file is the end of the address, or the title
  of the link if that looks like a file.

## The tag

- **It has the version in it**, with a `v` or without: `v1.2.3`, `1.2.3` and `project-1.2.3` all mean 1.2.3. The
  package manager compares that with what is installed, so it must be the version of the packages. If it's lower or the
  same, nobody gets the update.
- **It is annotated and signed** with OpenPGP: `git tag -s v1.2.3 -m "What is new"`. A tag without `-s` is only a name
  for a commit. Signatures made with SSH or X.509 don't count yet.
- It points to a commit, not to another tag.
- The repository may name its commits with SHA-1 or with SHA-256. For a new one, take SHA-256; so far,
  GitHub can't convert one later.

The signature isn't needed if you sign the files or their checksums yourself, but there is no reason to leave it out.

## The packages

| | File | Program in it |
|---|---|---|
| Arch and relatives | `project-1.2.3-1-x86_64.pkg.tar.zst` (or `.xz`) | `makepkg` |
| Debian, Ubuntu and relatives | `project_1.2.3-1_amd64.deb` | `dpkg-deb`, `debuild` |
| Fedora, RHEL, openSUSE and relatives | `project-1.2.3-1.x86_64.rpm` | `rpmbuild` |

One of the three is enough. [nfpm](https://nfpm.goreleaser.com) makes all of them from one file.

- **Names as usual.** The package's name comes from the file's, and has to be the same inside of it. A processor in the
  name (`x86_64`, `amd64`, `aarch64`, `arm64` …) decides who gets it. Without one, or with `any`, `all` or `noarch`,
  everybody does.
- **Left out** are source packages (`.src.rpm`) and those for debugging (`-debuginfo-`, `-dbgsym_` …).
- **Several packages** in a release are fine. If one is named like the repository, that one is taken. Otherwise people
  choose with `--package`. If a package depends on another one from the same release, that comes along.
- **Dependencies** have to be in the distribution. The package manager gets them from there.
- **Scripts and services are shown.** People see what runs as root before they agree: services and which of root's
  rights they have, install scripts, udev rules, setuid programs and more. A script that downloads something gets a
  warning, since nobody checks that. Give a service only the rights it needs, and there is less to be afraid of.
- A script in the package (`.INSTALL`, `postinst`, `%post`) should not ask anything.

## The proof

One of these four, best first. The words are what tagalong says about each package.

### 1. "signed with this key"

You sign a list of the checksums, or each package.

- *A list* is one file more on your page, and enough for all of them:

  ```
  sha256sum *.pkg.tar.zst *.deb *.rpm > SHA256SUMS
  gpg --clearsign SHA256SUMS         # upload SHA256SUMS.asc, which has both in it
  ```

  - It may be called `SHA256SUMS.asc`, `sha256sum.txt.asc`, `checksums.txt.asc`, `project_1.2.3_checksums.txt.asc` or
    `release.sha256.asc`.
  - Each line is a SHA-256 and the name of a file, as `sha256sum` writes it. If there is anything else in it, the
    signature doesn't count.
  - The list and a signature next to it (`gpg --armor --detach-sign SHA256SUMS`) are as good, as two files.
- *Each RPM:* the signature inside (`rpmsign --addsign`) counts too. Sign before you attest or list the checksums, since
  it changes the file.
- *Each package:* a detached signature next to it, with the same name and `.sig`, `.asc` or `.gpg` at the end.
  `gpg --detach-sign project_1.2.3-1_amd64.deb`. That is twice the files, and proves the same.

If GitHub builds your packages, `tagalong sign` does this for you, after checking that they are what GitHub built. See
[the workflow](#a-workflow-that-does-it).

This is the only proof that works outside of GitHub.

### 2. "built from a commit signed with this key"

GitHub's signed record of the build, from
[`actions/attest-build-provenance`](https://github.com/actions/attest-build-provenance). All of this has to be true:

- The tag is signed by you.
- The workflow ran for that tag (`on: push: tags:`), in this repository, on one of GitHub's own machines.
- The step that attests is in the workflow itself, not in a reusable one that it calls. Building in a reusable
  workflow is fine.
- It names every package: `subject-path: packages/*`.
- The repository is public. GitHub only keeps records for private ones with an Enterprise plan, and tagalong can't
  read those yet.

### 3. "released under a tag signed with this key"

An immutable release under a signed tag. GitHub then signs that the files belong to the tag. It needs nothing else,
but proves less: whoever gets into your account could put other files under a signed tag that has no release yet.

### 4. "not signed, only a checksum"

Nothing of the above. People have to add your repository with `--allow-unsigned`, and are told what that means.

## The key

- **OpenPGP**, of any kind that signs: `gpg --quick-generate-key "You <you@example.org>" ed25519 sign 3y`.
- **In the account that owns the repository.** On GitHub under Settings, "SSH and GPG keys". It is right when
  `https://github.com/YOU.gpg` shows it.
  - An organisation on GitHub has no keys. Then people add it with the account of who signs: `--signer you`.
  - A group on GitLab has none either. Publish the key on your website, and people give it as a file: `--key FILE`.
- **With SHA-256 or better.** Signatures with SHA-1 or MD5 are refused. gpg hasn't made those for years, unless your
  `gpg.conf` says so.
- **Not in a workflow.** Whoever gets into your account could use it there. That is what the signature is meant to
  prevent.

Put the fingerprint into your README, so that there is something to compare:

```
tagalong add https://github.com/you/project --key 0123456789ABCDEF0123456789ABCDEF01234567
```

### When your key changes

tagalong looks for a newer copy of your key with every `check`, which most people have run once a day, and before
every update: in your account, and on [keys.openpgp.org](https://keys.openpgp.org), the public server for keys. So
publish every change in both places:

```
gpg --armor --export YOUR_KEY        # replace it in your account with this
gpg --keyserver hkps://keys.openpgp.org --send-keys YOUR_KEY
```

| What you do | What your followers see |
|---|---|
| make it last longer, or add a subkey to sign with | nothing: it goes on |
| let it end | releases that you sign afterwards are refused |
| take it out of your account | they are asked at the next release whether they know why |
| take [a new key](#a-new-key) that the old one signed | they see both keys at the next release, and say yes once |
| **revoke it**, because you have a new one (`superseded`, `no longer used`) | what you signed before still counts, also your signature on the new key. If there is none, the next release is refused, with the advice to compare the new key and add you again |
| **revoke it**, because somebody else may have it (`compromised`, or no reason) | a warning with the next daily check, and nothing that it ever signed is installed any more |

**If your key was stolen,** revoke it right away. gpg made a certificate for that together with the key:
`~/.gnupg/openpgp-revocs.d/FINGERPRINT.rev`. Take away the colon in front of `-----BEGIN`, which is there so that
nobody uses it by accident, and then:

```
gpg --import FINGERPRINT.rev
gpg --keyserver hkps://keys.openpgp.org --send-keys FINGERPRINT
```

This works too if you can't get into your account any more. Once somebody's tagalong has seen it, it stays revoked
there, even if it disappears from the servers. Keep a copy of the `.rev` file where the key isn't.

### A new key

Sign the new key with the old one, while you still have that. Then your followers only have to say yes, once:

```
gpg --quick-generate-key "You <you@example.org>" ed25519 sign 3y
gpg --local-user OLD_KEY --quick-sign-key NEW_KEY
gpg --armor --export NEW_KEY         # add this to your account, next to the old one
```

- The mail address has to be one that the old key has too. That is how your own key is told from a friend's key that
  you signed.
- Export it again after you signed it. If the new key is in your account already, remove it and add this copy.
- Sign it before you revoke the old one, or before that ends. Revoke the old one afterwards, as `superseded`.
- A server for keys leaves out such signatures, so it has to be your account on GitHub, GitLab or Codeberg.

If the old key is lost or was stolen, nothing can show that the new one is yours. Sign the next release with it, put
its fingerprint where you had the old one, and tell people. They run `tagalong add` again and see both.

## A workflow that does it

GitHub builds the packages and keeps a record. You sign what it built, on your computer. Replace the two lines that
say so, and [pin the actions to commits](https://docs.github.com/en/actions/reference/security/secure-use).

```yaml
name: Release
on:
  push:
    tags: ["v*"]
permissions:
  contents: read
jobs:
  release:
    runs-on: ubuntu-24.04
    permissions:
      contents: write
      id-token: write # to sign the record
      attestations: write
    steps:
      - uses: actions/checkout@v7
      - run: ./version.sh "$GITHUB_REF_NAME" # yours: fail if this tag isn't the version in the project
      - run: ./build-packages.sh # yours: puts the packages into packages/
      - uses: actions/attest-build-provenance@v4
        with:
          subject-path: packages/*
      - run: gh release create "$GITHUB_REF_NAME" --verify-tag --draft --generate-notes packages/*
        env:
          GH_TOKEN: ${{ github.token }}
```

For a release, push the commit with the new version, and then, in the project's folder:

```
tagalong release v1.2.3
```

What needs you comes first: your editor asks what is new, gpg for your passphrase, and you say once whether to go on.
From there it goes by itself:

1. It waits until everything that GitHub runs for the commit went well. If something fails, no tag is pushed, so the
   version isn't lost.
2. It pushes the signed tag, and waits for the workflow above.
3. It checks each file in the draft against the record and the tag.
4. It adds `SHA256SUMS.asc`, a signed list of them all, and publishes the release. If the workflow made a list of its own,
   the signed one takes its place.

If it was interrupted, the same command goes on from there. `--notes FILE` takes what is new from a file, and `--yes`
leaves out the question. It needs [`gh`](https://cli.github.com), signed in once with `gh auth login`.

If you make and push the tag yourself, `tagalong sign https://github.com/you/project v1.2.3` does the rest from step 2 on.

With `--install-notes`, it also adds a few lines to the notes: the `tagalong add` command with your key, and how to check
a download without tagalong. They go to the end, right above the files, or to where the notes say `<!-- tagalong -->`.

If you don't want that step, leave out `--draft`. The packages then count as "built from a commit signed with this
key", which is as good for people with tagalong. Those without it have nothing to check with `gpg`.

tagalong's [own workflow](../.github/workflows/release.yml) is a longer example, for three package formats and two
kinds of processors.

## Between releases

`tagalong try you/project` installs what a workflow built from your newest commit. That is for yourself, and for
people who helped you find a problem and can now see whether it's gone. It only works on GitHub, and needs this:

- **Your commits are signed** with the same key as your releases: `git config commit.gpgsign true`.
  - The newest one that is signed counts. If newer ones aren't, tagalong says so and leaves them out.
  - A merge with the button on GitHub's website is signed by GitHub, not by you. Merge on your computer instead, or
    push a commit of your own after it.
- **A workflow builds packages for every push** (`on: push: branches: [main]`), and keeps them with
  `actions/upload-artifact`:

  ```yaml
        - uses: actions/upload-artifact@v7
          with:
            name: packages
            path: packages/*
            if-no-files-found: error
  ```

  - Runs for a pull request don't count, and neither do those that somebody started by hand.
  - Everything that runs for this push has to end well. So a commit that fails its tests isn't installed.
  - The files can be in folders and in several archives. If the name of an archive has the distribution in it
    (`packages-deb`, `arch` …), people download less.
- **The version** can be that of the last release or already that of the next one. The next release replaces both.

It proves about as much as a [build record](#2-built-from-a-commit-signed-with-this-key), but only GitHub's answer
says which files belong to the commit, and nothing that could be looked up later. If a machine of your own took part
in the build, people are told and asked.

## Look at it as others will

```
tagalong look https://github.com/you/project
```

It says for each package what the proof is, and what it brings that runs as root. It shows only what is for your own
distribution and processor; run it in a container for the others.

For a program or an agent, `--json` has the same:

| | |
|---|---|
| `tag` | the release it found |
| `passed_over` | what the server calls the latest release, if that is another one |
| `signer` | `fingerprint` and `name` of the key, or `null` |
| `why_unsigned` | what is missing, if `signer` is `null` |
| `packages[].proof` | `signed`, `build`, `release` or `checksum` |
| `packages[].as_root` | what runs as root, in words |

You are done when `signer` is your key and `proof` is `signed` or `build` for every package.

If you have an app, you can also ship a sandbox for it: see [Blocker's guide for
maintainers](https://github.com/shanefagan/blocker/blob/main/docs/policy.md#for-maintainers).

## When it refuses

| It says | It means |
|---|---|
| the tag … is only a name for a commit | It was made with `git tag`, not `git tag -s`. The next version repairs that; don't move a tag |
| … is by …, which isn't in the maintainer's account | The public key isn't there, or another key signed |
| … is signed with another key, …, than the one you trust | You have [a new key](#a-new-key), and the old one didn't sign it |
| … is by the right key, but for something else | A file was changed after you signed it. Sign the list last, after everything is built |
| … is signed, but … isn't in it | The list of checksums has to name every package |
| This one may not be from the maintainer | You signed the releases before. This one has no signature that counts, for the reason in front of it |
| nothing that is signed links the files to it | Your tag is signed, but there is no signature, record or immutable release for the files |
| GitHub's signed statement about … doesn't check out | The record is from another commit, tag or workflow. Often the step that attests is in a reusable workflow |
| … has no … for … It has … | No package for this distribution or processor, or the file has an unusual name |
| there is no checksum for … to compare it with | On GitLab or Codeberg: sign the package, or add a list of checksums |
| … is … Before, it was … | This release proves less than the one before: the workflow lost a step |
| … is signed with …, but you trust … | You used another key |
| the signed list has something other than checksums in it | Only lines from `sha256sum` may be in it |
| … is older than the … you have | The version in the package is lower than what is installed |
| … says it is version …, but its tag … isn't newer | The tag and the package don't have the same version |
| Its release says …, but this package is … | The tag has a higher version than the package. Your followers are asked each time, so give both the same one |
| none of the last … commits on … is signed with the key you trust | From `tagalong try`: see [between releases](#between-releases) |
| GitHub ran nothing for … | From `tagalong try`: no workflow ran when that commit was pushed. It may be too new (`--wait`), or was pushed together with newer ones |
| the workflows for … kept no files | From `tagalong try`: add `actions/upload-artifact`. GitHub deletes what it kept after 90 days, or sooner |
| … has no tag … yet | From `tagalong sign`: make the tag and push it first. That is what starts the workflow |
| nothing shows that … was built from … | From `tagalong release` or `sign`: a file in the draft has no build record. Attest every file that you upload |
