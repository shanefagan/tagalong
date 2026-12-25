# tagalong

Follows GitHub repositories you choose, checks who made their packages, and hands them to pacman, apt, dnf or
zypper. For projects that publish packages in their releases, but aren't in any distribution.

```
$ tagalong add jo/clipboard
jo/clipboard v1.4.0
  clipboard 1.4.0-1: built from a commit signed with this key
    · the service clipboard runs in your session
    · nothing in it runs as root by itself
    · app: Clipboard
    · command: clipboard
  key 0123 4567 89AB CDEF 0123 4567 89AB CDEF 0123 4567
      Jo Example <jo@example.org>
  GitHub says this key is the maintainer's. Compare it with their website if you can.
Trust this key for this repository from now on? [y/N]
```

You are asked once for each maintainer: the next repository of theirs that is signed with the same key just works.

| | |
|---|---|
| `tagalong add owner/name` | follow a repository, and install its package if it isn't there |
| `tagalong check` | say what has a newer release (exit status 10 if anything has) |
| `tagalong update` | check and install newer releases (`--dry-run`: only check) |
| `tagalong look owner/name` | say what its packages would bring, without following or installing anything |
| `tagalong list` | what you follow, and whose key you trust for it |
| `tagalong remove owner/name` | stop following it; the package stays |
| `tagalong login owner` | keep a token that reads their private repositories (`logout` forgets it) |

It installs nothing itself: your package manager does, asks as usual, and knows the package afterwards.

## Install

Take the package for your system from the [newest release](https://github.com/shanefagan/tagalong/releases/latest) and
install it with `pacman -U`, `apt install ./…` or `dnf install ./…`. Then let it follow itself:

```
tagalong add shanefagan/tagalong --key 351BB1F42821DB17E8150A8F4E29164D00A85202
```

From then on `tagalong update` updates tagalong too. For a check once a day with a notification:

```
systemctl --user enable --now tagalong.timer
```

It also builds with Rust and [just](https://just.systems): `just install`. That one isn't updated by itself.

## What is checked

Every file is compared with its SHA-256, from GitHub and from the release's `SHA256SUMS` if there is one. Then it needs
one of these, best first. The key is the one you accepted when you added the repository.

| `tagalong` says | |
|---|---|
| signed with this key | the maintainer's OpenPGP key signed the file, or the release's list of checksums |
| built from a commit signed with this key | the key signed the tag, and GitHub signed which commit and workflow the file was [built from](https://docs.github.com/en/actions/concepts/security/artifact-attestations) |
| released under a tag signed with this key | the key signed the tag, and GitHub signed that the file belongs to it (an [immutable release](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)) |

Somebody who takes over the GitHub account can't give you an update with the first two: they don't have the key. The
third one is weaker. They could put a file of their own under a newer signed tag that has no immutable release yet, or
under one that they copied from another repository of the same maintainer.

After that it is strict. It refuses a release that is signed with another key or not at all, that can be checked
less well than the one before, or that is older than what you have, and a repository that only has the name of the
one you followed. Root copies each file and compares it again before the package manager gets it.

A project that signs nothing is refused, unless you add it with `--allow-unsigned`. When it starts to sign, add it again.

## What a package brings

A package can do anything on your system when it is installed, so you see first what it brings that runs as root, or
acts without being started: services and which of root's rights they have, install scripts, setuid programs, polkit and
sudo rules, udev rules, kernel modules, other package sources, and what starts with your session.

```
$ tagalong look jo/netwatch
jo/netwatch v0.3.1
  netwatch 0.3.1-1: released under a tag signed with this key
    ⚠ the service netwatch runs as root, with these of its rights: run code in the kernel, change the network
    ⚠ a script runs as root when it's installed, updated or removed (12 lines)
    · command: netwatch
    The script:
    │ …
```

For an update you see only what the installed version doesn't have. If something in it runs as root, or a service gets
more rights or gives up limits, you are asked before anything is installed.

**What it can't tell you** is whether the maintainer is honest, or whether their program is safe. It reads what a package
says about itself, not what its programs do when they run.

## Private repositories

```
$ tagalong login jo
To read jo's private repositories, GitHub wants a token. Make one here:

  https://github.com/settings/personal-access-tokens/new?name=tagalong-jo&…

The form is filled in, so that it can only read. Choose the repositories under "Repository access".
The token (it isn't shown when you paste it):
```

After that `add`, `check` and `update` work as with public ones, and with the same checks. The token goes into your
keyring (or on a system without one into a file only you can read), to GitHub's API, and nowhere else. It isn't used
for public repositories. A token of this kind is for one owner; do the same for the next one. When it ends, the daily
check tells you. If you are only a collaborator in somebody's repository, GitHub doesn't offer this kind; one of the
old kind works too, but may do more than read.

In a script or on a server, `tagalong login owner < file` does it without questions, or set `GITHUB_TOKEN`, which is
then used for everything.

GitHub's build attestations are only for public repositories, unless you pay for its Enterprise plan, and those aren't
supported yet. A private repository needs a signed `SHA256SUMS`, or signed tags and immutable releases.

## For maintainers

Publish your packages (`.pkg.tar.zst`, `.deb`, `.rpm`) in GitHub releases, with your public key in your GitHub account.

If you build them yourself, sign the list of their checksums and upload both files with them:

```
sha256sum *.pkg.tar.zst *.deb *.rpm > SHA256SUMS
gpg --armor --detach-sign SHA256SUMS
```

If GitHub builds them, sign your tags (`git tag -s v1.2.3`) and add `actions/attest-build-provenance` to the workflow
that builds the packages. Don't give the workflow your key to sign with: whoever gets into the account would have it too.

Either way, turn on *immutable releases* in the repository's settings. Nothing can be added to one afterwards, so upload
everything to a draft and publish that.

Then put your key's fingerprint into your README, where it can be compared:

```
tagalong add you/project --key 0123456789ABCDEF0123456789ABCDEF01234567
```

## Limits for now

- Only OpenPGP signatures count, not those made with SSH, X.509, minisign or cosign.
- Image-based systems (Silverblue, Bazzite) aren't supported.
- No account or token is needed for public repositories. GitHub does limit how much one internet connection may ask
  its API in an hour (60 questions). `check` doesn't use it for them; adding or updating a repository takes about six.
  If you need more, set `GITHUB_TOKEN`.

MIT licence.
