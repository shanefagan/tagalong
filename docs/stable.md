# What stays the same

From 1.0 on, what is on this page keeps working in every 1.x. Something new may be added at any time. Something is
only removed, renamed or given another meaning in 2.0.

`tests/data/stable.json` records it, and a test fails when something in it is gone. Another one opens the files that
each version since 0.1 wrote.

## Commands

The commands and their options, and the exit status:

| | |
|---|---|
| 0 | done, or nothing to do |
| 1 | something went wrong, was refused, or you said no |
| 2 | the command or an option doesn't exist |
| 10 | from `check`: there are updates, and nothing went wrong |

An address may always be given as it is in the browser, and for something that you follow the end of it is enough.

What the commands print for people changes with every release. Scripts should use `--json`.

## JSON

The fields keep their names, places and types. A field that doesn't apply is `null`. Skip what you don't know, since
there may be more fields, and more values.

**`tagalong check --json`**

| | |
|---|---|
| `updates[]` | `repo`, the version you have (`installed`) and the `newest`, and `trying` as below |
| `failed[]` | `repo`, and `why` it couldn't be checked |
| `revoked[]` | keys that don't count any more: `key`, `day`, `why`, and the `repos` you trust it for |
| `over[]` | what gets no more updates: `repo`, and `what`: `archived`, `series`, or `pinned`. For a series there are also the `series`, its `last` version, its day (`since`), and the `newest` version. For something `pinned`, the `newest` one is what you pass by |

**`tagalong list --json`** is a list with one entry for each repository:

| | |
|---|---|
| `repo`, `private` | its address without `https://`, and whether it needs a token |
| `packages[]` | `name`, and the version that is `installed` |
| `series` | the versions that you stay with: `1.9`, or only one with `=1.9.5` |
| `key`, `signed_by` | the fingerprint of the key you trust, and the name in it. `null`: you allowed it without one |
| `proof` | how well its files could be checked: `signed`, `build`, `release` or `checksum` |
| `revoked` | the day on which the key was revoked |
| `trying` | the commit, if what you have is from `tagalong try` |

**`tagalong versions NAME --json`**

| | |
|---|---|
| `repo`, `series` | its address, and what you stay with, as above |
| `versions[]` | the last releases, the highest `version` first, with its `tag` and the `day` it came out |
| `versions[].finished` | whether it's neither a pre-release nor called something like `-rc.1` |
| `versions[].installed`, `versions[].for_this_system` | whether you have it, and whether there is a package that would fit |

**`tagalong look ADDRESS --json`**

| | |
|---|---|
| `repo`, `archived` | its address, and whether its maintainer closed it |
| `tag`, `passed_over` | the release it found, and what the server calls the latest one, if that is another |
| `signer` | the `fingerprint` and the `name` of the key |
| `why_unsigned` | what is missing, if `signer` is `null` |
| `packages[]` | `name`, `version`, `sha256`, `proof` as above, the names of its `apps` and `commands`, and its install `script` |
| `packages[].as_root`, `packages[].in_your_session` | what acts by itself, in words |

Sentences are for reading, and change: `why`, `why_unsigned`, `as_root` and `in_your_session`.

## Your files

Every 1.x opens `~/.config/tagalong` as any earlier version left it, with what you follow and the keys you trust.
Going back to an older version isn't tested.

Other programs may read `repos.toml` there. For each `[[repo]]`, `repo` and `packages` stay as they are, and so do the
names of the other fields. Only tagalong should write it.

## What a repository needs

A repository that works with 1.0 as [the guide](your-repository.md) describes it works with every 1.x: the names of
the packages, the list of checksums, and what counts as a proof.

There is one exception. If something turns out to be unsafe, such as a hash that can be forged by then, it stops
counting right away.

## What may change

Everything else: the text of messages, what is in `~/.cache/tagalong`, how root is asked for its part, and the skill
for agents.
