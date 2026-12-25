# tagalong

Follows GitHub repositories you choose, checks who made their packages, and hands them to pacman, apt, dnf or
zypper. For projects that publish packages in their releases, but aren't in any distribution.

```
$ tagalong add shanefagan/chimp
shanefagan/chimp v0.10.2
  chimp 0.10.2-1: released under a tag signed with this key
    · the service chimp runs in your session
    · nothing in it runs as root by itself
    · apps: Chimp Loop, Chimp
    · commands: chimp, chimp-loop, chimpd
  key 351B B1F4 2821 DB17 E815 0A8F 4E29 164D 00A8 5202
      Shane Fagan <shane@performativenonsense.com>
  GitHub says this key is the maintainer's. Compare it with their website if you can.
Trust this key for this repository from now on? [y/N]
```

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

With Rust and [just](https://just.systems): `just install`, then `just daily` for a check once a day with a
notification. Without just, `cargo install --path . --locked`.

## What is checked

1. The file is the one that was uploaded: its SHA-256, and the release's `SHA256SUMS` if there is one.
2. GitHub signed a statement that links the file to one exact tag (an
   [immutable release](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)),
   or also to the commit and the workflow it was built from
   ([build attestation](https://docs.github.com/en/actions/concepts/security/artifact-attestations)).
3. The maintainer's OpenPGP key signed that tag. It is the key you accepted when you added the repository.

So somebody who takes over the GitHub account can't give you an update: they don't have the key.

After that it is strict. It refuses a release that is signed with another key or not at all, that can be checked
less well than the one before, or that is older than what you have, and a repository that only has the name of the
one you followed. Root copies each file and compares it again before the package manager gets it.

A project without signed tags is refused, unless you add it with `--allow-unsigned`.

## What a package brings

A package can do anything on your system when it is installed, so you see first what it brings that runs as root, or
acts without being started: services and which of root's rights they have, install scripts, setuid programs, polkit and
sudo rules, udev rules, kernel modules, other package sources, and what starts with your session.

```
$ tagalong look shanefagan/bpfrag
shanefagan/bpfrag v0.19.4
  bpfrag 0.19.4-1: released under a tag signed with this key
    ⚠ the service bpfrag runs as root, with these of its rights: run code in the kernel, read every file, …
    ⚠ a script runs as root when it's installed, updated or removed (41 lines)
    · command: bpfrag
    The script:
    │ …
```

For an update you see only what the installed version doesn't have. If something in it runs as root, or a service gets
more rights or gives up limits, you are asked before anything is installed.

**What it can't tell you** is whether the maintainer is honest, or whether their program is safe. It reads what a package
says about itself, not what its programs do when they run.

## Private repositories

```
$ tagalong login shanefagan
To read shanefagan's private repositories, GitHub wants a token. Make one here:

  https://github.com/settings/personal-access-tokens/new?name=tagalong-shanefagan&…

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
supported yet. A private repository needs signed tags and immutable releases, or `--allow-unsigned`.

## For maintainers

Publish your packages (`.pkg.tar.zst`, `.deb`, `.rpm`) in GitHub releases, and

- sign your tags: `git tag -s v1.2.3`, with your public key in your GitHub account
- turn on *immutable releases* in the repository's settings
- better still, add `actions/attest-build-provenance` to the workflow that builds the packages

Then put your key's fingerprint into your README, where it can be compared:

```
tagalong add you/project --key 351BB1F42821DB17E8150A8F4E29164D00A85202
```

## Limits for now

- Tags signed with SSH or X.509 aren't supported, only OpenPGP.
- Image-based systems (Silverblue, Bazzite) aren't supported.
- No account or token is needed for public repositories. GitHub does limit how much one internet connection may ask
  its API in an hour (60 questions). `check` doesn't use it for them; adding or updating a repository takes about six.
  If you need more, set `GITHUB_TOKEN`.

MIT licence.
