//! Who is behind a file.
//!
//! The short way: the maintainer's OpenPGP key signed the file, or a list of checksums with the file in it.
//!
//! The long one, from the file back to a person:
//!
//! 1. A statement signed by GitHub names the file's SHA-256, and either the tag it was released under
//!    (`Release`) or also the commit and the workflow it was built from (`Build`).
//! 2. The tag's own text and signature hash to the object that the statement names, so GitHub's API can't
//!    show another one.
//! 3. The maintainer's OpenPGP key signed that text, which names the tag and the commit.
//!
//! Someone who takes over the GitHub account can do 1, but not 3. For `Release` that leaves a gap: they can put
//! their file under a signed tag that has no immutable release yet. `Build` and `Signed` don't have it.

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use sigstore_trust_root::{SigstoreInstance, TrustedRoot, TufConfig};
use sigstore_verify::types::{Bundle, Sha256Hash};
use sigstore_verify::{VerificationPolicy, verify};

use crate::forges::split;
use crate::github::{Commit, Forge, GitHub, Repo, TagRef};
use crate::keys::{Signer, who_signed_file};

const RELEASED_BY: &str = "https://dotcom.releases.github.com";
const ACTIONS: &str = "https://token.actions.githubusercontent.com";

/// How much is known about a file, least first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    /// GitHub has the same file. Nobody signed for it.
    Checksum,
    /// It was released under a tag that the pinned key signed.
    Release,
    /// It was built from the commit under a tag that the pinned key signed.
    Build,
    /// The pinned key signed the file itself, or its checksum.
    Signed,
}

impl Level {
    pub fn words(self) -> &'static str {
        match self {
            Level::Checksum => "not signed, only a checksum",
            Level::Release => "released under a tag signed with this key",
            Level::Build => "built from a commit signed with this key",
            Level::Signed => "signed with this key",
        }
    }

    /// Whether this proves less. The two best ones are as good as each other.
    pub fn is_less_than(self, other: Level) -> bool {
        self < other && !(self == Level::Build && other == Level::Signed)
    }
}

/// The certificates that GitHub and Sigstore sign with. They change every few months.
pub struct Trust {
    pub github: TrustedRoot,
    pub public: TrustedRoot,
}

impl Trust {
    pub fn fetch(net: &GitHub, cache: &std::path::Path) -> Result<Self> {
        // Each in a folder of its own: they would take the other's older files for their own.
        let get = |instance: SigstoreInstance, name: &str| {
            let config = TufConfig::for_instance(instance).with_cache_dir(cache.join(name));
            // Without a connection, the ones from last time do until they expire.
            net.block_on(TrustedRoot::from_tuf(config.clone()))
                .or_else(|_| net.block_on(TrustedRoot::from_tuf(config.offline())))
                .ok()
                .with_context(|| {
                    let from = instance.tuf_url().trim_start_matches("https://");
                    format!("the certificates to check signatures with can't be fetched from {from}, and there are no current ones from before")
                })
        };
        Ok(Self {
            github: get(SigstoreInstance::GitHub, "github")?,
            public: get(SigstoreInstance::PublicGood, "sigstore")?,
        })
    }
}

#[derive(Debug)]
pub enum TagCheck {
    Signed {
        by: Signer,
        tag: String,
        commit: String,
    },
    /// Why there is no signature that can be checked. Not a wrong one: that is an error.
    Unsigned(String),
}

/// The ID that git gives to this text, of the same kind as another one. Since December 2026 a repository on GitHub can
/// have either.
fn id(kind: &str, text: &str, like: &str) -> String {
    let object = format!("{kind} {}\0{text}", text.len());
    match like.len() {
        64 => hex::encode(Sha256::digest(object)),
        _ => hex::encode(Sha1::digest(object)),
    }
}

/// Who signed a commit, if it is by one of these keys (armored).
pub fn check_commit(commit: &Commit, keys: &str) -> Result<Option<Signer>> {
    if !commit.signature.starts_with("-----BEGIN PGP SIGNATURE-----") {
        return Ok(None);
    }
    let short = commit.short();
    // git keeps the signature at the end of the head, and each of its lines after the first starts with a space
    let (head, words) = commit.text.split_once("\n\n").with_context(|| format!("the commit {short} has no head"))?;
    let name = if commit.sha.len() == 64 { "gpgsig-sha256" } else { "gpgsig" };
    let signature = commit.signature.trim_end().replace('\n', "\n ");
    let id = id("commit", &format!("{head}\n{name} {signature}\n\n{words}"), &commit.sha);
    ensure!(id == commit.sha, "the commit {short} isn't what its ID says");
    who_signed_file(commit.text.as_bytes(), commit.signature.as_bytes(), keys)
        .with_context(|| format!("the commit {short}"))
}

/// Reads a tag and checks its signature against `keys` (armored). With a pinned key, only that one counts.
pub fn check_tag(name: &str, tag: &TagRef, keys: &str, pinned: Option<&str>) -> Result<TagCheck> {
    let tag = match tag {
        TagRef::Annotated(tag) => tag,
        TagRef::Light => {
            return Ok(TagCheck::Unsigned(format!("the tag {name} is only a name for a commit, so nobody signed it")));
        }
        TagRef::Useless(server) => {
            return Ok(TagCheck::Unsigned(format!(
                "nobody signed the files, and {server} can't say which tag they belong to"
            )));
        }
    };
    if tag.signature.is_empty() {
        return Ok(TagCheck::Unsigned(format!("the tag {name} isn't signed")));
    }
    if !tag.signature.starts_with("-----BEGIN PGP SIGNATURE-----") {
        return Ok(TagCheck::Unsigned(format!(
            "the tag {name} is signed with something other than OpenPGP, which isn't supported yet"
        )));
    }
    let id = id("tag", &format!("{}{}", tag.text, tag.signature), &tag.sha);
    ensure!(id == tag.sha, "the tag {name} isn't what its ID says");

    let by = who_signed_file(tag.text.as_bytes(), tag.signature.as_bytes(), keys);
    let by = by.with_context(|| format!("the tag {name}"))?;
    let Some(by) = by else {
        match pinned {
            Some(key) => bail!("the tag {name} isn't signed with the key you trust for this repository ({key})"),
            None => {
                return Ok(TagCheck::Unsigned(format!(
                    "the tag {name} is signed with a key that isn't in the maintainer's account"
                )));
            }
        }
    };
    if let Some(key) = pinned {
        ensure!(
            by.fingerprint == key,
            "the tag {name} is signed with key {}, but you trust {key} for this repository",
            by.fingerprint
        );
    }
    // From here on only what was signed counts.
    let head = tag.text.split("\n\n").next().unwrap_or_default();
    let field = |key: &str| head.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' '));
    ensure!(field("tag") == Some(name), "the signature is for another tag than {name}");
    ensure!(field("type") == Some("commit"), "the tag {name} doesn't point to a commit");
    let commit = field("object").context("the tag names no commit")?.to_string();
    Ok(TagCheck::Signed { by, tag: tag.sha.clone(), commit })
}

fn statement(bundle: &Value) -> Option<Value> {
    let payload = bundle.pointer("/dsseEnvelope/payload")?.as_str()?;
    serde_json::from_slice(&base64::engine::general_purpose::STANDARD.decode(payload).ok()?).ok()
}

fn text<'a>(v: &'a Value, path: &str) -> &'a str {
    v.pointer(path).and_then(Value::as_str).unwrap_or_default()
}

/// GitHub's statement that this file belongs to the release with this tag object.
fn is_release(
    bundle: &Value,
    said: &Value,
    sha256: &str,
    repo: &Repo,
    name: &str,
    tag: &str,
    trust: &Trust,
) -> Result<()> {
    let policy = VerificationPolicy::any_identity().skip_tlog_unsafe().skip_sct().require_identity(RELEASED_BY);
    let signed: Bundle = serde_json::from_value(bundle.clone())?;
    verify(Sha256Hash::from_hex(sha256)?, &signed, &policy, &trust.github)?;
    ensure!(text(said, "/predicate/repositoryId") == repo.id.to_string(), "it is about another repository");
    ensure!(text(said, "/predicate/tag") == name, "it is about another tag");
    let named = said.pointer("/subject").and_then(Value::as_array).into_iter().flatten();
    // sha1, or whatever the repository has
    let has = |s: &Value| s.pointer("/digest").and_then(Value::as_object).is_some_and(|d| d.values().any(|v| v == tag));
    let ok = named.into_iter().any(|s| text(s, "/uri").starts_with("pkg:github/") && has(s));
    ensure!(ok, "it is about another tag object of the same name");
    Ok(())
}

/// The record of the workflow run that built this file.
fn is_build(
    bundle: &Value,
    said: &Value,
    sha256: &str,
    repo: &Repo,
    name: &str,
    commit: &str,
    trust: &Trust,
) -> Result<()> {
    let path = text(said, "/predicate/buildDefinition/externalParameters/workflow/path");
    let who = format!("https://github.com/{}/{path}@refs/tags/{name}", split(&repo.full_name).1);
    let signed: Bundle = serde_json::from_value(bundle.clone())?;
    let result = verify(Sha256Hash::from_hex(sha256)?, &signed, &VerificationPolicy::new(who, ACTIONS), &trust.public)?;
    // The certificate says where it ran. The statement itself was written by the workflow.
    let run = &result.certificate().context("it has no certificate")?.ci_claims;
    ensure!(
        run.source_repository_identifier.as_deref() == Some(repo.id.to_string().as_str()),
        "it is about another repository"
    );
    ensure!(run.source_repository_digest.as_deref() == Some(commit), "it was built from another commit");
    ensure!(run.runner_environment.as_deref() == Some("github-hosted"), "it was built on somebody's own machine");
    Ok(())
}

/// How far the chain from a file to the signed tag holds. A statement that doesn't check out counts for
/// nothing; where no other one does, that is an error and not just a file without a signature.
pub fn check_file(
    forge: &dyn Forge,
    repo: &Repo,
    name: &str,
    signed: &TagCheck,
    file: &str,
    sha256: &str,
    trust: &Trust,
) -> Result<Level> {
    let TagCheck::Signed { tag, commit, .. } = signed else {
        return Ok(Level::Checksum);
    };
    let (mut level, mut wrong) = (Level::Checksum, None);
    for bundle in forge.attestations(&repo.full_name, sha256)? {
        let Some(said) = statement(&bundle) else { continue };
        let kind = text(&said, "/predicateType");
        let found = if kind.starts_with("https://in-toto.io/attestation/release/") {
            is_release(&bundle, &said, sha256, repo, name, tag, trust).map(|()| Level::Release)
        } else if kind == "https://slsa.dev/provenance/v1" {
            let logged = bundle.pointer("/verificationMaterial/tlogEntries").and_then(Value::as_array);
            if repo.private && logged.is_none_or(Vec::is_empty) {
                continue; // signed with other certificates than public ones, which isn't supported yet
            }
            is_build(&bundle, &said, sha256, repo, name, commit, trust).map(|()| Level::Build)
        } else {
            continue; // about something else, such as a list of parts
        };
        match found {
            Ok(found) => level = level.max(found),
            Err(e) => wrong = Some(e),
        }
    }
    match wrong {
        Some(e) if level == Level::Checksum => {
            Err(e.context(format!("GitHub's signed statement about {file} doesn't check out")))
        }
        _ => Ok(level),
    }
}
