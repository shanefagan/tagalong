//! Where repositories are: GitHub, GitLab and Forgejo (which Codeberg runs), on other people's servers too. Their
//! names start with the server: `github.com/owner/name`, `gitlab.com/group/project`.
//!
//! Only GitHub says something signed about a file. With the others there is one proof: the maintainer's signature on
//! the file or on the release's list of checksums.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::apps::{self, App};
use crate::follow::repo_name;
use crate::github::{
    Asset, Building, Built, Commit, Find, Forge, GitHub, Owner, Release, Repo, SignIn, TagRef, Token, cause, decoded,
    encoded, json, text,
};
use crate::words::plain;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    GitHub,
    GitLab,
    Forgejo,
}

impl Kind {
    pub fn words(self) -> &'static str {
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
    /// Finds the token for an owner on another server than GitHub: `gitlab.com/jo`.
    find: Find,
    found: RefCell<HashMap<String, Option<String>>>,
    /// Those on other servers than GitHub that only answer to a token.
    private: RefCell<HashSet<String>>,
    /// Apps from websites, for the tests. The others are in `apps`.
    pub apps: Vec<App>,
}

#[derive(Deserialize)]
struct Project {
    id: u64,
    path_with_namespace: String,
    /// It only says so to somebody with a token.
    #[serde(default)]
    archived: Option<bool>,
}

#[derive(Deserialize)]
struct LabRelease {
    tag_name: String,
    assets: LabAssets,
    /// It has a date in the future.
    #[serde(default)]
    upcoming_release: bool,
    #[serde(default)]
    released_at: Option<String>,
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

/// Where a private file is for somebody with a token, if it is on the repository's own server. Nobody else gets one.
///
/// GitLab shows a file that was uploaded to a release only to a browser that is signed in. A token gets it somewhere else.
fn own_file(repo: &str, address: &str) -> Option<reqwest::Url> {
    let (host, path) = split(repo);
    let mut url = reqwest::Url::parse(address).ok()?;
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    if format!("{}{port}", url.host_str()?) != host {
        return None;
    }
    let uploaded = url.path().split_once("/uploads/").filter(|(of, file)| {
        let of = of.trim_start_matches('/');
        file.matches('/').count() == 1 && (of.starts_with("-/project/") || of.eq_ignore_ascii_case(path))
    });
    if let Some(file) = uploaded.map(|(_, file)| file.to_string()) {
        url.set_path(&format!("{}/uploads/{file}", Forges::lab_path(path)));
    }
    Some(url)
}

impl From<LabRelease> for Release {
    fn from(r: LabRelease) -> Self {
        let asset =
            |l: Link| Asset { id: l.id, name: file_name(&l), size: None, digest: None, browser_download_url: l.url };
        let assets = r.assets.links.into_iter().map(asset).collect();
        Self { tag_name: r.tag_name, assets, prerelease: r.upcoming_release, draft: false, published_at: r.released_at }
    }
}

impl Forges {
    pub fn new(github: GitHub) -> Self {
        Self::at(github, "https", "keys.openpgp.org")
    }

    /// With tokens for private repositories on other servers than GitHub.
    pub fn with_tokens(self, find: Find) -> Self {
        Self { find, ..self }
    }

    pub fn at(github: GitHub, scheme: &'static str, key_server: &str) -> Self {
        let known = [(GITHUB, Kind::GitHub), ("gitlab.com", Kind::GitLab), ("codeberg.org", Kind::Forgejo)];
        let kinds = known.into_iter().map(|(host, kind)| (host.to_string(), kind)).collect();
        let (key_server, keys) = (key_server.into(), RefCell::default());
        let (find, found, private) = (Box::new(|_: &str| None), RefCell::default(), RefCell::default());
        Self { github, scheme, key_server, kinds: RefCell::new(kinds), keys, find, found, private, apps: Vec::new() }
    }

    /// From now on, questions about this repository are asked with its owner's token.
    pub fn private(&self, repo: &str) {
        match split(repo) {
            (GITHUB, path) => self.github.private(path),
            _ => drop(self.private.borrow_mut().insert(repo.to_lowercase())),
        }
    }

    fn is_private(&self, repo: &str) -> bool {
        self.private.borrow().contains(&repo.to_lowercase())
    }

    fn no_such(&self, repo: &str) -> anyhow::Error {
        let ((host, path), owner) = (split(repo), owner(repo));
        if self.is_private(repo) {
            return anyhow::anyhow!(
                "there is no project {path} on {host}, or your token for {owner} isn't allowed to see it (tagalong \
                 login https://{owner} makes another)"
            );
        }
        anyhow::anyhow!(
            "there is no public project {path} on {host}. If it is private, sign in first: tagalong login \
             https://{owner}"
        )
    }

    fn owners(&self, repo: &str) -> Option<String> {
        let owner = owner(repo).to_lowercase();
        self.found.borrow_mut().entry(owner.clone()).or_insert_with(|| (self.find)(&owner)).clone()
    }

    fn token_for(&self, repo: &str) -> Result<Option<String>> {
        if !self.is_private(repo) {
            return Ok(None);
        }
        let owner = owner(repo);
        let why = || {
            SignIn(format!("it is private, and you have no token for {owner}. Sign in: tagalong login https://{owner}"))
        };
        Ok(Some(self.owners(repo).ok_or_else(why)?))
    }

    fn ask(&self, host: &str, path: &str, token: Option<&str>) -> Result<reqwest::Response> {
        let mut ask = self.github.client.get(format!("{}://{host}{path}", self.scheme));
        if let Some(token) = token {
            ask = ask.bearer_auth(token);
        }
        self.github
            .block_on(async { ask.send().await })
            .map_err(cause)
            .with_context(|| format!("{host} can't be reached"))
    }

    /// GitLab's other interface tells everybody whether a project was archived. Not knowing it isn't worth an error.
    fn is_archived(&self, repo: &str) -> bool {
        let (host, path) = split(repo);
        let question = serde_json::json!({"query": format!("{{ project(fullPath: \"{path}\") {{ archived }} }}")});
        let ask = self.github.client.post(format!("{}://{host}/api/graphql", self.scheme)).json(&question);
        let answer = self.github.block_on(async { json::<Value>(ask.send().await.map_err(cause)?).await });
        answer.is_ok_and(|a| a["data"]["project"]["archived"] == true)
    }

    /// Whether a token works here, and whose it is.
    pub fn whose(&self, host: &str, token: &str) -> Result<Token> {
        let ask = |path: &str| -> Result<Option<Value>> {
            let answer = self.ask(host, path, Some(token))?;
            match answer.status().as_u16() {
                200 => Ok(Some(self.github.block_on(json(answer))?)),
                401 => bail!("{host} doesn't know this token, or it has ended"),
                403 | 404 => Ok(None), // it is one, but may not know this
                other => bail!("{host} answered {other}"),
            }
        };
        let word = |v: &Option<Value>, key: &str| Some(plain(v.as_ref()?[key].as_str()?));
        if self.kind(host)? == Kind::Forgejo {
            let login = word(&ask("/api/v1/user")?, "login").unwrap_or_default();
            return Ok(Token { login, ends: None, scopes: None });
        }
        let login = word(&ask("/api/v4/user")?, "username").unwrap_or_default();
        let about = ask("/api/v4/personal_access_tokens/self")?;
        let scopes = about.as_ref().and_then(|a| a["scopes"].as_array().cloned()).unwrap_or_default();
        let more: Vec<String> =
            scopes.iter().filter_map(|s| s.as_str()).filter(|s| !s.starts_with("read_")).map(plain).collect();
        Ok(Token { login, ends: word(&about, "expires_at"), scopes: Some(more.join(", ")).filter(|s| !s.is_empty()) })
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

    /// Asks a server about a repository.
    fn json<T: DeserializeOwned>(&self, repo: &str, path: &str) -> Result<Option<T>> {
        let (host, owner, token) = (split(repo).0, owner(repo), self.token_for(repo)?);
        let answer = self.ask(host, path, token.as_deref())?;
        match (answer.status().as_u16(), &token) {
            (200, _) => {
                Ok(Some(self.github.block_on(json(answer)).with_context(|| format!("{host}'s answer to {path}"))?))
            }
            (404, _) => Ok(None),
            (429, _) => bail!("{host} answers a limited number of questions, and they are used up. Try again later"),
            (401, Some(_)) => bail!(SignIn(format!(
                "{host} doesn't accept your token for {owner} any more. Make a new one: tagalong login https://{owner}"
            ))),
            (403, Some(_)) => bail!(SignIn(format!(
                "your token for {owner} may not read releases there. Make a new one: tagalong login https://{owner}"
            ))),
            (401 | 403, None) => Ok(None), // a server that shows nothing to strangers
            (other, _) => bail!("{host} answered {other} to a question about {path}"),
        }
    }

    /// What runs on a server. A server that isn't known is asked.
    pub fn kind(&self, host: &str) -> Result<Kind> {
        if let Some(kind) = self.kinds.borrow().get(host) {
            return Ok(*kind);
        }
        let says = |path: &str, key: &str| -> Result<Option<String>> {
            let answer = self.ask(host, path, None)?;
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

impl Forges {
    /// The versions of an app on its maker's website, which are asked for once.
    fn versions(&self, app: &App) -> Result<Vec<Release>> {
        let list = self.once(app.versions.address.clone(), || self.text(&app.versions.address))?;
        let list =
            serde_json::from_str(&list).with_context(|| format!("{} can't be understood", app.versions.address))?;
        app.releases(&list)
    }

    /// The last ones on a server that isn't GitHub.
    fn releases(&self, repo: &str, most: usize, only: &str) -> Result<Vec<Release>> {
        if let Some(app) = self.app(repo) {
            return self.versions(app);
        }
        let (host, path) = split(repo);
        let mut list: Vec<Release> = match self.kind(host)? {
            Kind::GitHub => self.github.history(path)?,
            Kind::Forgejo => {
                let page = format!("/api/v1/repos/{path}/releases?draft=false{only}&limit={most}");
                self.json(repo, &page)?.ok_or_else(|| self.no_such(repo))?
            }
            Kind::GitLab => {
                let page = format!("{}/releases?per_page={most}", Self::lab_path(path));
                let list: Vec<LabRelease> = self.json(repo, &page)?.ok_or_else(|| self.no_such(repo))?;
                list.into_iter().map(Release::from).collect()
            }
        };
        list.retain(|r| !r.draft);
        Ok(list)
    }

    fn text(&self, address: &str) -> Result<String> {
        self.github
            .block_on(async {
                let answer = self.github.client.get(address).send().await.and_then(reqwest::Response::error_for_status);
                text(answer.map_err(cause)?).await
            })
            .with_context(|| format!("{address} can't be read"))
    }
}

/// The path of a repository on GitHub. Another server's could be the same.
fn only_github(repo: &str) -> Result<&str> {
    match split(repo) {
        (GITHUB, path) => Ok(path),
        (host, _) => bail!("only what GitHub's workflows built can be tried so far, and this is on {host}"),
    }
}

impl Forge for Forges {
    fn app(&self, repo: &str) -> Option<&App> {
        self.apps.iter().find(|app| app.name() == repo).or_else(|| apps::find(repo).filter(|app| app.name() == repo))
    }

    fn name(&self, repo: &str) -> String {
        match split(repo).0 {
            GITHUB => "GitHub".into(),
            host => host.into(),
        }
    }

    fn repo(&self, repo: &str) -> Result<Repo> {
        if self.app(repo).is_some() {
            let owner = Owner { login: repo.into() };
            return Ok(Repo { full_name: repo.into(), owner, ..Repo::default() });
        }
        let (host, path) = split(repo);
        let find = || match self.kind(host)? {
            Kind::GitHub => self.github.repo(path).map(Some),
            Kind::Forgejo => self.json::<Repo>(repo, &format!("/api/v1/repos/{path}")),
            Kind::GitLab => Ok(self.json::<Project>(repo, &Self::lab_path(path))?.map(|p| Repo {
                id: p.id,
                full_name: p.path_with_namespace,
                archived: p.archived.unwrap_or_else(|| self.is_archived(repo)),
                ..Repo::default()
            })),
        };
        let mut found = find()?;
        // It may only be there for those who may see it
        if found.is_none() && !self.is_private(repo) && self.owners(repo).is_some() {
            self.private(repo);
            found = find()?;
        }
        let mut found = found.ok_or_else(|| self.no_such(repo))?;
        let name = format!("{host}/{}", found.full_name);
        // it goes into addresses, names of folders and the terminal
        ensure!(repo_name(&name).is_ok_and(|n| n == name), "{host} calls it {:?}", found.full_name);
        found.full_name = name;
        found.owner = Owner { login: owner(&found.full_name) };
        if host != GITHUB {
            found.private = self.is_private(repo);
        }
        if found.private {
            self.private(&found.full_name); // it may have another name now
        }
        Ok(found)
    }

    fn latest_tag(&self, repo: &str) -> Result<Option<String>> {
        match split(repo) {
            (GITHUB, path) => self.github.latest_tag(path),
            _ => Ok(self.recent(repo, false)?.into_iter().next()),
        }
    }

    fn recent(&self, repo: &str, many: bool) -> Result<Vec<String>> {
        if let (GITHUB, path) = split(repo) {
            return self.github.recent(path, many);
        }
        let list = self.releases(repo, if many { 50 } else { 20 }, "&pre-release=false")?;
        Ok(list.into_iter().filter(|r| !r.prerelease).map(|r| r.tag_name).collect())
    }

    fn history(&self, repo: &str) -> Result<Vec<Release>> {
        match split(repo) {
            (GITHUB, path) => self.github.history(path),
            _ => self.releases(repo, 50, ""), // Forgejo doesn't give more
        }
    }

    fn release(&self, repo: &str, tag: &str) -> Result<Option<Release>> {
        if let Some(app) = self.app(repo) {
            return Ok(self.versions(app)?.into_iter().find(|r| r.tag_name == tag));
        }
        let (host, path) = split(repo);
        match self.kind(host)? {
            Kind::GitHub => self.github.release(path, tag),
            Kind::Forgejo => self.json(repo, &format!("/api/v1/repos/{path}/releases/tags/{}", encoded(tag))),
            Kind::GitLab => {
                let tag = encoded(tag).replace('/', "%2F");
                let found: Option<LabRelease> = self.json(repo, &format!("{}/releases/{tag}", Self::lab_path(path)))?;
                Ok(found.map(Release::from))
            }
        }
    }

    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        if self.app(repo).is_some() {
            return Ok(TagRef::Useless("a website"));
        }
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
        if let Some(app) = self.app(repo) {
            return self.once(app.key_file.clone(), || self.text(&app.key_file));
        }
        let (host, path) = split(repo);
        let login = login.strip_prefix(&format!("{host}/")).unwrap_or(login);
        self.once(format!("{host}/{login}"), || {
            if host == GITHUB {
                return self.github.keys(path, login);
            }
            let answer = self.ask(host, &format!("/{}.gpg", encoded(login)), None)?;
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
                let answer = ask.send().await.map_err(cause).with_context(|| format!("{host} can't be reached"))?;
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
            _ => {
                let mut ask = self.github.client.get(&asset.browser_download_url);
                if let Some(token) = self.token_for(repo)?
                    && let Some(address) = own_file(repo, &asset.browser_download_url)
                {
                    // a server for files, to which it may send on, doesn't get the token
                    ask = self.github.client.get(address).bearer_auth(token);
                }
                self.github.receive(ask, asset, to)
            }
        }
    }

    fn building(&self, repo: &str, wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        match split(repo) {
            (GITHUB, path) => self.github.building(path, wanted),
            _ => Ok(Building::Unknown),
        }
    }

    fn commits(&self, repo: &str, branch: &str) -> Result<Vec<Commit>> {
        self.github.commits(only_github(repo)?, branch)
    }

    fn built(&self, repo: &str, branch: &str, commit: &str) -> Result<Built> {
        self.github.built(only_github(repo)?, branch, commit)
    }

    fn archive(&self, repo: &str, kept: &Asset, to: &mut dyn Write) -> Result<String> {
        self.github.archive(only_github(repo)?, kept, to)
    }
}
