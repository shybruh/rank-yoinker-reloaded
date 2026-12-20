//! Talks to the local Riot Client (lockfile + local REST API) and to Riot's
//! remote `pd` / `glz` / `shared` game services using the tokens it hands out.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use reqwest::{Method, StatusCode, header::HeaderMap, header::HeaderValue};
use serde_json::Value;
use tokio::sync::{RwLock, Semaphore};

/// Base64 of the platform JSON VALORANT itself sends (PC / Windows).
const CLIENT_PLATFORM: &str = "ew0KCSJwbGF0Zm9ybVR5cGUiOiAiUEMiLA0KCSJwbGF0Zm9ybU9TIjogIldpbmRvd3MiLA0KCSJwbGF0Zm9ybU9TVmVyc2lvbiI6ICIxMC4wLjE5MDQyLjEuMjU2LjY0Yml0IiwNCgkicGxhdGZvcm1DaGlwc2V0IjogIlVua25vd24iDQp9";

#[derive(Debug, Clone)]
pub struct Lockfile {
    pub port: u16,
    pub password: String,
}

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn read_lockfile() -> Option<Lockfile> {
    let path = local_app_data().join(r"Riot Games\Riot Client\Config\lockfile");
    let text = std::fs::read_to_string(path).ok()?;
    // name:pid:port:password:protocol
    let parts: Vec<&str> = text.trim().split(':').collect();
    if parts.len() < 5 {
        return None;
    }
    Some(Lockfile {
        port: parts[2].parse().ok()?,
        password: parts[3].to_string(),
    })
}

#[derive(Debug, Clone)]
struct LogInfo {
    pd_region: String,
    glz_region: String,
    glz_shard: String,
    client_version: Option<String>,
}

/// VALORANT writes the service URLs it talks to into ShooterGame.log; that is
/// the most reliable way to learn the player's shard.
fn read_shooter_log() -> Option<LogInfo> {
    let path = local_app_data().join(r"VALORANT\Saved\Logs\ShooterGame.log");
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut pd = None;
    let mut glz = None;
    let mut version = None;
    for line in text.lines() {
        if pd.is_none() {
            if let Some(idx) = line.find(".a.pvp.net/account-xp/v1/") {
                pd = line[..idx].rsplit('.').next().map(str::to_string);
            }
        }
        if glz.is_none() {
            if let Some(idx) = line.find("https://glz-") {
                let rest = &line[idx + "https://glz-".len()..];
                let mut it = rest.split('.');
                if let (Some(r), Some(s)) = (it.next(), it.next()) {
                    glz = Some((r.to_string(), s.to_string()));
                }
            }
        }
        if version.is_none() {
            if let Some(idx) = line.find("CI server version: ") {
                version = Some(line[idx + "CI server version: ".len()..].trim().to_string());
            }
        }
        if pd.is_some() && glz.is_some() && version.is_some() {
            break;
        }
    }
    let pd = pd?;
    let (glz_region, glz_shard) = glz?;
    if pd == "pbe" {
        return Some(LogInfo {
            pd_region: "na".into(),
            glz_region: "na-1".into(),
            glz_shard: "na".into(),
            client_version: version,
        });
    }
    Some(LogInfo { pd_region: pd, glz_region, glz_shard, client_version: version })
}

pub struct RiotClient {
    http: reqwest::Client,
    lock: Lockfile,
    pub puuid: String,
    pd_url: String,
    glz_url: String,
    shared_url: String,
    client_version: String,
    headers: RwLock<HeaderMap>,
    /// Keeps remote requests from bursting into Riot's rate limiter.
    limiter: Semaphore,
}

impl RiotClient {
    pub fn http_client() -> reqwest::Client {
        reqwest::Client::builder()
            // The local client uses a self-signed certificate.
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(15))
            .build()
            .expect("http client")
    }

    /// Connects to a running Riot Client. Fails if it isn't running or the
    /// player isn't signed in yet.
    pub async fn connect(fallback_version: Option<String>) -> Result<Self> {
        let lock = read_lockfile().context("Riot Client lockfile not found")?;
        let log = read_shooter_log().context("VALORANT log not found – start the game once")?;
        let http = Self::http_client();
        let client_version = log
            .client_version
            .clone()
            .or(fallback_version)
            .ok_or_else(|| anyhow!("unknown client version"))?;
        let pd_url = format!("https://pd.{}.a.pvp.net", log.pd_region);
        let glz_url = format!("https://glz-{}.{}.a.pvp.net", log.glz_region, log.glz_shard);
        let shared_url = format!("https://shared.{}.a.pvp.net", log.pd_region);
        let me = Self {
            http,
            lock,
            puuid: String::new(),
            pd_url,
            glz_url,
            shared_url,
            client_version,
            headers: RwLock::new(HeaderMap::new()),
            limiter: Semaphore::new(4),
        };
        let puuid = me.refresh_tokens().await?;
        Ok(Self { puuid, ..me })
    }

    fn basic_auth(&self) -> String {
        format!("Basic {}", B64.encode(format!("riot:{}", self.lock.password)))
    }

    /// GET against the local Riot Client API.
    pub async fn local(&self, path: &str) -> Result<Value> {
        let url = format!("https://127.0.0.1:{}{}", self.lock.port, path);
        let resp = self
            .http
            .get(url)
            .header("Authorization", self.basic_auth())
            .timeout(Duration::from_secs(5))
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || v.get("errorCode").and_then(Value::as_str) == Some("RPC_ERROR") {
            bail!("local api {path}: {status}");
        }
        Ok(v)
    }

    /// Pulls fresh access/entitlement tokens and returns the player's PUUID.
    async fn refresh_tokens(&self) -> Result<String> {
        let ent = self.local("/entitlements/v1/token").await?;
        let access = ent["accessToken"].as_str().context("no access token yet")?;
        let token = ent["token"].as_str().context("no entitlement token")?;
        let subject = ent["subject"].as_str().context("no subject")?.to_string();
        let mut h = HeaderMap::new();
        h.insert("Authorization", HeaderValue::from_str(&format!("Bearer {access}"))?);
        h.insert("X-Riot-Entitlements-JWT", HeaderValue::from_str(token)?);
        h.insert("X-Riot-ClientPlatform", HeaderValue::from_static(CLIENT_PLATFORM));
        h.insert("X-Riot-ClientVersion", HeaderValue::from_str(&self.client_version)?);
        h.insert("User-Agent", HeaderValue::from_static("ShooterGame/13 Windows/10.0.19043.1.256.64bit"));
        *self.headers.write().await = h;
        Ok(subject)
    }

    async fn remote(&self, method: Method, url: String, body: Option<&Value>) -> Result<(StatusCode, Value)> {
        let _permit = self.limiter.acquire().await?;
        let mut refreshed = false;
        let mut backoff = 3u64;
        for _ in 0..5 {
            let headers = self.headers.read().await.clone();
            let mut req = self.http.request(method.clone(), &url).headers(headers);
            if let Some(b) = body {
                req = req.json(b);
            }
            let resp = req.send().await?;
            let status = resp.status();
            let v: Value = resp.json().await.unwrap_or(Value::Null);
            let code = v.get("errorCode").and_then(Value::as_str).unwrap_or("");
            if status == StatusCode::TOO_MANY_REQUESTS {
                log::warn!("rate limited on {url}, waiting {backoff}s");
                tokio::time::sleep(Duration::from_secs(backoff)).await;
                backoff *= 2;
                continue;
            }
            if (status == StatusCode::UNAUTHORIZED || code == "BAD_CLAIMS") && !refreshed {
                refreshed = true;
                self.refresh_tokens().await?;
                continue;
            }
            return Ok((status, v));
        }
        bail!("giving up on {url}")
    }

    pub async fn pd(&self, path: &str) -> Result<(StatusCode, Value)> {
        self.remote(Method::GET, format!("{}{}", self.pd_url, path), None).await
    }

    pub async fn glz(&self, path: &str) -> Result<(StatusCode, Value)> {
        self.remote(Method::GET, format!("{}{}", self.glz_url, path), None).await
    }

    pub async fn content(&self) -> Result<Value> {
        let (_, v) = self
            .remote(Method::GET, format!("{}/content-service/v3/content", self.shared_url), None)
            .await?;
        Ok(v)
    }

    /// Resolves PUUIDs to `(game name, tag line)`.
    pub async fn names(&self, puuids: &[String]) -> Result<Vec<(String, String, String)>> {
        if puuids.is_empty() {
            return Ok(vec![]);
        }
        let body = Value::from(puuids.to_vec());
        let (_, v) = self
            .remote(Method::PUT, format!("{}/name-service/v2/players", self.pd_url), Some(&body))
            .await?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .map(|p| {
                        (
                            p["Subject"].as_str().unwrap_or_default().to_string(),
                            p["GameName"].as_str().unwrap_or_default().to_string(),
                            p["TagLine"].as_str().unwrap_or_default().to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    // ---- presence ------------------------------------------------------

    pub async fn presences(&self) -> Result<Vec<Presence>> {
        let v = self.local("/chat/v4/presences").await?;
        let list = v["presences"].as_array().cloned().unwrap_or_default();
        Ok(list.iter().map(Presence::parse).collect())
    }
}

/// A decoded chat presence. Riot keeps flipping between a nested
/// (`partyPresenceData` / `matchPresenceData`) and a flat layout, so every
/// field is looked up in both places.
#[derive(Debug, Clone, Default)]
pub struct Presence {
    pub puuid: String,
    pub is_valorant: bool,
    pub loop_state: Option<String>,
    pub party_id: Option<String>,
    pub party_size: u32,
    pub party_state: Option<String>,
    pub queue_id: Option<String>,
    pub provisioning_flow: Option<String>,
    pub account_level: Option<u32>,
    pub card_id: Option<String>,
    pub title_id: Option<String>,
}

impl Presence {
    fn parse(p: &Value) -> Self {
        let puuid = p["puuid"].as_str().unwrap_or_default().to_string();
        let product = p["product"].as_str().unwrap_or_default();
        let mut out = Presence { puuid, is_valorant: product == "valorant", ..Default::default() };
        let Some(private) = p["private"].as_str().filter(|s| !s.is_empty() && !s.contains('{')) else {
            return out;
        };
        let Ok(bytes) = B64.decode(private) else { return out };
        let Ok(d) = serde_json::from_slice::<Value>(&bytes) else { return out };
        let pick = |nested: &str, key: &str| -> Value {
            let n = &d[nested][key];
            if !n.is_null() { n.clone() } else { d[key].clone() }
        };
        let s = |v: Value| v.as_str().map(str::to_string).filter(|s| !s.is_empty());
        out.loop_state = s(pick("matchPresenceData", "sessionLoopState"));
        out.provisioning_flow = s(pick("matchPresenceData", "provisioningFlow"));
        out.party_id = s(pick("partyPresenceData", "partyId"));
        out.party_size = pick("partyPresenceData", "partySize").as_u64().unwrap_or(0) as u32;
        out.party_state = s(pick("partyPresenceData", "partyState"));
        out.queue_id = s(d["queueId"].clone())
            .or_else(|| s(d["matchPresenceData"]["queueId"].clone()))
            .or_else(|| s(d["partyPresenceData"]["queueId"].clone()));
        out.account_level = pick("playerPresenceData", "accountLevel").as_u64().map(|l| l as u32);
        out.card_id = s(pick("playerPresenceData", "playerCardId"));
        out.title_id = s(pick("playerPresenceData", "playerTitleId"));
        out
    }
}
