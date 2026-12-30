# tagalong

Follows repositories you choose on GitHub, GitLab or Codeberg, checks who made their packages, and hands them to
pacman, apt, dnf or zypper. For projects that publish packages in their releases, but aren't in any distribution, and
for your own: push a tag, and install what comes out of it.

```
$ tagalong add https://github.com/shanefagan/bpfrag
github.com/shanefagan/bpfrag v0.19.5
  bpfrag 0.19.5-1: released under a tag signed with this key
    ⚠ the service bpfrag runs as root, with these of its rights: run code in the kernel, read every file, …
    ⚠ a script runs as root when it's installed, updated or removed (13 lines)
    · command: bpfrag
  key 351B B1F4 2821 DB17 E815 0A8F 4E29 164D 00A8 5202
      Shane Fagan <shane@performativenonsense.com>
  GitHub says this key is the maintainer's. Compare it with their website if you can.
Trust this key for this repository from now on? [y/N]
```

You are asked once for each maintainer: the next repository of theirs that is signed with the same key just works.

| | |
|---|---|
| `tagalong add ADDRESS` | follow a repository, and install its package if it isn't there |
| `tagalong check` | say what has a newer release (exit status 10 if anything has) |
| `tagalong update` | check and install newer releases (`--dry-run`: only check; `--wait`: until there is one) |
| `tagalong look ADDRESS` | say what its packages would bring, without following or installing anything |
| `tagalong try owner/name` | install what was built from its newest commit, before there is a release, see [below](#before-there-is-a-release) |
| `tagalong completions fish` | what a shell needs for Tab, also for `bash` and `zsh`. The packages bring it, and `man tagalong` |
| `tagalong list` | what you follow, and whose key you trust for it |
| `tagalong versions name` | the versions there are, and which one you have |
| `tagalong pin name 1.9.5` | get this version, also if it's older, and stay with it (`unpin` ends that), see [below](#staying-with-a-version) |
| `tagalong remove owner/name` | stop following it; the package stays |
| `tagalong login https://github.com/owner` | keep a token that reads their private repositories, on GitLab and Codeberg too (`logout` forgets it) |
| `tagalong release v1.2.3` | for your own project: a whole release with one command, see [below](#for-maintainers) |
| `tagalong skill` | print a skill for AI coding agents, see [below](#your-own-projects) |

The address is the one in your browser, such as `https://github.com/owner/name` or `https://gitlab.com/group/project`.
For what you follow already, its end is enough: `tagalong update owner/name`.

`look`, `check` and `list` have `--json` for programs, and [what stays the same](docs/stable.md) says what those can
rely on. It installs nothing itself: your package manager does, asks as
usual, and knows the package afterwards.

## Install

The first time, you install it yourself. Download the package for your system from the
[newest release](https://github.com/shanefagan/tagalong/releases/latest), and in the folder it is in now:

| | |
|---|---|
| Arch | `sudo pacman -U ./tagalong-*.pkg.tar.zst` |
| Debian, Ubuntu | `sudo apt install ./tagalong_*.deb` |
| Fedora | `sudo dnf install ./tagalong-*.rpm` |
| openSUSE | `sudo zypper install --allow-unsigned-rpm ./tagalong-*.rpm` |

Then let it follow itself:

```
tagalong add https://github.com/shanefagan/tagalong --key 351BB1F42821DB17E8150A8F4E29164D00A85202
```

From then on `tagalong update` updates tagalong too. For a check once a day with a notification:

```
systemctl --user enable --now tagalong.timer
```

It also builds with Rust and [just](https://just.systems): `just install`. That one isn't updated by itself.

To check the first package yourself, take `SHA256SUMS.asc` from the same page. It has the checksums of all of them, and
a signature:

```
curl https://github.com/shanefagan.gpg | gpg --import
gpg --verify SHA256SUMS.asc
sha256sum -c --ignore-missing SHA256SUMS.asc
```

### Several versions at the same time

Many projects look after more than one version. What GitHub or GitLab call the *latest* release is then often only the
last one that came out, such as 1.9.5 a week after 2.1. tagalong goes by the version instead, and leaves out what
isn't finished yet.

### Staying with a version

A new version may break something that you need, or you may not want the next big one yet:

| | |
|---|---|
| `tagalong versions blocker` | which there are |
| `tagalong pin blocker` | stay with what you have now |
| `tagalong pin blocker 0.42.0` | get exactly 0.42.0, and stay there |
| `tagalong pin blocker 0.40` | get the newest of 0.40, and what is still to come in it: 0.40.2, but not 0.43 |
| `tagalong unpin blocker` | go on with the newest |

What you choose is checked like an update, only that it may be older. If it proves less than what you have, because its
maintainer signed less at that time, you are asked. An older version also has the holes that were closed since, so
`check` and `list` go on telling you what the newest one is, and the daily check says once that there is a newer one.

If you don't have it yet, `tagalong add ADDRESS --series 0.40` begins with that.

### When there won't be any more updates

A project that ended looks just like one that has nothing new. So once a week, tagalong asks whether the maintainer
archived the repository, and whether the series you stay with had no release for half a year while newer versions came
out. `check`, `update` and `list` say so, and the daily check shows one notification. What you do about it is up to you.

## What is checked

Your package manager checks what comes from a repository, but hardly what you give it as a file. apt doesn't look for
a signature on one, dnf only if you change its settings, and pacman only if it lies next to the file. So tagalong
checks first, in the same way on every distribution, and hands over only what passed.

Every file is compared with its SHA-256, from GitHub and from the release's `SHA256SUMS`, where there is one. Then it
needs one of these, best first. Outside of GitHub there is only the first. The key is the one you accepted when you
added the repository.

| `tagalong` says | |
|---|---|
| signed with this key | the maintainer's OpenPGP key signed the file, or the release's list of checksums |
| built from a commit signed with this key | the key signed the tag, and GitHub signed which commit and workflow the file was [built from](https://docs.github.com/en/actions/concepts/security/artifact-attestations) |
| released under a tag signed with this key | the key signed the tag, and GitHub signed that the file belongs to it (an [immutable release](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)) |

Somebody who takes over the maintainer's account can't give you an update with the first two: they don't have the key.
The third one is weaker. They could put a file of their own under a newer signed tag that has no immutable release
yet, or under one that they copied from another repository of the same maintainer.

With none of the three can you be sure that there isn't something newer. Somebody with the account can delete a release,
or put an old package, with its real signature, into one with a higher number. For the second, tagalong shows both
numbers and asks.

After that it is strict. It refuses a release that is signed with another key or not at all, that can be checked less
well than the one before, or that is older than what you have, and a repository that only has the name of the one you
followed. Root copies each file and compares it again before the package manager gets it.

A project that signs nothing is refused, unless you add it with `--allow-unsigned`. When it starts to sign, add it
again.

### When a maintainer's key changes

Before every update and with every `check`, tagalong looks for a newer copy of each key you trust: in the maintainer's
account, and on [keys.openpgp.org](https://keys.openpgp.org), the public server for keys. That server learns which
keys you ask about, and nothing else. Changes only count if the key itself signed them, so it doesn't matter who hands
them out.

- **Renewed**, or with a new subkey: it goes on without a word.
- **Revoked**, because somebody else may have it: you get a notification, and nothing with that key is installed any
  more. What you installed lately may not be the maintainer's either, so ask them. Your tagalong keeps this in mind,
  even if whoever has the key takes the revocation off the servers again.
- **Replaced** by a new key: what the old one signed before still counts. If the old key signed the new one, `update`
  shows you both and asks once. Otherwise anybody could have made the new one, so you compare it with the maintainer's
  website, and add the repository again.
- **Gone** from the account without a word: you are asked before the next update.

## What a package brings

A package can do anything on your system when it is installed, so you see first what it brings that runs as root, or
acts without being started: services and which of root's rights they have, install scripts, setuid programs, polkit
and sudo rules, udev rules, kernel modules, other package sources, and what starts with your session.

```
$ tagalong look https://github.com/shanefagan/blocker --package blocker-core
github.com/shanefagan/blocker v0.42.0
  blocker-core 0.42.0-1: built from a commit signed with this key
    ⚠ the service blocker-netmon runs as root, with these of its rights: run code in the kernel, …
    ⚠ the service blockerd runs as root, with these of its rights: load kernel modules, read and change every file, …
    ⚠ a script runs as root when it's installed, updated or removed (24 lines)
    · the service blocker-log-digest runs in your session
    · commands: blocker-bwrap-exec, blocker-mcp, blockerctl
    The script:
    │ …
```

For an update you see only what the installed version doesn't have. If something in it runs as root, or a service gets
more rights or gives up limits, you are asked before anything is installed.

**What it can't tell you** is whether the maintainer is honest, or whether their program is safe. It reads what a
package says about itself, not what its programs do when they run.

With [Blocker](https://github.com/shanefagan/blocker) installed, you can run a new app in a sandbox from the start.
After `add`, tagalong shows the one Blocker makes from what the package contains: what the app gets, what it doesn't,
and how to turn it on. Nothing is turned on by itself. After `update` you hear about it only if the new version wants
more than you let it have.

## Your own projects

Push a signed tag, and have the packages that GitHub builds from it on your computer when they are ready:

```
git tag -s v1.2.3 -m "What is new"
git push origin v1.2.3
tagalong update you/project --wait
```

It says what runs meanwhile. If a workflow fails, it stops and gives you the link to it.

### Before there is a release

To use something for a while before you release it, push it, and install what GitHub's workflows built from it:

```
git push
tagalong try you/project --wait
```

This takes the newest commit that is signed with the key you trust, and the packages that its workflows kept. The next
release takes its place, even if it has the same version. `tagalong try you/project --back` goes back to the last one
right away.

It works with every project you follow on GitHub, if its workflows keep packages: when a maintainer writes "this is
fixed, can you try it?", you can. Nothing of this kind is ever installed unless you ask for it.

GitHub only gives these files to somebody who is signed in, even if the repository is public. tagalong uses the token
of [`gh`](https://cli.github.com) for that, or the one from `tagalong login`.

Your coding agent can do this too, and set up a project for it. Give it the skill:

```
mkdir -p ~/.claude/skills/tagalong
tagalong skill > ~/.claude/skills/tagalong/SKILL.md
```

(That is the folder for Claude Code; others have their own.) The skill leaves to you which keys to trust, and your
password.

## GitLab, Codeberg and others

They work the same, with their address: `tagalong add https://gitlab.com/group/project`. So does your own GitLab or
Forgejo server.

GitLab and Forgejo don't sign anything about the files in a release. So there the maintainer has to: a signature on
the package, or on the list of checksums (`SHA256SUMS`, `release.sha256` …). The key comes from the maintainer's
account. Groups have none, and some publish their key on their website instead; download it, and use `--key FILE`.

## Apps from their maker's website

Some makers have their app only on their own website, with a list of versions and a signed RPM. tagalong follows those
too, and on Arch it makes an Arch package from the RPM after checking it: `tagalong add https://proton.me/mail`.
[Which ones it knows, and how to describe another one](docs/apps.md).

## Private repositories

```
$ tagalong login https://github.com/jo
To read jo's private repositories, GitHub wants a token. Make one here:

  https://github.com/settings/personal-access-tokens/new?name=tagalong-jo&…

The form is filled in, so that it can only read. Choose the repositories under "Repository access".
The token (it isn't shown when you paste it):
```

After that `add`, `check` and `update` work as with public ones, and with the same checks. The token goes into your
keyring (or on a system without one into a file only you can read), to the server it is from, and nowhere else. For
public repositories only `tagalong try` uses it. A token is kept for one owner; do the same for the next one. When it
ends, the daily check tells you. If you are only a collaborator in somebody's repository, GitHub doesn't offer this
kind; one of the old kind works too, but may do more than read.

It is the same with `tagalong login https://gitlab.com/group`, Codeberg, and your own GitLab or Forgejo server. It says
which rights the token needs there, which are only ever for reading.

In a script or on a server, `tagalong login https://github.com/owner < file` does it without questions, or set
`GITHUB_TOKEN`, which is then used for everything.

GitHub's build attestations are only for public repositories, unless you pay for its Enterprise plan, and those aren't
supported yet. A private repository needs a signed `SHA256SUMS`, or signed tags and immutable releases.

## For maintainers

[What tagalong expects of a repository](docs/your-repository.md) has all of it, with a workflow to copy. In short:

- Publish packages (`.pkg.tar.zst`, `.deb`, `.rpm`) in releases, and sign your tags: `git tag -s v1.2.3`.
- Have your public key in your account, and its fingerprint in your README, where it can be compared.
- If GitHub builds the packages, add `actions/attest-build-provenance` to the workflow. That is enough for tagalong.
- To have a signature that anybody can check without tagalong, let the workflow stop at a draft, and make your releases
  with one command, in the project's folder:

  ```
  tagalong release v1.2.3 --install-notes
  ```

  Your editor asks what is new, gpg for your passphrase, and you are asked once whether to go on. Then you can do
  something else. It waits until the commit passed its checks, pushes the tag, waits for the packages, checks that each
  was built from your tag, adds one signed list of their checksums, and publishes. A notification says when it's done.
  With `--install-notes`, the page also says how to install your project and keep it up to date.
- If you build them yourself, or aren't on GitHub, sign the list of their checksums, and upload `SHA256SUMS.asc`:
  `sha256sum *.pkg.tar.zst *.deb *.rpm > SHA256SUMS`, `gpg --clearsign SHA256SUMS`.

Never give your key to a workflow. Whoever gets into the account would have it too.

If your app should run in a sandbox, put one for
[Blocker](https://github.com/shanefagan/blocker/blob/main/docs/policy.md#for-maintainers) into the package. It counts
once a user accepts it.

## Limits for now

- Only OpenPGP signatures count, not those made with SSH, X.509, minisign or cosign.
- Image-based systems (Silverblue, Bazzite) aren't supported.
- No account or token is needed for public repositories, except to `try` something that isn't released. GitHub does
  limit how much one internet connection may ask its API in an hour (60 questions). `check` doesn't use it for them;
  adding or updating a repository takes about six. If you need more, set `GITHUB_TOKEN`.

MIT licence. The packages also have the licences of the libraries that are part of the program.
