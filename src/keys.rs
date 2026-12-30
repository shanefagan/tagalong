//! OpenPGP: whose signature something has, and whether that key may still sign.
//!
//! A key isn't fixed. Its owner adds a part to sign with, lets it last longer, or revokes it. All of that is signed
//! with the key itself, so it doesn't matter where a newer copy comes from: from the account, from a server for keys,
//! or from somebody who wants to mislead you. What the key didn't sign is left out.

use anyhow::{Context, Result, bail, ensure};
use pgp::composed::{CleartextSignedMessage, Deserializable, DetachedSignature, SignedPublicKey, SignedPublicSubKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::{PublicKey, RevocationCode, Signature, SignatureType};
use pgp::types::{ExpirationDuration, KeyDetails, SignedUser, Tag, Timestamp, VerifyingKey};

use crate::github::seconds;
use crate::words::{day, plain};

/// A key that signed something.
#[derive(Debug, Clone)]
pub struct Signer {
    pub fingerprint: String,
    pub name: String,
    pub armored: String,
}

/// Its owner says that a key doesn't count any more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revoked {
    at: u32,
    pub why: &'static str,
    /// Older signatures don't count either: whoever has the key could give theirs any date.
    pub all: bool,
}

impl Revoked {
    fn new(signature: &Signature) -> Self {
        let (why, all) = match signature.revocation_reason_code() {
            Some(RevocationCode::KeySuperseded) => ("it was replaced by another one", false),
            Some(RevocationCode::KeyRetired) => ("it isn't used any more", false),
            Some(RevocationCode::KeyCompromised) => ("somebody else may have it", true),
            _ => ("without a reason", true),
        };
        Self { at: signature.created().map_or(0, Timestamp::as_secs), why, all }
    }

    /// The one that goes furthest, if there are several.
    fn among(signatures: &[Signature], kind: SignatureType) -> Option<Self> {
        let all = signatures.iter().filter(|s| s.typ() == Some(kind)).map(Self::new);
        all.min_by_key(|r| (!r.all, r.at))
    }

    pub fn day(&self) -> String {
        day(self.at.into())
    }
}

fn fingerprint(key: &impl KeyDetails) -> String {
    key.fingerprint().to_string().to_uppercase()
}

pub fn tidy_fingerprint(text: &str) -> Result<String> {
    let hex: String = text.chars().filter(|c| !c.is_whitespace() && *c != ':').collect::<String>().to_uppercase();
    let hex = hex.strip_prefix("0X").unwrap_or(&hex).to_string();
    ensure!(
        [40, 64].contains(&hex.len()) && hex.chars().all(|c| c.is_ascii_hexdigit()),
        "a key's fingerprint has 40 digits, or 64 (gpg --fingerprint shows it); a short ID can be faked"
    );
    Ok(hex)
}

fn binds(signature: &Signature, primary: &PublicKey, part: &SignedPublicSubKey) -> bool {
    if signature.verify_subkey_binding(primary, &part.key).is_err() {
        return false;
    }
    // a part that signs has to agree, or somebody could claim another person's as theirs
    let signs = signature.typ() == Some(SignatureType::SubkeyBinding) && signature.key_flags().sign();
    !signs || signature.embedded_signature().is_some_and(|s| s.verify_primary_key_binding(&part.key, primary).is_ok())
}

/// Whether what a key says about itself counts. Old keys do that with SHA-1, for which somebody else would need another
/// text with the same hash as theirs; nobody can do that. What takes something back always counts.
fn is_fair(signature: &Signature) -> bool {
    let back = [SignatureType::KeyRevocation, SignatureType::SubkeyRevocation, SignatureType::CertRevocation];
    signature.typ().is_some_and(|kind| back.contains(&kind))
        || signature.hash_alg().is_some_and(|hash| is_good(hash) || hash == HashAlgorithm::Sha1)
}

/// Leaves out whatever the key itself didn't sign, such as the signatures of friends.
fn own_parts(mut key: SignedPublicKey) -> SignedPublicKey {
    let primary = key.primary_key.clone();
    let is = |s: &Signature, kind| s.typ() == Some(kind) && is_fair(s) && s.verify_key(&primary).is_ok();
    key.details.revocation_signatures.retain(|s| is(s, SignatureType::KeyRevocation));
    key.details.direct_signatures.retain(|s| is(s, SignatureType::Key));
    key.details.user_attributes.clear();
    for user in &mut key.details.users {
        user.signatures.retain(|s| is_fair(s) && s.verify_certification(&primary, Tag::UserId, &user.id).is_ok());
    }
    key.details.users.retain(|u| !u.signatures.is_empty());
    for part in &mut key.public_subkeys {
        let all = part.clone();
        part.signatures.retain(|s| is_fair(s) && binds(s, &primary, &all));
    }
    key.public_subkeys.retain(|p| !p.signatures.is_empty());
    key
}

/// The keys in a text, with everything that anybody signed. GitHub puts all of an account's keys into one block, and
/// GitLab each into its own. An account without any has a block with only a note in it.
fn all_in(armored: &str) -> Vec<SignedPublicKey> {
    const BEGIN: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";
    let blocks = armored.split(BEGIN).skip(1).map(|rest| format!("{BEGIN}{rest}"));
    let read = |block: String| {
        let (keys, _) = SignedPublicKey::from_armor_many(block.as_bytes()).ok()?;
        Some(keys.flatten().collect::<Vec<_>>())
    };
    blocks.filter_map(read).flatten().collect()
}

fn read(armored: &str) -> Vec<SignedPublicKey> {
    all_in(armored).into_iter().map(own_parts).collect()
}

fn signer(key: &SignedPublicKey) -> Result<Signer> {
    let name = key.details.users.first().map(|u| plain(&String::from_utf8_lossy(u.id.id())));
    Ok(Signer {
        fingerprint: fingerprint(&key.primary_key),
        name: name.unwrap_or_default().chars().take(200).collect(),
        armored: key.to_armored_string(None.into())?,
    })
}

/// The key in a file, as its maintainer publishes it.
pub fn key_in(armored: &str) -> Result<Signer> {
    match &read(armored)[..] {
        [key] => signer(key),
        [] => bail!("there is no OpenPGP key in it"),
        _ => bail!("there is more than one key in it"),
    }
}

fn find(armored: &str, id: &str) -> Option<SignedPublicKey> {
    read(armored).into_iter().find(|k| fingerprint(&k.primary_key) == id)
}

/// Whether this key is among them.
pub fn is_in(armored: &str, id: &str) -> bool {
    find(armored, id).is_some()
}

/// Whether a signature that says it is by `claimed` could be by one of these keys or their parts.
pub fn could_be(armored: &str, claimed: &str) -> bool {
    let is = |key: &dyn KeyDetails| {
        [key.fingerprint().to_string(), key.legacy_key_id().to_string()]
            .iter()
            .any(|id| id.eq_ignore_ascii_case(claimed))
    };
    read(armored).iter().any(|k| is(&k.primary_key) || k.public_subkeys.iter().any(|p| is(&p.key)))
}

fn add<T: PartialEq>(to: &mut Vec<T>, from: Vec<T>) {
    for one in from {
        if !to.contains(&one) {
            to.push(one);
        }
    }
}

/// A key with everything its owner added to it since, from other copies.
pub fn renewed(armored: &str, id: &str, others: &[String]) -> Result<String> {
    let mut key = find(armored, id).with_context(|| format!("the key {id} isn't where it should be"))?;
    for other in others.iter().filter_map(|text| find(text, id)) {
        add(&mut key.details.revocation_signatures, other.details.revocation_signatures);
        add(&mut key.details.direct_signatures, other.details.direct_signatures);
        for user in other.details.users {
            match key.details.users.iter_mut().find(|u| u.id == user.id) {
                Some(known) => add(&mut known.signatures, user.signatures),
                None => key.details.users.push(user),
            }
        }
        for part in other.public_subkeys {
            match key.public_subkeys.iter_mut().find(|p| p.key == part.key) {
                Some(known) => add(&mut known.signatures, part.signatures),
                None => key.public_subkeys.push(part),
            }
        }
    }
    Ok(key.to_armored_string(None.into())?)
}

/// Somebody else's copies of keys, with what is known about them already. Whoever has the maintainer's account could put
/// a copy there from before the key was revoked.
pub fn with_what_is_known(theirs: String, known: &[String]) -> Result<String> {
    let keys = read(&theirs);
    let has = |id: &str| known.iter().any(|k| is_in(k, id));
    if !keys.iter().any(|k| has(&fingerprint(&k.primary_key))) {
        return Ok(theirs);
    }
    let all = keys.iter().map(|k| renewed(&k.to_armored_string(None.into())?, &fingerprint(&k.primary_key), known));
    Ok(all.collect::<Result<Vec<_>>>()?.concat())
}

pub fn revoked(armored: &str, id: &str) -> Option<Revoked> {
    Revoked::among(&find(armored, id)?.details.revocation_signatures, SignatureType::KeyRevocation)
}

/// The address in a key's name: `Jo <jo@example.org>`.
fn address(user: &SignedUser) -> Option<String> {
    let name = String::from_utf8_lossy(user.id.id()).to_lowercase();
    let (_, rest) = name.rsplit_once('<')?;
    rest.strip_suffix('>').filter(|a| a.contains('@')).map(str::to_string)
}

/// Those of the keys that the owner of an old one says are theirs, too, and since which day. The old key signed them,
/// and with an address that it has itself: one's friends' keys are signed as well, but not with one's own address.
pub fn successors(old: &str, id: &str, keys: &str) -> Vec<(Signer, String)> {
    let Some(old) = find(old, id) else { return Vec::new() };
    let revoked = Revoked::among(&old.details.revocation_signatures, SignatureType::KeyRevocation);
    if revoked.as_ref().is_some_and(|r| r.all) {
        return Vec::new(); // somebody else could have done that
    }
    // Once it is given up or has ended, it can't say anything more
    let last = [revoked.map(|r| r.at.into()), end_of(&old)].into_iter().flatten().min().unwrap_or(u64::MAX);
    let addresses: Vec<String> = old.details.users.iter().filter_map(address).collect();
    let says = |new: SignedPublicKey| {
        let key = own_parts(new.clone());
        if fingerprint(&key.primary_key) == id || !key.details.revocation_signatures.is_empty() {
            return None;
        }
        let own = |u: &&SignedUser| {
            key.details.users.iter().any(|k| k.id == u.id) && address(u).is_some_and(|a| addresses.contains(&a))
        };
        let since = new.details.users.iter().filter(own).filter_map(|user| {
            let by_old = |s: &&Signature| {
                let (new, old) = (&new.primary_key, &old.primary_key);
                s.verify_third_party_certification(new, old, Tag::UserId, &user.id).is_ok()
            };
            let made = |s: &Signature| s.created().map_or(u64::MAX, |t| t.as_secs().into());
            let (back, given): (Vec<_>, Vec<_>) =
                user.signatures.iter().filter(by_old).partition(|s| s.typ() == Some(SignatureType::CertRevocation));
            let back = back.into_iter().map(made).max();
            let counts = |s: &&Signature| {
                s.hash_alg().is_some_and(is_good)
                    && s.signature_expiration_time().is_none_or(|e| e == ExpirationDuration::NoExpiration)
            };
            given.into_iter().filter(counts).map(made).find(|at| *at < last && back.is_none_or(|back| *at > back))
        });
        Some((signer(&key).ok()?, day(since.min()?)))
    };
    all_in(keys).into_iter().filter_map(says).collect()
}

fn after(from: Timestamp, lasts: ExpirationDuration) -> Option<u64> {
    match lasts {
        ExpirationDuration::NoExpiration => None,
        ExpirationDuration::Expiring { duration } => Some(u64::from(from.as_secs()) + u64::from(duration.get())),
    }
}

/// When something made at `from` ends. The newest of its signatures says for how long it is good.
fn end<'a>(from: Timestamp, signatures: impl Iterator<Item = &'a Signature>) -> Option<u64> {
    after(from, signatures.max_by_key(|s| s.created())?.key_expiration_time()?)
}

/// When a whole key ends. Each of its names may say something about that, and for each the newest signature counts. As in
/// gpg, one that says nothing, such as a name that was added later, doesn't take back what another one says.
fn end_of(key: &SignedPublicKey) -> Option<u64> {
    let from = key.primary_key.created_at();
    let names = key.details.users.iter().map(|u| u.signatures.iter().max_by_key(|s| s.created()));
    let own = names.flatten().filter(|s| s.is_certification()); // and not a name that was taken back
    let all = own.chain(key.details.direct_signatures.iter().max_by_key(|s| s.created()));
    let ends = all.filter_map(|s| Some((s.created(), after(from, s.key_expiration_time()?)?)));
    ends.max_by_key(|(at, _)| *at).map(|(_, end)| end)
}

/// Something with a signature on it.
trait Signed {
    fn by(&self, key: &impl VerifyingKey) -> bool;
    fn signatures(&self) -> &[Signature];
}

impl Signed for CleartextSignedMessage {
    fn by(&self, key: &impl VerifyingKey) -> bool {
        self.verify(key).is_ok()
    }
    fn signatures(&self) -> &[Signature] {
        self.signatures()
    }
}

/// Something, and the signature that belongs to it.
struct Beside<'a>(&'a [u8], DetachedSignature);

impl Signed for Beside<'_> {
    fn by(&self, key: &impl VerifyingKey) -> bool {
        self.1.verify(key, self.0).is_ok()
    }
    fn signatures(&self) -> &[Signature] {
        std::slice::from_ref(&self.1.signature)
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
    let of = |s: &Signature| {
        let long = s.issuer_fingerprint().first().map(|f| f.to_string());
        long.or_else(|| s.issuer_key_id().first().map(|id| id.to_string())).map(|id| id.to_uppercase())
    };
    if let Ok((beside, _)) = DetachedSignature::from_reader_single(signature) {
        return of(&beside.signature);
    }
    let (message, _) = CleartextSignedMessage::from_string(std::str::from_utf8(signature).ok()?).ok()?;
    message.signatures().first().and_then(of)
}

fn is_good(hash: HashAlgorithm) -> bool {
    use HashAlgorithm::{Sha3_256, Sha3_512, Sha256, Sha384, Sha512};
    matches!(hash, Sha256 | Sha384 | Sha512 | Sha3_256 | Sha3_512)
}

/// Which of the keys signed it. Subkeys count for their key. An error if it is by one of them, but doesn't count.
fn who_signed(signed: &impl Signed, keys: &str) -> Result<Option<Signer>> {
    for hash in signed.signatures().iter().filter_map(Signature::hash_alg) {
        ensure!(is_good(hash), "it is signed with {hash}, which others can forge by now");
    }
    for one in signed.signatures() {
        let end = one.created().zip(one.signature_expiration_time()).and_then(|(at, lasts)| after(at, lasts));
        if let Some(end) = end.filter(|end| *end <= seconds()) {
            bail!("its signature was only meant to count until {}", day(end));
        }
    }
    let made = signed.signatures().iter().filter_map(Signature::created).max().context("it has no date")?;
    let counts = |revoked: Option<Revoked>, end: Option<u64>, what: &str| {
        if let Some(r) = revoked.filter(|r| r.all || made.as_secs() >= r.at) {
            bail!("it is signed with {what}, which was revoked on {}: {}", r.day(), r.why);
        }
        if let Some(end) = end.filter(|end| u64::from(made.as_secs()) >= *end) {
            bail!("it is signed with {what} on {}, and that ended on {}", day(made.as_secs().into()), day(end));
        }
        Ok(())
    };
    for key in read(keys) {
        let details = &key.details;
        if details.users.is_empty() && details.direct_signatures.is_empty() && details.revocation_signatures.is_empty()
        {
            continue; // nothing says that this is anybody's key
        }
        let part = key.public_subkeys.iter().find(|p| p.signatures.iter().any(may_sign) && signed.by(&p.key));
        if part.is_none() && !signed.by(&key.primary_key) {
            continue;
        }
        let id = fingerprint(&key.primary_key);
        if let Some(part) = part {
            let revoked = Revoked::among(&part.signatures, SignatureType::SubkeyRevocation);
            let bound = part.signatures.iter().filter(|s| s.typ() == Some(SignatureType::SubkeyBinding));
            counts(revoked, end(part.key.created_at(), bound), &format!("a part of the key {id}"))?;
        }
        let revoked = Revoked::among(&details.revocation_signatures, SignatureType::KeyRevocation);
        counts(revoked, end_of(&key), &format!("the key {id}"))?;
        return signer(&key).map(Some);
    }
    Ok(None)
}

fn may_sign(binding: &Signature) -> bool {
    binding.typ() == Some(SignatureType::SubkeyBinding) && binding.key_flags().sign()
}
