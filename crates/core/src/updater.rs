use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

const RAINYUN_LATEST_YML: &str =
    "https://cn-sy1.rains3.com/frp-console-releases/releases/latest.yml";
const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/THEysh/FRP-Console/releases/latest";

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub download_url: String,
    pub page_url: String,
    pub source: &'static str,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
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

fn pick_platform_asset(assets: &[GhAsset]) -> Option<String> {
    let patterns: &[&str] = if cfg!(windows) {
        &["-x64.exe", ".exe", "-win-x64.zip"]
    } else if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            &["-mac-arm64.dmg", ".dmg"]
        } else {
            &["-mac-x64.dmg", ".dmg"]
        }
    } else {
        &["-linux-amd64.deb", ".deb", "-linux-x86_64.tar.gz"]
    };
    for pat in patterns {
        if let Some(a) = assets
            .iter()
            .find(|a| a.name.to_ascii_lowercase().ends_with(pat))
        {
            return Some(a.browser_download_url.clone());
        }
    }
    None
}

/// 检查更新：优先雨云对象存储国内镜像，失败自动降级 GitHub Releases（按当前系统匹配安装包）
pub fn check_for_update(current_version: &str) -> Option<UpdateInfo> {
    if cfg!(windows)
        && let Ok(resp) = ureq::get(RAINYUN_LATEST_YML)
            .timeout(Duration::from_secs(4))
            .call()
        && let Ok(text) = resp.into_string()
    {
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
                page_url: "https://github.com/THEysh/FRP-Console/releases/latest".into(),
                source: "雨云国内镜像",
            });
        }
    }

    if let Ok(resp) = ureq::get(GITHUB_LATEST_API)
        .set("User-Agent", "FRP-Console-v2")
        .timeout(Duration::from_secs(5))
        .call()
        && let Ok(rel) = resp.into_json::<GhRelease>()
    {
        let ver = rel.tag_name.trim_start_matches('v').to_string();
        if is_newer_version(current_version, &ver) {
            let dl = pick_platform_asset(&rel.assets).unwrap_or_else(|| rel.html_url.clone());
            return Some(UpdateInfo {
                latest_version: ver,
                download_url: dl,
                page_url: rel.html_url,
                source: "GitHub Releases",
            });
        }
    }
    None
}

/// 应用内下载安装包到本地临时目录并直接拉起安装程序
pub fn download_and_launch_update(url: &str, version: &str) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("frp-console-updates");
    fs::create_dir_all(&dir).context("创建更新缓存目录失败")?;
    let raw_name = url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && s.contains('.'))
        .unwrap_or("FRP-Console-Setup.exe");
    let safe_name: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '-' | '_'))
        .collect();
    let filename = if safe_name.is_empty() {
        format!("FRP-Console-Setup-{}.exe", version)
    } else {
        safe_name
    };
    let dest = dir.join(&filename);

    let resp = ureq::get(url)
        .set("User-Agent", "FRP-Console-v2")
        .timeout(Duration::from_secs(120))
        .call()
        .context("下载安装包失败")?;
    let mut reader = resp.into_reader();
    let mut file = fs::File::create(&dest).context("创建安装包文件失败")?;
    let bytes = io::copy(&mut reader, &mut file).context("写入安装包失败")?;
    if bytes < 64 * 1024 {
        let _ = fs::remove_file(&dest);
        anyhow::bail!("下载的安装包体积异常（仅 {} 字节），请改用浏览器手动下载", bytes);
    }

    #[cfg(windows)]
    {
        if filename.to_ascii_lowercase().ends_with(".exe") {
            std::process::Command::new(&dest)
                .spawn()
                .context("拉起安装程序失败")?;
        } else {
            let _ = crate::settings::open_dir_in_explorer(&dir);
        }
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&dest)
            .spawn()
            .context("打开 DMG 安装包失败")?;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }

    Ok(dest)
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
