//! Apps that their maker offers on a website of their own, and not in a repository.
//!
//! A small file describes each: where the list of versions is, how to read it, and whose key signs. Nothing in it is
//! run. The packages have to be RPMs with the maker's signature inside, because a checksum from the same website only
//! says that the download worked.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

use crate::github::{Asset, Release};
use crate::keys::tidy_fingerprint;

const KNOWN: [&str; 1] = [include_str!("../apps/proton-mail.toml")];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct App {
    /// The app's page. Its address is what you add, and what the app is called from then on.
    pub website: String,
    pub package: String,
    /// The kind of processor that it is for.
    pub machine: String,
    /// The fingerprint of the key that signs it, and where the key is.
    pub key: String,
    pub key_file: String,
    pub versions: Versions,
    /// What an RPM can't know about Arch.
    #[serde(default)]
    pub arch: Arch,
}

/// Where a list of versions is, and the names of what is in it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Versions {
    pub address: String,
    pub list: String,
    pub version: String,
    pub day: Option<String>,
    pub files: String,
    pub file: String,
    /// Versions that have something else here are left out.
    #[serde(default)]
    pub only: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arch {
    /// The packages it needs, and others with the same files.
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// An address without what doesn't matter in it: `proton.me/mail`.
fn short(address: &str) -> &str {
    let address = address.trim().split(['?', '#']).next().unwrap_or_default();
    let address = address.strip_prefix("https://").or(address.strip_prefix("http://")).unwrap_or(address);
    address.strip_prefix("www.").unwrap_or(address).trim_end_matches('/')
}

impl App {
    fn read(text: &str) -> Result<Self> {
        let mut app: App = toml::from_str(text)?;
        app.key = tidy_fingerprint(&app.key)?;
        for address in [&app.website, &app.key_file, &app.versions.address] {
            ensure!(address.starts_with("https://"), "{address:?} has to begin with https://");
        }
        let fine = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
        let name = app.name();
        ensure!(
            name.contains('/') && !name.contains("//") && name.chars().all(fine),
            "{name:?} is no address of an app"
        );
        Ok(app)
    }

    /// What it is called, as in `proton.me/mail`.
    pub fn name(&self) -> &str {
        short(&self.website)
    }

    /// Its versions, as they are listed.
    pub fn releases(&self, list: &Value) -> Result<Vec<Release>> {
        let v = &self.versions;
        let all = list[&v.list].as_array().with_context(|| format!("there is no {} in {}", v.list, v.address))?;
        let same = |has: &Value, want: &Value| match (has.as_f64(), want.as_f64()) {
            (Some(has), Some(want)) => has == want, // 1 and 1.0
            _ => has == want,
        };
        let mut out = Vec::new();
        for one in all.iter().filter(|one| v.only.iter().all(|(key, want)| same(&one[key], want))) {
            let Some(version) = one[&v.version].as_str() else { continue };
            let mut assets = Vec::new();
            for file in one[&v.files].as_array().into_iter().flatten().filter_map(|f| f[&v.file].as_str()) {
                let name = file.split(['?', '#']).next().unwrap_or_default().rsplit('/').next().unwrap_or_default();
                if self.machine == std::env::consts::ARCH {
                    let (name, browser_download_url) = (name.to_string(), file.to_string());
                    assets.push(Asset { id: 0, name, size: None, digest: None, browser_download_url });
                }
            }
            let published_at = v.day.as_ref().and_then(|day| Some(one[day].as_str()?.to_string()));
            out.push(Release { tag_name: version.into(), assets, prerelease: false, draft: false, published_at });
        }
        Ok(out)
    }
}

fn yours(dir: &Path) -> Vec<Result<App>> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|f| f.path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "toml"));
    files.sort();
    let read = |f: &PathBuf| App::read(&std::fs::read_to_string(f)?).with_context(|| f.display().to_string());
    files.iter().map(read).collect()
}

/// Those that you describe yourself, and those that tagalong knows.
fn all() -> &'static [App] {
    static ALL: OnceLock<Vec<App>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all = Vec::new();
        for app in crate::store::config_dir().map(|dir| yours(&dir.join("apps"))).unwrap_or_default() {
            match app {
                Ok(app) => all.push(app),
                Err(e) => eprintln!("tagalong: {}", crate::words::plain(&format!("{e:#}"))),
            }
        }
        all.extend(KNOWN.iter().map(|text| App::read(text).expect("checked by a test")));
        all
    })
}

/// The app with this name, or with this address or a page below it.
pub fn find(text: &str) -> Option<&'static App> {
    let address = short(text).to_lowercase();
    let is = |app: &&App| {
        let rest = address.strip_prefix(&app.name().to_lowercase());
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    all().iter().find(is)
}

#[cfg(test)]
pub fn read(text: &str) -> Result<App> {
    App::read(text)
}

#[cfg(test)]
pub const PROTON_MAIL: &str = KNOWN[0];
