//! The signature inside an RPM. The key signed the header, and the header has the SHA-256 of everything after it.
//!
//! rpm itself would check that, but only with the keys in root's own list, and it isn't there on other distributions.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use crate::apps::App;
use crate::words::plain;

/// A header isn't larger than this. That of a kernel has 15 MB.
const MOST: usize = 64 << 20;

/// The numbers of what is looked at.
mod tag {
    pub const DSA: u32 = 267;
    pub const RSA: u32 = 268;
    pub const OPENPGP: u32 = 278;
    pub const PAYLOAD_SHA256: u32 = 5092;
    pub const PAYLOAD_ALGORITHM: u32 = 5093;
}

struct Header {
    /// All of it, as it was signed.
    raw: Vec<u8>,
    /// Number, kind, place and count of each entry.
    index: Vec<[u32; 4]>,
    store: usize,
}

impl Header {
    fn read(from: &mut impl Read) -> Result<Self> {
        let mut raw = vec![0; 16];
        from.read_exact(&mut raw)?;
        ensure!(raw[..4] == [0x8e, 0xad, 0xe8, 0x01], "it has no header where one should be");
        let number = |at: usize| u32::from_be_bytes(raw[at..at + 4].try_into().expect("four bytes")) as usize;
        let (entries, size) = (number(8), number(12));
        ensure!(entries <= MOST / 16 && size <= MOST, "its header is too large");
        let store = 16 + entries * 16;
        raw.resize(store + size, 0);
        from.read_exact(&mut raw[16..])?;
        let number = |bytes: &[u8; 4]| u32::from_be_bytes(*bytes);
        let entry = |entry: &[u8; 16]| {
            let (parts, _) = entry.as_chunks::<4>();
            [0, 1, 2, 3].map(|n| number(&parts[n]))
        };
        let index = raw[16..store].as_chunks::<16>().0.iter().map(entry);
        Ok(Self { index: index.collect(), raw, store })
    }

    /// Where an entry of this kind begins, and how many values it has. Twice the same one isn't a header as rpm
    /// writes it, and others may take the other one.
    fn entry(&self, number: u32, kind: u32) -> Result<Option<(&[u8], usize)>> {
        let mut found = self.index.iter().filter(|e| e[0] == number);
        let Some([_, its, at, count]) = found.next() else { return Ok(None) };
        ensure!(found.next().is_none(), "its header has {number} twice");
        ensure!(*its == kind, "{number} in its header is of an odd kind");
        let data = self.raw[self.store..].get(*at as usize..).context("its header is broken")?;
        Ok(Some((data, *count as usize)))
    }

    fn bytes(&self, number: u32) -> Result<Option<Vec<u8>>> {
        let Some((data, count)) = self.entry(number, 7)? else { return Ok(None) };
        Ok(Some(data.get(..count).context("its header is broken")?.to_vec()))
    }

    fn texts(&self, number: u32) -> Result<Vec<String>> {
        let Some((data, count)) = self.entry(number, 8)? else { return Ok(Vec::new()) };
        let texts = data.split(|b| *b == 0).take(count.min(1000));
        Ok(texts.map(|t| String::from_utf8_lossy(t).into_owned()).collect())
    }

    fn number(&self, number: u32) -> Result<Option<u32>> {
        let Some((data, _)) = self.entry(number, 4)? else { return Ok(None) };
        Ok(Some(u32::from_be_bytes(data.get(..4).context("its header is broken")?.try_into()?)))
    }
}

/// What the key signed, and the signatures there are.
#[derive(Debug)]
pub struct Signed {
    pub header: Vec<u8>,
    pub signatures: Vec<Vec<u8>>,
}

/// The signatures inside of an RPM, after making sure that the header they belong to is about the rest of the file.
/// None if it has no signature.
pub fn signed(file: &Path) -> Result<Option<Signed>> {
    let name = file.file_name().unwrap_or_default().display().to_string();
    read(&mut BufReader::with_capacity(1 << 16, File::open(file)?)).with_context(|| format!("{name} is no working RPM"))
}

fn read(from: &mut impl BufRead) -> Result<Option<Signed>> {
    let mut lead = [0; 96];
    from.read_exact(&mut lead)?;
    ensure!(lead[..4] == [0xed, 0xab, 0xee, 0xdb], "it doesn't begin like one");
    let about = Header::read(from)?;
    // the next header begins at a multiple of eight
    let mut gap = vec![0; about.raw.len().next_multiple_of(8) - about.raw.len()];
    from.read_exact(&mut gap)?;
    let header = Header::read(from)?;

    let mut signatures = Vec::new();
    for number in [tag::RSA, tag::DSA] {
        signatures.extend(about.bytes(number)?);
    }
    for text in about.texts(tag::OPENPGP)? {
        signatures.push(STANDARD.decode(text)?);
    }
    if signatures.is_empty() {
        return Ok(None);
    }
    // Anything else would be weaker than the signature
    const SHA256: u32 = 8;
    ensure!(header.number(tag::PAYLOAD_ALGORITHM)? == Some(SHA256), "its header doesn't have the SHA-256 of the rest");
    let said = header.texts(tag::PAYLOAD_SHA256)?;
    let [said] = &said[..] else { bail!("its header doesn't have the SHA-256 of the rest") };
    let mut hash = Sha256::new();
    loop {
        let part = from.fill_buf()?;
        if part.is_empty() {
            break;
        }
        hash.update(part);
        let read = part.len();
        from.consume(read);
    }
    ensure!(hex::encode(hash.finalize()) == *said, "what is in it isn't what its header says");
    Ok(Some(Signed { header: header.raw, signatures }))
}

/// What an Arch package says about itself, from the RPM that it is made from.
fn about(header: &Header, app: &App) -> Result<String> {
    const SCRIPTS: [u32; 11] = [1023, 1024, 1025, 1026, 1065, 1151, 1152, 5066, 5076, 5104, 5105];
    let scripts = header.index.iter().any(|e| SCRIPTS.contains(&e[0]));
    ensure!(!scripts, "it has a script for the maker's own distribution, and nobody knows what that would do here");
    let word = |number: u32| -> Result<String> {
        let kind = header.index.iter().find(|e| e[0] == number).map_or(6, |e| e[1]); // 9 for what is translated
        let Some((data, _)) = header.entry(number, kind)? else { return Ok(String::new()) };
        Ok(plain(&String::from_utf8_lossy(data.split(|b| *b == 0).next().unwrap_or_default())))
    };
    let (name, version, release) = (word(1000)?, word(1001)?, word(1002)?);
    ensure!(name == app.package, "it is the package {name}, and not {}", app.package);
    ensure!(word(1022)? == app.machine || word(1022)? == "noarch", "it is for {}", word(1022)?);
    // Fedora's release has a word that says nothing here, as in 1.fc45
    let release = release.split('.').next().unwrap_or_default();
    let fine = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "._+~".contains(c));
    ensure!(fine(&version) && fine(release), "{version}-{release} is no version");
    let number = |number: u32| -> Result<u32> { Ok(header.number(number)?.unwrap_or_default()) };
    let mut lines = vec![
        ("pkgname", name.clone()),
        ("pkgbase", name),
        ("pkgver", format!("{version}-{release}")),
        ("pkgdesc", word(1004)?),
        ("url", app.website.clone()),
        ("builddate", number(1006)?.to_string()),
        ("packager", "tagalong, from the maker's RPM".into()),
        ("size", number(1009)?.to_string()),
        ("arch", app.machine.clone()),
        ("license", word(1014)?),
    ];
    lines.extend(app.arch.conflicts.iter().map(|other| ("conflict", other.clone())));
    lines.extend(app.arch.depends.iter().map(|need| ("depend", need.clone())));
    Ok(lines.into_iter().map(|(key, value)| format!("{key} = {value}\n")).collect())
}

/// Makes an Arch package out of the files in an RPM that was checked. Nothing in it is changed or run.
pub fn as_arch_package(file: &Path, app: &App) -> Result<PathBuf> {
    let work = || -> Result<PathBuf> {
        let mut from = BufReader::new(File::open(file)?);
        from.read_exact(&mut [0; 96])?;
        let first = Header::read(&mut from)?;
        std::io::copy(
            &mut (&mut from).take((first.raw.len().next_multiple_of(8) - first.raw.len()) as u64),
            &mut std::io::sink(),
        )?;
        let about = about(&Header::read(&mut from)?, app)?;
        let version = about.lines().find_map(|l| l.strip_prefix("pkgver = ")).unwrap_or_default();
        let dir = file.parent().context("no folder")?;
        let out = dir.join(format!("{}-{version}-{}.pkg.tar.zst", app.package, app.machine));
        std::fs::write(dir.join(".PKGINFO"), &about)?;
        let mut at = std::ffi::OsString::from("@");
        at.push(file.file_name().context("no name")?);
        let made = Command::new("bsdtar")
            .current_dir(dir)
            .env("LC_ALL", "C.UTF-8")
            // links by the build's ID, of which Arch has none and another package may have the same
            .args(["--zstd", "--uid=0", "--gid=0", "--uname=root", "--gname=root", "--exclude=./usr/lib/.build-id*"])
            .args(["-s", "|^\\./||", "-cf"])
            .args([out.as_os_str(), ".PKGINFO".as_ref(), &at])
            .output()
            .context("bsdtar can't be started")?;
        ensure!(made.status.success(), "{}", plain(&String::from_utf8_lossy(&made.stderr)));
        let list = Command::new("bsdtar").args(["-tf".as_ref(), out.as_os_str()]).output()?;
        let list = String::from_utf8_lossy(&list.stdout).into_owned();
        // Files like .INSTALL say to pacman what to run as root
        let mut files = list.lines();
        ensure!(files.next() == Some(".PKGINFO"), "bsdtar didn't begin with .PKGINFO");
        if let Some(path) = files.clone().find(|path| path.trim_start_matches("./").starts_with('.')) {
            bail!("it has {}, which means something else in an Arch package", plain(path));
        }
        // On Arch, these are links to others
        let odd = ["usr/lib64", "usr/sbin", "bin", "sbin", "lib", "lib64"];
        let is_in = |path: &str, dir: &str| path.strip_prefix(dir).is_some_and(|r| r.is_empty() || r.starts_with('/'));
        if let Some(path) = files.find(|path| odd.iter().any(|dir| is_in(path, dir))) {
            bail!("it has {}, which is in a folder that Arch doesn't have", plain(path));
        }
        Ok(out)
    };
    work().with_context(|| {
        format!("{} can't be made into an Arch package", file.file_name().unwrap_or_default().display())
    })
}
