//! What GitHub says about a repository and its releases. None of it is believed without a signature,
//! see `proof`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Owner {
    pub login: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Repo {
    pub id: u64,
    pub full_name: String,
    pub owner: Owner,
    #[serde(default)]
    pub private: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    #[serde(default)]
    pub id: u64,
    pub name: String,
    /// GitLab doesn't say.
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub digest: Option<String>,
    pub browser_download_url: String,
}

impl Asset {
    /// The SHA-256 that GitHub took when the file was uploaded.
    pub fn sha256(&self) -> Option<&str> {
        self.digest.as_deref()?.strip_prefix("sha256:")
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub assets: Vec<Asset>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
}

/// An annotated tag: the text that was signed, and the signature.
#[derive(Debug, Clone)]
pub struct Tag {
    pub sha: String,
    pub text: String,
    pub signature: String,
}

#[derive(Debug, Clone)]
pub enum TagRef {
    Annotated(Tag),
    /// Only a name for a commit: there is nothing in it to sign.
    Light,
    /// This kind of server has nothing that would link a file to a tag, whoever signed it.
    Useless(&'static str),
}

/// What GitHub is doing about a tag that has no release yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Building {
    /// It can't be asked.
    Unknown,
    /// There is no newer tag, or nothing runs for it.
    Nothing,
    /// Everything that ran for this tag went well.
    Done(String),
    /// The tag, and the workflow that runs for it.
    Running(String, String),
    /// The tag, and where to read what went wrong.
    Failed(String, String),
}

/// Where releases come from. The tests have one made of files.
pub trait Forge {
    /// Who says all this, for messages.
    fn name(&self, _repo: &str) -> String {
        "GitHub".into()
    }
    fn repo(&self, repo: &str) -> Result<Repo>;
    /// The release that the server calls the latest. Often that is only the one that came out last, see
    /// `Desk::newest`. GitHub's website tells it, and unlike the rest, that isn't counted.
    fn latest_tag(&self, repo: &str) -> Result<Option<String>>;
    /// The tags of the last releases, or of `many`. Some may be pre-releases, or have no release. Only many are counted.
    fn recent(&self, repo: &str, many: bool) -> Result<Vec<String>>;
    fn release(&self, repo: &str, tag: &str) -> Result<Option<Release>>;
    fn tag(&self, repo: &str, name: &str) -> Result<TagRef>;
    /// The signed statements about a file, as Sigstore bundles.
    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>>;
    /// The OpenPGP keys of an account on the server that has this repository.
    fn keys(&self, repo: &str, login: &str) -> Result<String>;
    /// This key as the public server for keys has it.
    fn key_server(&self, _id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    /// Writes the file and returns its SHA-256.
    fn download(&self, repo: &str, asset: &Asset, to: &mut dyn Write) -> Result<String>;
    /// What happens about the newest tag that `wanted` picks.
    fn building(&self, _repo: &str, _wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        Ok(Building::Unknown)
    }
}

/// Where a server doesn't say how large a file is.
const LARGEST: u64 = 4 << 30;

/// An answer isn't larger than this, whatever server it is.
const MOST: usize = 32 << 20;

pub async fn body(mut answer: reqwest::Response) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
        ensure!(out.len() + part.len() <= MOST, "the answer doesn't end");
        out.extend_from_slice(&part);
    }
    Ok(out)
}

pub async fn text(answer: reqwest::Response) -> Result<String> {
    Ok(String::from_utf8_lossy(&body(answer).await?).into_owned())
}

pub async fn json<T: DeserializeOwned>(answer: reqwest::Response) -> Result<T> {
    Ok(serde_json::from_slice(&body(answer).await?)?)
}

/// GitHub wants to know who asks, and there is no token, or not any more. Only you can do something about it.
#[derive(Debug)]
pub struct SignIn(String);

impl std::fmt::Display for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SignIn {}

type Find = Box<dyn Fn(&str) -> Option<String>>;

/// When a release was asked for, and whether it was there.
type Asked = (Instant, Option<Release>);

pub struct GitHub {
    runtime: tokio::runtime::Runtime,
    pub client: reqwest::Client,
    api: String,
    site: String,
    /// From the environment. It is used for everything.
    token: Option<String>,
    /// Finds the token for an owner. It is used for their private repositories and nothing else.
    find: Find,
    found: RefCell<HashMap<String, Option<String>>>,
    private: RefCell<HashSet<String>>,
    /// Whether something that a workflow ran for is a tag, by repository and name.
    tags: RefCell<HashMap<(String, String), bool>>,
    looks: Cell<u64>,
    /// Releases that were asked for already, by repository and tag, and when.
    releases: RefCell<HashMap<(String, String), Asked>>,
    /// Whose newest release was looked up already.
    seen: RefCell<HashSet<String>>,
}

/// What GitHub knows about a token.
pub struct Token {
    pub login: String,
    pub ends: Option<String>,
    /// What an old kind of token may do. The new kind has it on GitHub's website only.
    pub scopes: Option<String>,
}

enum Answer<T> {
    Found(T),
    Missing,
}

impl GitHub {
    pub fn new(find: Find) -> Result<Self> {
        let token = ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|k| std::env::var(k).ok()).filter(|t| !t.is_empty());
        Self::at("https://api.github.com", "https://github.com", token, find)
    }

    /// With this token for everything.
    pub fn with_token(token: Option<String>) -> Result<Self> {
        Self::at("https://api.github.com", "https://github.com", token, Box::new(|_: &str| None))
    }

    pub fn at(api: &str, site: &str, token: Option<String>, find: Find) -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let client = reqwest::Client::builder()
            .user_agent(concat!("tagalong/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(30))
            .https_only(api.starts_with("https://"))
            .build()?;
        let (found, private, tags) = (RefCell::default(), RefCell::default(), RefCell::default());
        Ok(Self {
            runtime,
            client,
            api: api.into(),
            site: site.into(),
            token,
            find,
            found,
            private,
            tags,
            looks: Cell::new(0),
            releases: RefCell::default(),
            seen: RefCell::default(),
        })
    }

    fn is_private(&self, repo: &str) -> bool {
        self.private.borrow().contains(&repo.to_lowercase())
    }

    /// From now on, questions about this repository are asked with its owner's token.
    pub fn private(&self, repo: &str) {
        self.private.borrow_mut().insert(repo.to_lowercase());
    }

    fn owners(&self, repo: &str) -> Option<String> {
        let owner = owner(repo).to_lowercase();
        self.found.borrow_mut().entry(owner.clone()).or_insert_with(|| (self.find)(&owner)).clone()
    }

    /// GitHub says that there is no such repository. If there is a token that may see it, it's worth asking again.
    fn may_be_private(&self, repo: &str) -> bool {
        let again = !self.is_private(repo) && (self.token.is_some() || self.owners(repo).is_some());
        if again {
            self.private(repo);
        }
        again
    }

    fn token_for(&self, repo: &str) -> Result<Option<String>> {
        if self.token.is_some() || !self.is_private(repo) {
            return Ok(self.token.clone());
        }
        let owner = owner(repo);
        let why = || {
            SignIn(format!(
                "{repo} is private, and there is no token for {owner}. Sign in: tagalong login https://github.com/{owner}"
            ))
        };
        Ok(Some(self.owners(repo).ok_or_else(why)?))
    }

    fn no_such(&self, repo: &str) -> anyhow::Error {
        let owner = owner(repo);
        if self.is_private(repo) {
            return anyhow::anyhow!(
                "GitHub has no repository {repo}, or the token for {owner} isn't allowed to see it (tagalong login https://github.com/{owner} makes another)"
            );
        }
        anyhow::anyhow!(
            "there is no public repository {repo} on GitHub. If it is private, sign in first: tagalong login https://github.com/{owner}"
        )
    }

    /// Asks GitHub whose token it is.
    pub fn whose(&self, token: &str) -> Result<Token> {
        self.block_on(async {
            let ask = self.client.get(format!("{}/user", self.api)).bearer_auth(token);
            let answer = ask.send().await.map_err(reqwest::Error::without_url).context("GitHub can't be reached")?;
            match answer.status().as_u16() {
                200 => {}
                401 => bail!("GitHub doesn't know this token, or it has ended"),
                other => bail!("GitHub answered {other}"),
            }
            let word = |key: &str| Some(answer.headers().get(key)?.to_str().ok()?.trim().to_string());
            let ends = word("github-authentication-token-expiration");
            let scopes = word("x-oauth-scopes").filter(|s| !s.is_empty());
            let who: Owner = json(answer).await?;
            Ok(Token { login: who.login, ends: ends.map(|e| e.chars().take(10).collect()), scopes })
        })
    }

    pub fn block_on<F: Future>(&self, work: F) -> F::Output {
        self.runtime.block_on(work)
    }

    /// Asks about a repository; `path` is what comes after its name.
    fn api<T: DeserializeOwned>(&self, repo: &str, path: &str) -> Result<Answer<T>> {
        let token = self.token_for(repo)?;
        self.block_on(async {
            let mut ask = self
                .client
                .get(format!("{}/repos/{repo}{path}", self.api))
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
            if let Some(token) = &token {
                ask = ask.bearer_auth(token);
            }
            let answer = ask.send().await.map_err(reqwest::Error::without_url).context("GitHub can't be reached")?;
            let status = answer.status().as_u16();
            let number = |key: &str| answer.headers().get(key)?.to_str().ok()?.parse::<u64>().ok();
            let (left, again) = (number("x-ratelimit-remaining"), number("x-ratelimit-reset"));
            match status {
                200 => Ok(Answer::Found(
                    json(answer).await.with_context(|| format!("GitHub's answer about {repo}{path}"))?,
                )),
                404 => Ok(Answer::Missing),
                403 | 429 if left == Some(0) => bail!(used_up(again, token.is_some())),
                401 | 403 if token.is_some() => {
                    Err(self.turned_away(repo, status, answer.headers().contains_key("x-github-sso")).into())
                }
                _ => bail!("GitHub answered {status} to a question about {repo}{path}"),
            }
        })
    }

    /// Writes what comes, up to the size that was announced, and returns its SHA-256.
    pub fn receive(&self, ask: reqwest::RequestBuilder, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        self.block_on(async {
            let answer = ask.send().await.and_then(reqwest::Response::error_for_status);
            let mut answer = answer.map_err(reqwest::Error::without_url)?;
            let (mut hash, mut size) = (Sha256::new(), 0);
            while let Some(part) = answer.chunk().await.map_err(reqwest::Error::without_url)? {
                size += part.len() as u64;
                if size > asset.size.unwrap_or(LARGEST) {
                    bail!("{} is larger than it should be", asset.name);
                }
                hash.update(&part);
                to.write_all(&part)?;
            }
            Ok(hex::encode(hash.finalize()))
        })
        .with_context(|| format!("{} can't be downloaded", asset.name))
    }

    fn latest_by_api(&self, repo: &str) -> Result<Option<String>> {
        Ok(match self.api::<Release>(repo, "/releases/latest")? {
            Answer::Found(r) => Some(r.tag_name),
            Answer::Missing => None,
        })
    }

    /// Without a token, GitHub gives the same answer to the same question for a minute or two. So where a new one is
    /// wanted, the question has to be another one.
    fn another(&self) -> u64 {
        self.looks.set(self.looks.get() + 1);
        seconds() + self.looks.get()
    }

    fn is_tag(&self, repo: &str, name: &str) -> Result<bool> {
        let key = (repo.to_string(), name.to_string());
        if let Some(known) = self.tags.borrow().get(&key) {
            return Ok(*known);
        }
        let found = matches!(self.api::<Value>(repo, &format!("/git/ref/tags/{}", encoded(name)))?, Answer::Found(_));
        self.tags.borrow_mut().insert(key, found);
        Ok(found)
    }

    fn turned_away(&self, repo: &str, status: u16, sso: bool) -> SignIn {
        let owner = owner(repo);
        let (which, new) = match self.token {
            Some(_) => ("the token in GITHUB_TOKEN".to_string(), "Set another one".to_string()),
            None => (
                format!("your token for {owner}"),
                format!("Make a new one: tagalong login https://github.com/{owner}"),
            ),
        };
        SignIn(match status {
            401 => format!("GitHub doesn't accept {which} any more. {new}"),
            _ if sso => {
                format!("{owner} wants {which} to be authorised for its single sign-on, on GitHub next to the token")
            }
            _ => format!("{which} may not read that in {repo}. It needs to read Contents and Attestations. {new}"),
        })
    }
}

fn owner(repo: &str) -> &str {
    repo.split('/').next().unwrap_or(repo)
}

fn seconds() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// GitHub counts what comes from one internet connection, for public repositories too.
fn used_up(again: Option<u64>, token: bool) -> String {
    let wait = match again.map(|t| t.saturating_sub(seconds()).div_ceil(60)) {
        None => "later".to_string(),
        Some(0 | 1) => "in a minute".to_string(),
        Some(n) => format!("in {n} minutes"),
    };
    if token {
        return format!(
            "GitHub answers a limited number of questions an hour, and yours are used up. Try again {wait}"
        );
    }
    format!(
        "GitHub answers 60 questions an hour from one connection, and they are used up. Try again {wait}, or set \
         GITHUB_TOKEN, which allows many more"
    )
}

/// The tag at the end of `https://github.com/owner/name/releases/tag/v1.2`.
pub fn tag_in(address: &str) -> Option<String> {
    let (_, tag) = address.split_once("/releases/tag/")?;
    decoded(tag).filter(|t| !t.is_empty())
}

/// The tags in GitHub's feed of releases. What the maintainer wrote about a release is in there too, but escaped.
pub fn tags_in(feed: &str) -> Vec<String> {
    let links = feed.lines().filter(|l| l.trim_start().starts_with("<link rel=\"alternate\""));
    links.filter_map(|l| tag_in(l.split_once("href=\"")?.1.split('"').next()?)).collect()
}

/// A tag in an address: only what would end the path there is written differently.
pub fn encoded(tag: &str) -> String {
    tag.chars().fold(String::new(), |out, c| match c {
        '%' | '#' | '?' | ' ' => format!("{out}%{:02X}", c as u32),
        _ => out + &c.to_string(),
    })
}

/// `x%2F1.0` as it was meant.
pub fn decoded(text: &str) -> Option<String> {
    let (mut out, mut rest) = (Vec::new(), text.as_bytes());
    while let [first, more @ ..] = rest {
        let code = more.get(..2).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (first, code) {
            (b'%', Some(byte)) => {
                out.push(byte);
                rest = &more[2..];
            }
            _ => {
                out.push(*first);
                rest = more;
            }
        }
    }
    String::from_utf8(out).ok()
}

impl Forge for GitHub {
    fn latest_tag(&self, repo: &str) -> Result<Option<String>> {
        if self.is_private(repo) {
            // the website only shows it to a browser that is signed in
            return self.latest_by_api(repo);
        }
        let (status, address) = self.block_on(async {
            let mut page = format!("{}/{repo}/releases/latest", self.site);
            if !self.seen.borrow_mut().insert(repo.to_string()) {
                page = format!("{page}?look={}", self.another()); // somebody is waiting for the next one
            }
            let answer = self.client.head(page).send().await.context("GitHub can't be reached")?;
            anyhow::Ok((answer.status().as_u16(), answer.url().to_string()))
        })?;
        match status {
            200 => Ok(tag_in(&address)),
            404 if self.may_be_private(repo) => self.latest_by_api(repo),
            404 => Err(self.no_such(repo)),
            other => bail!("GitHub answered {other}"),
        }
    }

    fn repo(&self, repo: &str) -> Result<Repo> {
        let mut answer = self.api::<Repo>(repo, "")?;
        if matches!(answer, Answer::Missing) && self.may_be_private(repo) {
            answer = self.api(repo, "")?;
        }
        let Answer::Found(r) = answer else { return Err(self.no_such(repo)) };
        if r.private {
            self.private(&r.full_name); // it may have another name now
        }
        Ok(r)
    }

    fn recent(&self, repo: &str, many: bool) -> Result<Vec<String>> {
        if many || self.is_private(repo) {
            let page = if many { "/releases?per_page=100" } else { "/releases?per_page=20" };
            let Answer::Found(list) = self.api::<Vec<Release>>(repo, page)? else { return Ok(Vec::new()) };
            return Ok(list.into_iter().filter(|r| !r.prerelease && !r.draft).map(|r| r.tag_name).collect());
        }
        self.block_on(async {
            let mut page = format!("{}/{repo}/releases.atom", self.site);
            if !self.seen.borrow_mut().insert(page.clone()) {
                page = format!("{page}?look={}", self.another());
            }
            let answer = self.client.get(page).send().await.context("GitHub can't be reached")?;
            match answer.status().as_u16() {
                200 => Ok(tags_in(&text(answer).await?)),
                404 => Ok(Vec::new()),
                other => bail!("GitHub answered {other}"),
            }
        })
    }

    fn release(&self, repo: &str, tag: &str) -> Result<Option<Release>> {
        let key = (repo.to_string(), tag.to_string());
        if let Some((when, known)) = self.releases.borrow().get(&key) {
            // one that wasn't there may have come since; but this question is counted
            if known.is_some() || when.elapsed() < Duration::from_secs(180) {
                return Ok(known.clone());
            }
        }
        let found = match self.api::<Release>(repo, &format!("/releases/tags/{}", encoded(tag)))? {
            Answer::Found(r) => Some(r),
            Answer::Missing => None,
        };
        self.releases.borrow_mut().insert(key, (Instant::now(), found.clone()));
        Ok(found)
    }

    fn tag(&self, repo: &str, name: &str) -> Result<TagRef> {
        #[derive(Deserialize)]
        struct Ref {
            object: Object,
        }
        #[derive(Deserialize)]
        struct Object {
            #[serde(rename = "type")]
            kind: String,
            sha: String,
        }
        #[derive(Deserialize)]
        struct Signed {
            verification: Verification,
        }
        #[derive(Deserialize)]
        struct Verification {
            payload: Option<String>,
            signature: Option<String>,
        }
        let Answer::Found(Ref { object }) = self.api(repo, &format!("/git/ref/tags/{}", encoded(name)))? else {
            bail!("{repo} has no tag {name}");
        };
        if object.kind != "tag" {
            return Ok(TagRef::Light);
        }
        let Answer::Found(Signed { verification: v }) = self.api(repo, &format!("/git/tags/{}", object.sha))? else {
            bail!("{repo}'s tag {name} can't be read");
        };
        Ok(TagRef::Annotated(Tag {
            sha: object.sha,
            text: v.payload.unwrap_or_default(),
            signature: v.signature.unwrap_or_default(),
        }))
    }

    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>> {
        #[derive(Deserialize)]
        struct List {
            attestations: Vec<One>,
        }
        #[derive(Deserialize)]
        struct One {
            bundle: Option<Value>,
        }
        Ok(match self.api::<List>(repo, &format!("/attestations/sha256:{sha256}?per_page=30"))? {
            Answer::Found(list) => list.attestations.into_iter().filter_map(|x| x.bundle).collect(),
            Answer::Missing => Vec::new(),
        })
    }

    fn keys(&self, _repo: &str, login: &str) -> Result<String> {
        self.block_on(async {
            let answer = self.client.get(format!("{}/{login}.gpg", self.site)).send().await?;
            match answer.status().as_u16() {
                200 => text(answer).await,
                404 => Ok(String::new()), // an organisation has none
                other => bail!("GitHub answered {other}"),
            }
        })
        .with_context(|| format!("the public keys of {login} can't be read from GitHub"))
    }

    fn download(&self, repo: &str, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        let ask = if self.is_private(repo) {
            // sends on to a server for files, which gets an address that works for a few minutes, not the token
            let ask = self.client.get(format!("{}/repos/{repo}/releases/assets/{}", self.api, asset.id));
            let token = self.token_for(repo)?.context("no token")?;
            ask.header("Accept", "application/octet-stream").bearer_auth(token)
        } else {
            self.client.get(&asset.browser_download_url)
        };
        self.receive(ask, asset, to)
    }

    fn building(&self, repo: &str, wanted: &dyn Fn(&str) -> bool) -> Result<Building> {
        #[derive(Deserialize)]
        struct Runs {
            workflow_runs: Vec<Run>,
        }
        #[derive(Deserialize)]
        struct Run {
            name: Option<String>,
            head_branch: Option<String>,
            status: String,
            conclusion: Option<String>,
            html_url: String,
        }
        let page = format!("/actions/runs?event=push&per_page={}", 30 + self.another() % 60);
        let Answer::Found(Runs { workflow_runs: runs }) = self.api(repo, &page)? else {
            return Ok(Building::Unknown);
        };
        // The newest comes first. What it calls the branch may be a tag, and it doesn't say which.
        let mut newest = None;
        for name in runs.iter().filter_map(|r| r.head_branch.as_deref()).filter(|b| wanted(b)) {
            if self.is_tag(repo, name)? {
                newest = Some(name.to_string());
                break;
            }
        }
        let Some(tag) = newest else { return Ok(Building::Nothing) };
        let for_it: Vec<&Run> = runs.iter().filter(|r| r.head_branch.as_deref() == Some(&tag)).collect();
        if let Some(run) = for_it.iter().find(|r| r.status != "completed") {
            return Ok(Building::Running(tag, run.name.clone().unwrap_or_default()));
        }
        let fine = |r: &&&Run| matches!(r.conclusion.as_deref(), Some("success" | "skipped" | "neutral"));
        Ok(match for_it.iter().find(|r| !fine(r)) {
            Some(run) => Building::Failed(tag, run.html_url.clone()),
            None => Building::Done(tag),
        })
    }
}
