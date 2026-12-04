//! Optional GitHub Contents API sync for `docs/itinerary.enc.json`.
//!
//! Enables mobile `/admin` running in Azure Container Apps (without a local git
//! clone or SSH key) to push updated encrypted snapshots directly to GitHub so
//! GitHub Pages refreshes within ~30 seconds, using optimistic `sha` locking.

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct GitHubSyncConfig {
    /// `"owner/repo"` (e.g. `"zernst3/itinerary-app"`).
    pub repo: String,
    /// Fine-grained PAT with `Contents: Read & Write` on this repo only.
    pub token: String,
    pub branch: String,
    pub file_path: String,
}

impl GitHubSyncConfig {
    /// Load from environment variables. Returns `None` when either `GITHUB_REPO`
    /// or `GITHUB_TOKEN` is unset/blank (local Mac workflow falls back to `git push`).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let repo = std::env::var("GITHUB_REPO").ok()?.trim().to_owned();
        let token = std::env::var("GITHUB_TOKEN").ok()?.trim().to_owned();
        if repo.is_empty() || token.is_empty() || !repo.contains('/') {
            return None;
        }
        let branch = std::env::var("GITHUB_BRANCH")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "main".to_owned());
        let file_path = std::env::var("GITHUB_PUBLISH_PATH")
            .ok()
            .map(|s| s.trim().trim_start_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "docs/itinerary.enc.json".to_owned());
        Some(Self {
            repo,
            token,
            branch,
            file_path,
        })
    }

    #[must_use]
    pub fn contents_api_url(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/contents/{}",
            self.repo, self.file_path
        )
    }
}

#[derive(Debug, Deserialize)]
struct ContentsGetResp {
    sha: String,
}

#[derive(Debug, Serialize)]
struct ContentsPutReq {
    message: String,
    content: String,
    branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha: Option<String>,
}

/// Push `local_snapshot_path` (encrypted `docs/itinerary.enc.json`) to GitHub
/// using the Contents API with optimistic `sha` locking.
pub async fn push_encrypted_snapshot_to_github(
    config: &GitHubSyncConfig,
    local_snapshot_path: &Path,
) -> anyhow::Result<String> {
    let bytes = std::fs::read(local_snapshot_path)?;
    let content_b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("itinerary-app-sync/1.0")
        .build()?;

    let url = config.contents_api_url();
    let get_resp = client
        .get(&url)
        .query(&[("ref", config.branch.as_str())])
        .header("Accept", "application/vnd.github+json")
        .header("Authorization", format!("Bearer {}", config.token))
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "GitHub GET failed: {}",
                redact(&e.to_string(), &config.token)
            )
        })?;

    let existing_sha = if get_resp.status().is_success() {
        let parsed: ContentsGetResp = get_resp.json().await?;
        Some(parsed.sha)
    } else if get_resp.status() == reqwest::StatusCode::NOT_FOUND {
        None
    } else {
        let status = get_resp.status();
        let body = get_resp.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "GitHub GET HTTP {status}: {}",
            redact(&body, &config.token)
        ));
    };

    let put_body = ContentsPutReq {
        message: "chore(publish): update encrypted live itinerary snapshot".to_owned(),
        content: content_b64,
        branch: config.branch.clone(),
        sha: existing_sha,
    };

    let put_resp = client
        .put(&url)
        .header("Accept", "application/vnd.github+json")
        .header("Authorization", format!("Bearer {}", config.token))
        .header("X-GitHub-Api-Version", "2022-11-28")
        .json(&put_body)
        .send()
        .await
        .map_err(|e| {
            anyhow::anyhow!(
                "GitHub PUT failed: {}",
                redact(&e.to_string(), &config.token)
            )
        })?;

    if !put_resp.status().is_success() {
        let status = put_resp.status();
        let body = put_resp.text().await.unwrap_or_default();
        return Err(anyhow::anyhow!(
            "GitHub PUT HTTP {status}: {}",
            redact(&body, &config.token)
        ));
    }

    Ok(format!(
        "Synced encrypted snapshot to GitHub ({} @ {}).",
        config.repo, config.branch
    ))
}

fn redact(msg: &str, token: &str) -> String {
    if token.is_empty() {
        msg.to_owned()
    } else {
        msg.replace(token, "***")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn builds_expected_github_contents_url_and_redacts_token() {
        let cfg = GitHubSyncConfig {
            repo: "zernst3/itinerary-app".to_owned(),
            token: "ghp_super_secret_token".to_owned(),
            branch: "main".to_owned(),
            file_path: "docs/itinerary.enc.json".to_owned(),
        };
        assert_eq!(
            cfg.contents_api_url(),
            "https://api.github.com/repos/zernst3/itinerary-app/contents/docs/itinerary.enc.json"
        );
        let safe = redact("auth failed for ghp_super_secret_token", &cfg.token);
        assert!(!safe.contains("ghp_super_secret_token"));
        assert!(safe.contains("***"));
    }
}
