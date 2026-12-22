use std::time::Duration;

use serde::Deserialize;

const RAINYUN_LATEST_YML: &str =
    "https://cn-sy1.rains3.com/frp-console-releases/releases/latest.yml";
const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/THEysh/FRP-Console/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub download_url: String,
    pub source: &'static str,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
}

/// 比较语义化版本号（支持 1.2.266 / 2.0.0-alpha.1）
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> (u64, u64, u64) {
        let clean = s.trim().trim_start_matches('v').split('-').next().unwrap_or("");
        let mut parts = clean.split('.');
        let major = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let minor = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        let patch = parts.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        (major, minor, patch)
    };
    parse(candidate) > parse(current)
}

/// 检查更新：优先雨云对象存储国内镜像，失败自动降级 GitHub Releases
pub fn check_for_update(current_version: &str) -> Option<UpdateInfo> {
    if let Ok(resp) = ureq::get(RAINYUN_LATEST_YML)
        .timeout(Duration::from_secs(4))
        .call()
    {
        if let Ok(text) = resp.into_string() {
            let mut ver = String::new();
            let mut path = String::new();
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("version:") {
                    ver = v.trim().trim_matches('"').to_string();
                } else if let Some(p) = line.strip_prefix("path:") {
                    path = p.trim().trim_matches('"').to_string();
                }
            }
            if !ver.is_empty() && is_newer_version(current_version, &ver) {
                let url = if path.is_empty() {
                    "https://github.com/THEysh/FRP-Console/releases/latest".into()
                } else {
                    format!(
                        "https://cn-sy1.rains3.com/frp-console-releases/releases/{}",
                        path
                    )
                };
                return Some(UpdateInfo {
                    latest_version: ver,
                    download_url: url,
                    source: "雨云国内镜像",
                });
            }
        }
    }

    if let Ok(resp) = ureq::get(GITHUB_LATEST_API)
        .set("User-Agent", "FRP-Console-v2")
        .timeout(Duration::from_secs(5))
        .call()
    {
        if let Ok(rel) = resp.into_json::<GhRelease>() {
            let ver = rel.tag_name.trim_start_matches('v').to_string();
            if is_newer_version(current_version, &ver) {
                return Some(UpdateInfo {
                    latest_version: ver,
                    download_url: rel.html_url,
                    source: "GitHub Releases",
                });
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_works() {
        assert!(is_newer_version("1.2.266", "2.0.0"));
        assert!(is_newer_version("2.0.0", "2.0.1"));
        assert!(!is_newer_version("2.0.1", "2.0.1"));
        assert!(!is_newer_version("2.0.1", "1.2.266"));
    }
}
