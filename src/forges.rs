//! Projects that aren't on GitHub: GitLab and Forgejo (which Codeberg runs), on other people's servers too.
//!
//! Neither says anything signed about a file, so there is one proof there: the maintainer's signature on the
//! file or on the release's list of checksums. In names of repositories, the server comes first:
//! `gitlab.com/group/project`. An owner on GitHub can't have a dot in the name, so the two never mix.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::github::{Asset, Building, Forge, GitHub, Owner, Release, Repo, TagRef, decoded};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    GitLab,
    Forgejo,
}

impl Kind {
    fn words(self) -> &'static str {
        match self {
            Kind::GitLab => "GitLab",
            Kind::Forgejo => "Forgejo",
        }
    }
}

/// The server and the rest, for what isn't on GitHub.
pub fn split(repo: &str) -> Option<(&str, &str)> {
    repo.split_once('/').filter(|(host, _)| host.contains('.'))
}

/// Whose repository it is: `jo` on GitHub, `gitlab.com/jo` elsewhere.
pub fn owner(repo: &str) -> String {
    let first = |path: &str| path.split('/').next().unwrap_or_default().to_string();
    match split(repo) {
        Some((host, path)) => format!("{host}/{}", first(path)),
        None => first(repo),
    }
}

/// GitHub, and every other server by its name.
pub struct Forges {
    pub github: GitHub,
    /// `https`, but for the tests.
    scheme: &'static str,
    kinds: RefCell<HashMap<String, Kind>>,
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

impl Forges {
    pub fn new(github: GitHub) -> Self {
        Self::at(github, "https")
    }

    pub fn at(github: GitHub, scheme: &'static str) -> Self {
        let known = [("gitlab.com", Kind::GitLab), ("codeberg.org", Kind::Forgejo)];
        let kinds = known.into_iter().map(|(host, kind)| (host.to_string(), kind)).collect();
        Self { github, scheme, kinds: RefCell::new(kinds) }
    }

    fn ask(&self, host: &str, path: &str) -> Result<reqwest::Response> {
        let address = format!("{}://{host}{path}", self.scheme);
        self.github
            .block_on(async { self.github.client.get(address).send().await })
            .with_context(|| format!("{host} can't be reached"))
    }

    fn json<T: DeserializeOwned>(&self, host: &str, path: &str) -> Result<Option<T>> {
        let answer = self.ask(host, path)?;
        match answer.status().as_u16() {
            200 => Ok(Some(self.github.block_on(answer.json()).with_context(|| format!("{host}'s answer to {path}"))?)),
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
            let body = self.github.block_on(answer.json::<Value>()).unwrap_or_default();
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
        match split(repo) {
            Some((host, _)) => host.to_string(),
            None => "GitHub".into(),
        }
    }

    fn repo(&self, repo: &str) -> Result<Repo> {
        let Some((host, path)) = split(repo) else { return self.github.repo(repo) };
        let gone =
            || anyhow::anyhow!("there is no public project {path} on {host}. Private ones aren't supported there yet");
        let mut found = match self.kind(host)? {
            Kind::Forgejo => self.json::<Repo>(host, &format!("/api/v1/repos/{path}"))?.ok_or_else(gone)?,
            Kind::GitLab => {
                let p: Project = self.json(host, &Self::lab_path(path))?.ok_or_else(gone)?;
                Repo { id: p.id, full_name: p.path_with_namespace, owner: Owner::default(), private: false }
            }
        };
        ensure!(found.full_name.split('/').count() >= 2, "{host} calls it {:?}", found.full_name);
        found.full_name = format!("{host}/{}", found.full_name);
        found.owner = Owner { login: owner(&found.full_name) };
        Ok(found)
    }

    fn latest_tag(&self, repo: &str) -> Result<Option<String>> {
        match split(repo) {
            Some(_) => Ok(self.latest(repo)?.map(|r| r.tag_name)),
            None => self.github.latest_tag(repo),
        }
    }

    fn latest(&self, repo: &str) -> Result<Option<Release>> {
        let Some((host, path)) = split(repo) else { return self.github.latest(repo) };
        match self.kind(host)? {
            Kind::Forgejo => self.json(host, &format!("/api/v1/repos/{path}/releases/latest")),
            Kind::GitLab => {
                let found: Option<LabRelease> =
                    self.json(host, &format!("{}/releases/permalink/latest", Self::lab_path(path)))?;
                Ok(found.map(|r| {
                    let asset = |l: Link| Asset {
                        id: l.id,
                        name: file_name(&l),
                        size: None,
                        digest: None,
                        browser_download_url: l.url,
                    };
                    Release { tag_name: r.tag_name, assets: r.assets.links.into_iter().map(asset).collect() }
                }))
            }
        }
    }

    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        match split(repo) {
            Some((host, _)) => Ok(TagRef::Useless(self.kind(host)?.words())),
            None => self.github.tag(repo, name),
        }
    }

    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>> {
        match split(repo) {
            Some(_) => Ok(Vec::new()),
            None => self.github.attestations(repo, sha256),
        }
    }

    fn keys(&self, repo: &str, login: &str) -> Result<String> {
        let Some((host, _)) = split(repo) else { return self.github.keys(repo, login) };
        let login = login.strip_prefix(host).map_or(login, |rest| rest.trim_start_matches('/'));
        let answer = self.ask(host, &format!("/{login}.gpg"))?;
        match answer.status().as_u16() {
            200 => Ok(self.github.block_on(answer.text())?),
            _ => Ok(String::new()), // a group has none
        }
    }

    fn download(&self, repo: &str, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        match split(repo) {
            Some(_) => self.github.receive(self.github.client.get(&asset.browser_download_url), asset, to),
            None => self.github.download(repo, asset, to),
        }
    }

    fn building(&self, repo: &str, wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        match split(repo) {
            Some(_) => Ok(Building::Unknown),
            None => self.github.building(repo, wanted),
        }
    }
}
