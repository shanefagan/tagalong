//! What GitHub says about a repository and its releases. None of it is believed without a signature,
//! see `proof`.

use std::io::Write;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Deserialize)]
pub struct Owner {
    pub login: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Repo {
    pub id: u64,
    pub full_name: String,
    pub owner: Owner,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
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
}

/// Where releases come from. The tests have one made of files.
pub trait Forge {
    fn repo(&self, repo: &str) -> Result<Repo>;
    fn latest(&self, repo: &str) -> Result<Option<Release>>;
    fn tag(&self, repo: &str, name: &str) -> Result<TagRef>;
    /// The signed statements about a file, as Sigstore bundles.
    fn attestations(&self, repo: &str, sha256: &str) -> Result<Vec<Value>>;
    /// The OpenPGP keys of an account.
    fn keys(&self, login: &str) -> Result<String>;
    /// Writes the file and returns its SHA-256.
    fn download(&self, asset: &Asset, to: &mut dyn Write) -> Result<String>;
}

pub struct GitHub {
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
    token: Option<String>,
}

enum Answer<T> {
    Found(T),
    Missing,
}

impl GitHub {
    pub fn new() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let client = reqwest::Client::builder()
            .user_agent(concat!("tagalong/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(30))
            .https_only(true)
            .build()?;
        let token = ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|k| std::env::var(k).ok()).filter(|t| !t.is_empty());
        Ok(Self { runtime, client, token })
    }

    pub fn block_on<F: Future>(&self, work: F) -> F::Output {
        self.runtime.block_on(work)
    }

    fn api<T: DeserializeOwned>(&self, path: &str) -> Result<Answer<T>> {
        self.block_on(async {
            let mut ask = self
                .client
                .get(format!("https://api.github.com/{path}"))
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28");
            if let Some(token) = &self.token {
                ask = ask.bearer_auth(token);
            }
            let answer = ask.send().await.context("GitHub can't be reached")?;
            let status = answer.status().as_u16();
            let left = answer.headers().get("x-ratelimit-remaining").and_then(|v| v.to_str().ok());
            match status {
                200 => Ok(Answer::Found(answer.json().await.with_context(|| format!("GitHub's answer about {path}"))?)),
                404 => Ok(Answer::Missing),
                403 | 429 if left == Some("0") => {
                    bail!("GitHub allows 60 questions an hour without a token, and they are used up. Try again later, or set GITHUB_TOKEN")
                }
                _ => bail!("GitHub answered {status} to {path}"),
            }
        })
    }
}

impl Forge for GitHub {
    fn repo(&self, repo: &str) -> Result<Repo> {
        match self.api(&format!("repos/{repo}"))? {
            Answer::Found(r) => Ok(r),
            Answer::Missing => bail!("there is no public repository {repo} on GitHub"),
        }
    }

    fn latest(&self, repo: &str) -> Result<Option<Release>> {
        Ok(match self.api(&format!("repos/{repo}/releases/latest"))? {
            Answer::Found(r) => Some(r),
            Answer::Missing => None,
        })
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
        let Answer::Found(Ref { object }) = self.api(&format!("repos/{repo}/git/ref/tags/{name}"))? else {
            bail!("{repo} has no tag {name}");
        };
        if object.kind != "tag" {
            return Ok(TagRef::Light);
        }
        let Answer::Found(Signed { verification: v }) = self.api(&format!("repos/{repo}/git/tags/{}", object.sha))?
        else {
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
        Ok(match self.api::<List>(&format!("repos/{repo}/attestations/sha256:{sha256}?per_page=30"))? {
            Answer::Found(list) => list.attestations.into_iter().filter_map(|x| x.bundle).collect(),
            Answer::Missing => Vec::new(),
        })
    }

    fn keys(&self, login: &str) -> Result<String> {
        self.block_on(async {
            let answer = self.client.get(format!("https://github.com/{login}.gpg")).send().await?;
            match answer.status().as_u16() {
                200 => Ok(answer.text().await?),
                404 => Ok(String::new()), // an organisation has none
                other => bail!("GitHub answered {other}"),
            }
        })
        .with_context(|| format!("the public keys of {login} can't be read from GitHub"))
    }

    fn download(&self, asset: &Asset, to: &mut dyn Write) -> Result<String> {
        self.block_on(async {
            let mut answer = self.client.get(&asset.browser_download_url).send().await?.error_for_status()?;
            let (mut hash, mut size) = (Sha256::new(), 0);
            while let Some(part) = answer.chunk().await? {
                size += part.len() as u64;
                if size > asset.size {
                    bail!("{} is larger than GitHub says", asset.name);
                }
                hash.update(&part);
                to.write_all(&part)?;
            }
            Ok(hex::encode(hash.finalize()))
        })
        .with_context(|| format!("{} can't be downloaded", asset.name))
    }
}
