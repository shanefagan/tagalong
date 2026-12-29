# Apps from their maker's website

Some makers offer their app on a website of their own, and not in a repository. tagalong can follow those too, if two
things are there:

- a list of versions that a program can read (JSON),
- an **RPM with the maker's signature inside**. A checksum next to the download isn't enough. It comes from the same
  website, so whoever could change the file could change the checksum with it.

```
tagalong add https://proton.me/mail
```

From then on, it is like everything else that you follow: `check`, `update`, and the same key for every version.

| Your system | What you get |
|---|---|
| Fedora, openSUSE | the maker's RPM |
| Arch | an Arch package that tagalong makes from the files in that RPM, after checking it |
| Debian, Ubuntu | nothing yet: the signature is in the RPM, and hardly any maker signs a `.deb` |

The Arch package has the maker's files as they are, and the names of what they need on Arch. An RPM that has scripts to
run when it is installed is refused, since those are for another distribution. So is one with files in folders that
Arch doesn't have.

## Which ones

tagalong knows these:

| | |
|---|---|
| `https://proton.me/mail` | Proton Mail, signed since 1.16.0 |

Proton Pass and Proton Authenticator have such lists as well, but their RPMs have no signature.

## Describe another one

Put a file like [this one](../apps/proton-mail.toml) into `~/.config/tagalong/apps/`. It only describes, and nothing in
it is run.

| | |
|---|---|
| `website` | the app's page. This is the address for `tagalong add` |
| `package` | the name of the package, as in the RPM |
| `machine` | the processor it is for: `x86_64` or `aarch64` |
| `key` | the fingerprint of the key that signs the RPM. Compare it with a second place if you can |
| `key-file` | where the key itself is |
| `versions.address` | the list of versions |
| `versions.list` | the name of the list in it, with an entry for each version |
| `versions.version`, `versions.day` | in an entry, the names of the version and of its day (which may be left out) |
| `versions.files`, `versions.file` | in an entry, the name of the list of files, and in that the name of the address |
| `versions.only` | what an entry has to have, so that early versions are left out |
| `arch.depends` | the packages it needs, by their names on Arch |
| `arch.conflicts` | packages on Arch that have the same files |

`tagalong look https://…` then shows what it would do. If it works, others will want it too: send it as a pull request.
What these files look like may still change.
