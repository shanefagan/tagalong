# Security policy

## Reporting a vulnerability

Please don't open a public issue. Report it through [GitHub's security
advisories](https://github.com/shanefagan/tagalong/security/advisories/new) or by email to
`shane@performativenonsense.com`, with the version (`tagalong --version`), your distribution, and how to reproduce it.
You can expect a first answer within 72 hours. The latest release gets fixes.

## What counts

tagalong decides which packages your package manager gets. So these are holes, whoever makes them possible:

- a package is installed that the key you trust didn't sign, or that proves less than tagalong says it does
- somebody with the maintainer's account, but without their key, gets a file of their own to you as an update.
  The one known way is described [in the README](README.md#what-is-checked): under "released under a tag signed with
  this key"
- a key goes on counting after its revocation could be found
- another package than the one that was checked is installed, or an older version than the one you have, unless you
  asked for that with `tagalong try`
- `tagalong try` installs something that GitHub didn't build from a commit signed with the key you trust, or doesn't say
  that a machine of somebody else took part
- what a repository or a package contains runs or changes something before you agree to install it, or changes what you
  see when you are asked
- a token goes to any other server than the one it is from
- a new key counts without your yes, or tagalong says that the old one signed it when it didn't
- a user without root's rights gets them

## What doesn't

- **A maintainer who means harm.** Their key signs whatever they want. tagalong shows what a package says about itself,
  not what its programs do.
- **A thief who has the key**, until its revocation can be found. If both servers can't be reached, an update goes on,
  and says so.
- **Something that runs as you already.** It can change `~/.config/tagalong`, and wait for you to type your password.
- **`--allow-unsigned`.** It does what it says.

A report that something in a package should be shown, and isn't, is welcome as an ordinary issue.

## How it is built

- Files are downloaded and checked as you. Root only copies them, compares each copy's SHA-256 with the one that was
  checked, and starts the package manager. It reads their versions, to know what to ask it for.
- An Arch package that is made from an RPM is made as you, after the signature inside the RPM was checked, and only from
  what that signature covers.
- For a signed package, nothing looks into the file before its proof is known to be as good as the last one.
- The parts that decide are [`src/keys.rs`](src/keys.rs) (whose signature it is, and whether the key may still sign),
  [`src/proof.rs`](src/proof.rs) (from a file to a signed tag), [`src/rpm.rs`](src/rpm.rs) (the signature inside an
  RPM), [`src/follow.rs`](src/follow.rs) (what may be installed) and `install_checked` in
  [`src/package.rs`](src/package.rs) (as root).
- Its own releases are signed as it expects from others. See
  [the README](README.md#install) for the key.
