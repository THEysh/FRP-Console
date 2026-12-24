use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Deserialize;

const RAINYUN_LATEST_YML: &str =
    "https://cn-sy1.rains3.com/frp-console-releases/releases/latest.yml";
const GITHUB_LATEST_API: &str =
    "https://api.github.com/repos/THEysh/FRP-Console/releases/latest";

/// 国内可用的 GitHub Releases 加速镜像前缀（按优先级依次回退，最后兜底 GitHub 直连）
const GITHUB_MIRRORS: &[(&str, &str)] = &[
    ("gh-proxy.com", "https://gh-proxy.com/"),
    ("ghfast.top", "https://ghfast.top/"),
    ("mirror.ghproxy.com", "https://mirror.ghproxy.com/"),
];

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub latest_version: String,
    pub download_url: String,
    pub page_url: String,
    pub source: &'static str,
}

/// 下载进度与取消控制句柄（后台线程写入，UI 线程只读轮询，零阻塞）
pub struct DownloadProgress {
    pub downloaded: AtomicU64,
    pub total: AtomicU64,
    pub speed_bps: AtomicU64,
    pub cancelled: AtomicBool,
    stage: Mutex<String>,
}

impl Default for DownloadProgress {
    fn default() -> Self {
        Self::new()
    }
}

impl DownloadProgress {
    pub fn new() -> Self {
        Self {
            downloaded: AtomicU64::new(0),
            total: AtomicU64::new(0),
            speed_bps: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            stage: Mutex::new("正在连接下载节点…".into()),
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.set_stage("正在取消下载…");
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_stage(&self, text: impl Into<String>) {
        if let Ok(mut g) = self.stage.lock() {
            *g = text.into();
        }
    }

    pub fn stage_text(&self) -> String {
        self.stage
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn snapshot(&self) -> (u64, u64, u64, String) {
        (
            self.downloaded.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
            self.speed_bps.load(Ordering::Relaxed),
            self.stage_text(),
        )
    }
}

#[derive(Debug)]
pub enum DownloadOutcome {
    Completed(PathBuf),
    Cancelled,
}

/// 根据原始下载 URL 与是否启用镜像加速，生成按优先级排列的 `(线路名称, 实际URL)` 候选列表
pub fn build_download_candidates(url: &str, use_mirror: bool) -> Vec<(String, String)> {
    let is_github = url.starts_with("https://github.com/")
        || url.starts_with("https://objects.githubusercontent.com/");
    if !is_github {
        return vec![("官方镜像".into(), url.to_string())];
    }
    let mut out = Vec::new();
    if use_mirror {
        for (name, prefix) in GITHUB_MIRRORS {
            out.push((format!("镜像加速 ({})", name), format!("{}{}", prefix, url)));
        }
    }
    out.push(("GitHub 直连".into(), url.to_string()));
    out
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
        .set("User-Agent", "FRP-Console")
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

/// 选择可写的更新缓存目录：优先 `%TEMP%\frp-console-updates`，若被安全软件拦截则回退到应用数据目录 `updates/`
fn resolve_update_dir() -> Result<PathBuf> {
    let primary = std::env::temp_dir().join("frp-console-updates");
    if fs::create_dir_all(&primary).is_ok() {
        return Ok(primary);
    }
    let fallback = crate::settings::data_dir().join("updates");
    fs::create_dir_all(&fallback).context("创建更新缓存目录失败（请检查磁盘空间或目录权限）")?;
    Ok(fallback)
}

/// 带实时进度、国内 GitHub 镜像自动加速回退与随时取消能力的应用内更新下载器
pub fn download_and_launch_update_with_progress(
    url: &str,
    version: &str,
    use_mirror: bool,
    progress: Arc<DownloadProgress>,
) -> Result<DownloadOutcome> {
    let dir = resolve_update_dir()?;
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
    let mut dest = dir.join(&filename);
    let ts_suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let part = dir.join(format!("{}.{}.part", filename, ts_suffix));

    let candidates = build_download_candidates(url, use_mirror);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(6))
        .timeout_read(Duration::from_secs(20))
        .build();

    let mut last_err = String::from("所有下载线路均不可用");
    let mut succeeded = false;

    for (label, candidate_url) in &candidates {
        if progress.is_cancelled() {
            let _ = fs::remove_file(&part);
            return Ok(DownloadOutcome::Cancelled);
        }
        progress.downloaded.store(0, Ordering::Relaxed);
        progress.total.store(0, Ordering::Relaxed);
        progress.speed_bps.store(0, Ordering::Relaxed);
        progress.set_stage(format!("正在连接 {}…", label));

        let resp = match agent
            .get(candidate_url)
            .set("User-Agent", "FRP-Console")
            .call()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = format!("{} 连接失败: {}", label, e);
                continue;
            }
        };

        // 防御镜像站返回 HTML 报错页（HTTP 200 但实际是网页）
        let ctype = resp
            .header("content-type")
            .unwrap_or("")
            .to_ascii_lowercase();
        if ctype.contains("text/html") {
            last_err = format!("{} 返回了非安装包响应", label);
            continue;
        }

        let content_len = resp
            .header("content-length")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        progress.total.store(content_len, Ordering::Relaxed);
        progress.set_stage(format!("正在通过 {} 下载…", label));

        let mut reader = resp.into_reader();
        let mut file = fs::File::create(&part).context("创建临时安装包文件失败")?;
        let mut buf = [0u8; 32 * 1024];
        let mut total_read = 0u64;
        let mut sample_at = Instant::now();
        let mut sample_bytes = 0u64;
        let mut stream_err: Option<String> = None;

        loop {
            if progress.is_cancelled() {
                drop(file);
                let _ = fs::remove_file(&part);
                return Ok(DownloadOutcome::Cancelled);
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = file.write_all(&buf[..n]) {
                        stream_err = Some(format!("写入本地文件失败: {}", e));
                        break;
                    }
                    total_read += n as u64;
                    sample_bytes += n as u64;
                    progress.downloaded.store(total_read, Ordering::Relaxed);
                    let elapsed = sample_at.elapsed();
                    if elapsed >= Duration::from_millis(250) {
                        let bps = (sample_bytes as f64 / elapsed.as_secs_f64().max(0.05)) as u64;
                        progress.speed_bps.store(bps, Ordering::Relaxed);
                        sample_at = Instant::now();
                        sample_bytes = 0;
                    }
                }
                Err(e) => {
                    stream_err = Some(format!("{} 下载中断: {}", label, e));
                    break;
                }
            }
        }
        let _ = file.flush();
        drop(file);

        if let Some(err) = stream_err {
            let _ = fs::remove_file(&part);
            last_err = err;
            continue;
        }
        if total_read < 64 * 1024 || (content_len > 0 && total_read != content_len) {
            let _ = fs::remove_file(&part);
            last_err = format!("{} 安装包校验不完整（{} 字节）", label, total_read);
            continue;
        }

        if dest.exists() {
            let _ = fs::remove_file(&dest);
        }
        if fs::rename(&part, &dest).is_err() {
            // 若旧安装向导仍占用同名文件，自动改用带时间戳的独立文件名保存，避免写入失败
            let alt = dir.join(format!("{}-{}", ts_suffix, filename));
            fs::rename(&part, &alt).context("保存安装包文件失败（可能被安全软件拦截或磁盘空间不足）")?;
            dest = alt;
        }
        succeeded = true;
        break;
    }

    if !succeeded {
        let _ = fs::remove_file(&part);
        anyhow::bail!("{}", last_err);
    }

    progress.set_stage(if cfg!(windows) {
        "下载完成，正在静默覆盖安装并自动重启…"
    } else {
        "下载完成，正在打开安装包…"
    });

    #[cfg(windows)]
    {
        if filename.to_ascii_lowercase().ends_with(".exe") {
            use std::os::windows::process::CommandExt;
            let mut cmd = std::process::Command::new(&dest);
            // /S 静默覆盖安装（无向导弹窗），完成后由 NSIS IfSilent 自动重新拉起新版主程序
            cmd.arg("/S");
            if let Some(install_dir) = detect_install_dir_for_overwrite() {
                // NSIS 规范要求 /D= 必须是最后一个参数且路径外不加引号
                cmd.raw_arg(format!("/D={}", install_dir.display()));
            }
            cmd.spawn().context("拉起静默更新安装程序失败")?;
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

    Ok(DownloadOutcome::Completed(dest))
}

/// 判断当前可执行文件目录是否为正式安装目录（排除本地开发 `target/release` 或 `target/debug`）
#[cfg_attr(not(windows), allow(dead_code))]
fn is_dev_build_dir(dir: &std::path::Path) -> bool {
    let s = dir.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    s.ends_with("/target/release") || s.ends_with("/target/debug")
}

#[cfg(windows)]
fn detect_install_dir_for_overwrite() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    if is_dev_build_dir(&dir) {
        None
    } else {
        Some(dir)
    }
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

    #[test]
    fn mirror_candidates_prioritize_mirrors_and_fallback_to_direct() {
        let gh = "https://github.com/THEysh/FRP-Console/releases/download/v2.0.4/FRP-Console-Setup-2.0.4-x64.exe";
        let with_mirror = build_download_candidates(gh, true);
        assert_eq!(with_mirror.len(), GITHUB_MIRRORS.len() + 1);
        assert!(with_mirror[0].1.starts_with("https://gh-proxy.com/"));
        assert_eq!(with_mirror.last().unwrap().1, gh);

        let direct_only = build_download_candidates(gh, false);
        assert_eq!(direct_only.len(), 1);
        assert_eq!(direct_only[0].1, gh);

        // 非 GitHub URL（如雨云国内对象存储）不套 GitHub 镜像前缀
        let rain = "https://cn-sy1.rains3.com/frp-console-releases/releases/setup.exe";
        let rain_list = build_download_candidates(rain, true);
        assert_eq!(rain_list.len(), 1);
        assert_eq!(rain_list[0].1, rain);
    }

    #[test]
    fn download_progress_cancellation_flag_works() {
        let p = DownloadProgress::new();
        assert!(!p.is_cancelled());
        p.cancel();
        assert!(p.is_cancelled());
        assert!(p.stage_text().contains("取消"));
    }

    #[test]
    fn dev_build_dir_detection_protects_target_folder() {
        assert!(is_dev_build_dir(std::path::Path::new(
            r"C:\Users\Administrator\project\FRP-Console-v2\target\release"
        )));
        assert!(is_dev_build_dir(std::path::Path::new(
            r"C:\Users\Administrator\project\FRP-Console-v2\target\debug"
        )));
        assert!(!is_dev_build_dir(std::path::Path::new(
            r"C:\Users\Administrator\AppData\Local\Programs\FRP-Console-v2"
        )));
    }
}
