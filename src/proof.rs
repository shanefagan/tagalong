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
use pgp::composed::{CleartextSignedMessage, Deserializable, DetachedSignature, SignedPublicKey};
use pgp::types::{KeyDetails, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use sigstore_trust_root::{SigstoreInstance, TrustedRoot, TufConfig};
use sigstore_verify::types::{Bundle, Sha256Hash};
use sigstore_verify::{VerificationPolicy, verify};

use crate::forges::split;
use crate::github::{Forge, GitHub, Repo, TagRef};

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

/// A key that signed a tag.
#[derive(Debug, Clone)]
pub struct Signer {
    pub fingerprint: String,
    pub name: String,
    pub armored: String,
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

fn fingerprint(key: &impl KeyDetails) -> String {
    key.fingerprint().to_string().to_uppercase()
}

pub fn tidy_fingerprint(text: &str) -> Result<String> {
    let hex: String = text.chars().filter(|c| !c.is_whitespace() && *c != ':').collect::<String>().to_uppercase();
    let hex = hex.strip_prefix("0X").unwrap_or(&hex).to_string();
    ensure!(
        hex.len() >= 40 && hex.chars().all(|c| c.is_ascii_hexdigit()),
        "a key's fingerprint has at least 40 digits (gpg --fingerprint shows it); a short ID can be faked"
    );
    Ok(hex)
}

/// The key in a file, as its maintainer publishes it.
pub fn key_in(armored: &str) -> Result<Signer> {
    let (mut keys, _) =
        SignedPublicKey::from_armor_many(armored.as_bytes()).context("there is no OpenPGP key in it")?;
    let key = keys.next().context("there is no OpenPGP key in it")??;
    ensure!(keys.next().is_none(), "there is more than one key in it");
    key.verify_bindings()?;
    let name = key.details.users.first().map(|u| String::from_utf8_lossy(u.id.id()).into_owned());
    Ok(Signer {
        fingerprint: fingerprint(&key.primary_key),
        name: name.unwrap_or_default(),
        armored: key.to_armored_string(None.into())?,
    })
}

trait Signed {
    fn by(&self, key: &impl VerifyingKey) -> bool;
}

impl Signed for CleartextSignedMessage {
    fn by(&self, key: &impl VerifyingKey) -> bool {
        self.verify(key).is_ok()
    }
}

/// Something, and the signature that belongs to it.
struct Beside<'a>(&'a [u8], DetachedSignature);

impl Signed for Beside<'_> {
    fn by(&self, key: &impl VerifyingKey) -> bool {
        self.1.verify(key, self.0).is_ok()
    }
}

/// Who signed a file, from the signature next to it (`gpg --detach-sign`, with or without `--armor`).
pub fn who_signed_file(data: &[u8], signature: &[u8], keys: &str) -> Result<Option<Signer>> {
    let (signature, _) = DetachedSignature::from_reader_single(signature).context("it isn't an OpenPGP signature")?;
    who_signed(&Beside(data, signature), keys)
}

/// The text inside of `gpg --clearsign`, and who signed it.
pub fn who_signed_text(text: &str, keys: &str) -> Result<(String, Option<Signer>)> {
    let (message, _) = CleartextSignedMessage::from_string(text).context("it isn't an OpenPGP signature")?;
    let by = who_signed(&message, keys)?;
    Ok((message.signed_text(), by))
}

/// Which key a signature says it is by. Good for a message, and for nothing else.
pub fn claimed_key(signature: &[u8]) -> Option<String> {
    let of = |s: &pgp::packet::Signature| {
        let long = s.issuer_fingerprint().first().map(|f| f.to_string());
        long.or_else(|| s.issuer_key_id().first().map(|id| id.to_string())).map(|id| id.to_uppercase())
    };
    if let Ok((beside, _)) = DetachedSignature::from_reader_single(signature) {
        return of(&beside.signature);
    }
    let (message, _) = CleartextSignedMessage::from_string(std::str::from_utf8(signature).ok()?).ok()?;
    message.signatures().first().and_then(of)
}

/// Which of the keys signed it. Subkeys count for their key, if it vouches for them.
fn who_signed(signed: &impl Signed, keys: &str) -> Result<Option<Signer>> {
    // An account without keys has a block with only a note in it.
    let Ok((keys, _)) = SignedPublicKey::from_armor_many(keys.as_bytes()) else { return Ok(None) };
    for key in keys {
        let Ok(key) = key else { continue };
        if key.verify_bindings().is_err() {
            continue;
        }
        let by_subkey = key
            .public_subkeys
            .iter()
            .any(|sub| sub.signatures.iter().any(|s| s.key_flags().sign()) && signed.by(&sub.key));
        if !by_subkey && !signed.by(&key.primary_key) {
            continue;
        }
        let id = fingerprint(&key.primary_key);
        ensure!(key.details.revocation_signatures.is_empty(), "it is signed with key {id}, which was revoked");
        let name = key.details.users.first().map(|u| String::from_utf8_lossy(u.id.id()).into_owned());
        return Ok(Some(Signer {
            fingerprint: id,
            name: name.unwrap_or_default(),
            armored: key.to_armored_string(None.into())?,
        }));
    }
    Ok(None)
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
    let object = format!("{}{}", tag.text, tag.signature);
    let object = format!("tag {}\0{object}", object.len());
    // Since December 2026 a repository on GitHub can have either.
    let id = match tag.sha.len() {
        64 => hex::encode(Sha256::digest(object)),
        _ => hex::encode(Sha1::digest(object)),
    };
    ensure!(id == tag.sha, "the tag {name} isn't what its ID says");

    let (signature, _) = DetachedSignature::from_string(&tag.signature)
        .with_context(|| format!("the signature of the tag {name} can't be read"))?;
    let by = who_signed(&Beside(tag.text.as_bytes(), signature), keys).with_context(|| format!("the tag {name}"))?;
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
