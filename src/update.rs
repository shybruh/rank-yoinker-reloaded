//! Self-update from GitHub Releases: checks the latest release, downloads the
//! Windows zip, verifies its SHA-256 and swaps the running exe in place.

use std::io::{Cursor, Read};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const REPO: &str = "shybruh/rank-yoinker-reloaded";
const ASSET: &str = "mabat-windows-x64.zip";
const EXE: &str = "mabat.exe";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Release {
    /// Without the leading "v".
    pub version: String,
    pub url: String,
    pub sha256: Option<String>,
}

pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases/latest")
}

/// A normal client for GitHub (the Riot one accepts self-signed certs).
fn http() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(concat!("Mabat/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .build()?)
}

fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>().ok());
    Some((it.next()??, it.next().flatten().unwrap_or(0), it.next().flatten().unwrap_or(0)))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The latest release if it is newer than this build.
pub async fn check() -> Result<Option<Release>> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = http()?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .send()
        .await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let v: Value = resp.error_for_status()?.json().await?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, CURRENT) {
        return Ok(None);
    }
    let asset = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|a| a["name"] == ASSET)
        .ok_or_else(|| anyhow!("release {tag} has no {ASSET}"))?;
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        url: asset["browser_download_url"].as_str().unwrap_or_default().to_string(),
        sha256: asset["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::to_lowercase),
    }))
}

/// Downloads and installs `rel` over the running exe. Returns the exe path
/// to relaunch. `progress` gets 0.0..=1.0.
pub async fn install(rel: &Release, progress: impl Fn(f32)) -> Result<PathBuf> {
    let mut resp = http()?.get(&rel.url).send().await?.error_for_status()?;
    let total = resp.content_length().unwrap_or(0);
    let mut bytes = Vec::with_capacity(total as usize);
    while let Some(chunk) = resp.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if total > 0 {
            progress(bytes.len() as f32 / total as f32);
        }
    }

    if let Some(expected) = &rel.sha256 {
        let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if &actual != expected {
            bail!("download is corrupted (SHA-256 mismatch)");
        }
    }

    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).context("not a zip file")?;
    let mut exe_bytes = Vec::new();
    let mut found = false;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?.to_string();
        if entry.is_file() && name.rsplit(['/', '\\']).next() == Some(EXE) {
            entry.read_to_end(&mut exe_bytes)?;
            found = true;
            break;
        }
    }
    if !found {
        bail!("{EXE} not found in the download");
    }
    if exe_bytes.len() < 1024 || &exe_bytes[..2] != b"MZ" {
        bail!("{EXE} in the download is not a Windows program");
    }

    let exe = std::env::current_exe()?;
    let new = exe.with_extension("exe.new");
    let old = exe.with_extension("exe.old");
    std::fs::write(&new, &exe_bytes).with_context(|| format!("can't write to {}", new.display()))?;
    let _ = std::fs::remove_file(&old);
    // Windows lets a running exe be renamed but not overwritten.
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e).context("can't move the current version aside");
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe);
        return Err(e).context("can't put the new version in place");
    }
    Ok(exe)
}

/// Starts the freshly installed exe with the same arguments.
pub fn relaunch(exe: &PathBuf) -> Result<()> {
    std::process::Command::new(exe).args(std::env::args().skip(1)).spawn()?;
    Ok(())
}

/// Removes the previous version left behind by an update. The old process may
/// still be shutting down, so this retries for a few seconds.
pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = exe.with_extension("exe.old");
    if !old.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.4.0", "0.3.0"));
        assert!(is_newer("v1.0", "0.9.9"));
        assert!(is_newer("0.3.10", "0.3.9"));
        assert!(!is_newer("v0.3.0", "0.3.0"));
        assert!(!is_newer("v0.2.9", "0.3.0"));
        assert!(!is_newer("nightly", "0.3.0"));
        assert!(!is_newer("v0.4.0-beta", "0.4.0"));
    }
}
