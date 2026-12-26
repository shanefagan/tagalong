//! Where repositories are: GitHub, GitLab and Forgejo (which Codeberg runs), on other people's servers too. Their
//! names start with the server: `github.com/owner/name`, `gitlab.com/group/project`.
//!
//! Only GitHub says something signed about a file. With the others there is one proof: the maintainer's signature on
//! the file or on the release's list of checksums.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::follow::repo_name;
use crate::github::{
    Asset, Building, Built, Commit, Forge, GitHub, Owner, Release, Repo, TagRef, decoded, encoded, json, text,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    GitHub,
    GitLab,
    Forgejo,
}

impl Kind {
    fn words(self) -> &'static str {
        match self {
            Kind::GitHub => "GitHub",
            Kind::GitLab => "GitLab",
            Kind::Forgejo => "Forgejo",
        }
    }
}

pub const GITHUB: &str = "github.com";

/// The server, and what it calls the repository.
pub fn split(repo: &str) -> (&str, &str) {
    repo.split_once('/').unwrap_or((GITHUB, repo))
}

/// Whose repository it is: `github.com/jo`. Somebody else may have that name on another server.
pub fn owner(repo: &str) -> String {
    let (host, path) = split(repo);
    format!("{host}/{}", path.split('/').next().unwrap_or_default())
}

/// GitHub, and every other server by its name.
pub struct Forges {
    pub github: GitHub,
    /// `https`, but for the tests.
    scheme: &'static str,
    /// The public server for keys. People publish there that a key was revoked, also those who lost their account.
    key_server: String,
    kinds: RefCell<HashMap<String, Kind>>,
    /// Keys that were asked for already, by address.
    keys: RefCell<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct Project {
    id: u64,
    path_with_namespace: String,
}

#[derive(Deserialize)]
struct LabRelease {
    tag_name: String,
    assets: LabAssets,
    /// It has a date in the future.
    #[serde(default)]
    upcoming_release: bool,
}

#[derive(Deserialize)]
struct LabAssets {
    #[serde(default)]
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    #[serde(default)]
    id: u64,
    name: String,
    url: String,
}

/// A link in GitLab has a title of its own ("package: DEB amd64"). The name of the file is in one or the other.
fn file_name(link: &Link) -> String {
    let title = link.name.trim();
    let is_file = |n: &str| !n.contains(['/', ' ', ':']) && n.contains('.');
    let path = link.url.split(['?', '#']).next().unwrap_or_default();
    let last = path.rsplit('/').next().unwrap_or_default();
    if is_file(title) || last.is_empty() { title.to_string() } else { decoded(last).unwrap_or_default() }
}

impl From<LabRelease> for Release {
    fn from(r: LabRelease) -> Self {
        let asset =
            |l: Link| Asset { id: l.id, name: file_name(&l), size: None, digest: None, browser_download_url: l.url };
        let assets = r.assets.links.into_iter().map(asset).collect();
        Self { tag_name: r.tag_name, assets, prerelease: r.upcoming_release, draft: false }
    }
}

impl Forges {
    pub fn new(github: GitHub) -> Self {
        Self::at(github, "https", "keys.openpgp.org")
    }

    pub fn at(github: GitHub, scheme: &'static str, key_server: &str) -> Self {
        let known = [(GITHUB, Kind::GitHub), ("gitlab.com", Kind::GitLab), ("codeberg.org", Kind::Forgejo)];
        let kinds = known.into_iter().map(|(host, kind)| (host.to_string(), kind)).collect();
        let (key_server, keys) = (key_server.into(), RefCell::default());
        Self { github, scheme, key_server, kinds: RefCell::new(kinds), keys }
    }

    fn ask(&self, host: &str, path: &str) -> Result<reqwest::Response> {
        let address = format!("{}://{host}{path}", self.scheme);
        self.github
            .block_on(async { self.github.client.get(address).send().await })
            .with_context(|| format!("{host} can't be reached"))
    }

    /// Asks for keys only once: several repositories may have the same owner.
    fn once(&self, what: String, ask: impl FnOnce() -> Result<String>) -> Result<String> {
        if let Some(known) = self.keys.borrow().get(&what) {
            return Ok(known.clone());
        }
        let found = ask()?;
        self.keys.borrow_mut().insert(what, found.clone());
        Ok(found)
    }

    fn json<T: DeserializeOwned>(&self, host: &str, path: &str) -> Result<Option<T>> {
        let answer = self.ask(host, path)?;
        match answer.status().as_u16() {
            200 => Ok(Some(self.github.block_on(json(answer)).with_context(|| format!("{host}'s answer to {path}"))?)),
            404 => Ok(None),
            429 => bail!("{host} answers a limited number of questions, and they are used up. Try again later"),
            other => bail!("{host} answered {other} to a question about {path}"),
        }
    }

    /// What runs on a server. A server that isn't known is asked.
    fn kind(&self, host: &str) -> Result<Kind> {
        if let Some(kind) = self.kinds.borrow().get(host) {
            return Ok(*kind);
        }
        let says = |path: &str, key: &str| -> Result<Option<String>> {
            let answer = self.ask(host, path)?;
            let body = self.github.block_on(json::<Value>(answer)).unwrap_or_default();
            Ok(body[key].as_str().map(str::to_string))
        };
        // GitLab tells its version only to its users, but it says so
        let kind = if says("/api/v1/version", "version")?.is_some() {
            Kind::Forgejo
        } else if says("/api/v4/version", "message")?.is_some_and(|m| m.starts_with("401")) {
            Kind::GitLab
        } else {
            bail!("{host} is neither GitHub nor a GitLab or Forgejo server")
        };
        self.kinds.borrow_mut().insert(host.into(), kind);
        Ok(kind)
    }

    fn lab_path(path: &str) -> String {
        format!("/api/v4/projects/{}", path.replace('/', "%2F"))
    }
}

impl Forge for Forges {
    fn name(&self, repo: &str) -> String {
        match split(repo).0 {
            GITHUB => "GitHub".into(),
            host => host.into(),
        }
    }

    fn repo(&self, repo: &str) -> Result<Repo> {
        let (host, path) = split(repo);
        let gone =
            || anyhow::anyhow!("there is no public project {path} on {host}. Private ones aren't supported there yet");
        let mut found = match self.kind(host)? {
            Kind::GitHub => self.github.repo(path)?,
            Kind::Forgejo => self.json::<Repo>(host, &format!("/api/v1/repos/{path}"))?.ok_or_else(gone)?,
            Kind::GitLab => {
                let p: Project = self.json(host, &Self::lab_path(path))?.ok_or_else(gone)?;
                Repo {
                    id: p.id,
                    full_name: p.path_with_namespace,
                    owner: Owner::default(),
                    private: false,
                    default_branch: String::new(),
                }
            }
        };
        let name = format!("{host}/{}", found.full_name);
        // it goes into addresses, names of folders and the terminal
        ensure!(repo_name(&name).is_ok_and(|n| n == name), "{host} calls it {:?}", found.full_name);
        found.full_name = name;
        found.owner = Owner { login: owner(&found.full_name) };
        Ok(found)
    }

    fn latest_tag(&self, repo: &str) -> Result<Option<String>> {
        match split(repo) {
            (GITHUB, path) => self.github.latest_tag(path),
            _ => Ok(self.recent(repo, false)?.into_iter().next()),
        }
    }

    fn recent(&self, repo: &str, many: bool) -> Result<Vec<String>> {
        let (host, path) = split(repo);
        let page = if many { 50 } else { 20 }; // Forgejo doesn't give more
        let list: Vec<Release> = match self.kind(host)? {
            Kind::GitHub => return self.github.recent(path, many),
            Kind::Forgejo => {
                let page = format!("/api/v1/repos/{path}/releases?draft=false&pre-release=false&limit={page}");
                self.json(host, &page)?.unwrap_or_default()
            }
            Kind::GitLab => {
                let page = format!("{}/releases?per_page={page}", Self::lab_path(path));
                let list: Vec<LabRelease> = self.json(host, &page)?.unwrap_or_default();
                list.into_iter().map(Release::from).collect()
            }
        };
        Ok(list.into_iter().filter(|r| !r.draft && !r.prerelease).map(|r| r.tag_name).collect())
    }

    fn release(&self, repo: &str, tag: &str) -> Result<Option<Release>> {
        let (host, path) = split(repo);
        match self.kind(host)? {
            Kind::GitHub => self.github.release(path, tag),
            Kind::Forgejo => self.json(host, &format!("/api/v1/repos/{path}/releases/tags/{}", encoded(tag))),
            Kind::GitLab => {
                let tag = encoded(tag).replace('/', "%2F");
                let found: Option<LabRelease> = self.json(host, &format!("{}/releases/{tag}", Self::lab_path(path)))?;
                Ok(found.map(Release::from))
            }
        }
    }

    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        match split(repo) {
            (GITHUB, path) => self.github.tag(path, name),
            (host, _) => Ok(TagRef::Useless(self.kind(host)?.words())),
        }
    }

    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>> {
        match split(repo) {
            (GITHUB, path) => self.github.attestations(path, sha256),
            _ => Ok(Vec::new()),
        }
    }

    fn keys(&self, repo: &str, login: &str) -> Result<String> {
        let (host, path) = split(repo);
        let login = login.strip_prefix(&format!("{host}/")).unwrap_or(login);
        self.once(format!("{host}/{login}"), || {
            if host == GITHUB {
                return self.github.keys(path, login);
            }
            let answer = self.ask(host, &format!("/{login}.gpg"))?;
            match answer.status().as_u16() {
                200 => self.github.block_on(text(answer)),
                other @ (429 | 500..) => bail!("the public keys of {login} can't be read: {host} answered {other}"),
                _ => Ok(String::new()), // a group has none
            }
        })
    }

    fn key_server(&self, id: &str) -> Result<Option<String>> {
        let host = &self.key_server;
        let key = self.once(format!("{host}/{id}"), || {
            let address = format!("{}://{host}/vks/v1/by-fingerprint/{id}", self.scheme);
            self.github.block_on(async {
                // nobody should have to wait long for this one
                let ask = self.github.client.get(address).timeout(Duration::from_secs(10));
                let answer = ask.send().await.with_context(|| format!("{host} can't be reached"))?;
                match answer.status().as_u16() {
                    200 => text(answer).await,
                    404 => Ok(String::new()),
                    other => bail!("{host} answered {other}"),
                }
            })
        })?;
        Ok(Some(key).filter(|k| !k.is_empty()))
    }

    fn download(&self, repo: &str, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        match split(repo) {
            (GITHUB, path) => self.github.download(path, asset, to),
            _ => self.github.receive(self.github.client.get(&asset.browser_download_url), asset, to),
        }
    }

    fn building(&self, repo: &str, wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        match split(repo) {
            (GITHUB, path) => self.github.building(path, wanted),
            _ => Ok(Building::Unknown),
        }
    }

    fn commits(&self, repo: &str, branch: &str) -> Result<Vec<Commit>> {
        match split(repo) {
            (GITHUB, path) => self.github.commits(path, branch),
            (host, _) => bail!("only what GitHub's workflows built can be tried so far, and this is on {host}"),
        }
    }

    fn built(&self, repo: &str, branch: &str, commit: &str) -> Result<Built> {
        self.github.built(split(repo).1, branch, commit)
    }

    fn archive(&self, repo: &str, kept: &Asset, to: &mut dyn Write) -> Result<String> {
        self.github.archive(split(repo).1, kept, to)
    }
}
