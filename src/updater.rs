use serde::Deserialize;
use std::fmt;
use std::time::Duration;
use ureq::config::Config;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().trim_start_matches(['v', 'V']);
        let core = trimmed.split(['-', '+']).next()?;

        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;

        if parts.next().is_some() {
            return None;
        }

        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckResult {
    UpToDate {
        current: String,
    },
    UpdateAvailable {
        current: String,
        latest: String,
        release_url: String,
    },
    Failed(String),
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: String,
}

pub fn repo_page_url(github_repo: &str) -> String {
    let repo = github_repo.trim().trim_matches('/');
    format!("https://github.com/{repo}")
}

fn build_http_config() -> Config {
    let tls_config = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();

    ureq::Agent::config_builder()
        .tls_config(tls_config)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
}

pub fn check_for_updates(github_repo: &str) -> UpdateCheckResult {
    let repo = github_repo.trim().trim_matches('/');
    if repo.is_empty() || !repo.contains('/') {
        return UpdateCheckResult::Failed(
            "Invalid github_repo format (expected \"owner/repo\")".to_string(),
        );
    }

    let api_url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let user_agent = format!("tarkov-music-controller/{CURRENT_VERSION}");
    let agent = ureq::Agent::new_with_config(build_http_config());

    let response = match agent
        .get(&api_url)
        .header("User-Agent", &user_agent)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => resp,
        Err(err) => return UpdateCheckResult::Failed(format!("Network error: {err}")),
    };

    let body = match response.into_body().read_to_string() {
        Ok(text) => text,
        Err(err) => return UpdateCheckResult::Failed(format!("Failed to read response: {err}")),
    };

    let release: GitHubRelease = match serde_json::from_str(&body) {
        Ok(parsed) => parsed,
        Err(err) => {
            return UpdateCheckResult::Failed(format!("Failed to parse GitHub JSON: {err}"));
        }
    };

    compare_versions(CURRENT_VERSION, &release.tag_name, release.html_url)
}

pub fn compare_versions(
    current_str: &str,
    latest_tag: &str,
    release_url: String,
) -> UpdateCheckResult {
    let Some(current) = Version::parse(current_str) else {
        return UpdateCheckResult::Failed(format!("Invalid current version: {current_str}"));
    };
    let Some(latest) = Version::parse(latest_tag) else {
        return UpdateCheckResult::Failed(format!("Invalid release tag: {latest_tag}"));
    };

    if latest > current {
        UpdateCheckResult::UpdateAvailable {
            current: current.to_string(),
            latest: latest.to_string(),
            release_url,
        }
    } else {
        UpdateCheckResult::UpToDate {
            current: current.to_string(),
        }
    }
}

pub fn open_in_browser(url: &str) -> Result<(), String> {
    open::that(url).map_err(|err| format!("Failed to open browser for {url}: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_invalid_versions() {
        assert_eq!(
            Version::parse("v1.2.3"),
            Some(Version {
                major: 1,
                minor: 2,
                patch: 3
            })
        );
        assert_eq!(
            Version::parse("0.10.2-beta.1"),
            Some(Version {
                major: 0,
                minor: 10,
                patch: 2
            })
        );
        assert_eq!(Version::parse("1.2"), None);
        assert_eq!(Version::parse("1.2.3.4"), None);
        assert_eq!(Version::parse("not-a-version"), None);
    }

    #[test]
    fn detects_newer_version_correctly() {
        let url = "https://github.com/dreadfulgleam/tarkov-music-controller/releases/tag/v0.2.0"
            .to_string();
        assert_eq!(
            compare_versions("0.1.0", "v0.2.0", url.clone()),
            UpdateCheckResult::UpdateAvailable {
                current: "0.1.0".to_string(),
                latest: "0.2.0".to_string(),
                release_url: url,
            }
        );

        assert_eq!(
            compare_versions(
                "0.2.0",
                "v0.2.0",
                "https://github.com/dreadfulgleam/tarkov-music-controller/releases/tag/v0.2.0"
                    .to_string()
            ),
            UpdateCheckResult::UpToDate {
                current: "0.2.0".to_string(),
            }
        );

        assert!(Version::parse("0.10.0") > Version::parse("0.2.0"));
    }

    #[test]
    fn repo_page_url_points_to_main_repository_page() {
        assert_eq!(
            repo_page_url(" /dreadfulgleam/tarkov-music-controller/ "),
            "https://github.com/dreadfulgleam/tarkov-music-controller"
        );
    }

    #[test]
    fn http_config_uses_native_tls_and_timeout() {
        let cfg = build_http_config();
        assert_eq!(cfg.tls_config().provider(), TlsProvider::NativeTls);
        assert_eq!(cfg.timeouts().global, Some(Duration::from_secs(10)));
    }
}
