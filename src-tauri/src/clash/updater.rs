//! Mihomo 内核与 GeoIP / GeoSite / MMDB / ASN 在线更新器（零新增依赖）
//!
//! 安全保障：
//!   - 仅允许 HTTPS 官方 GitHub Releases / jsDelivr 镜像地址；
//!   - 下载设置体积上限（200 MiB），写入临时文件并通过非空/SHA-256（若提供）与 `-v` 校验后才原子替换；
//!   - 任意一步失败均保留现有内核与 Geo 文件，绝不清零或损坏用户环境。

use super::supervisor;
use crate::config::ClashConfig;
use crate::error::{AppError, Result, E8003, E8006};
use crate::paths;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;
/// Geo 数据库最小合法体积：镜像源偶发对缺失文件返回错误页（HTML，远小于此值）
const GEO_MIN_BYTES: u64 = 256 * 1024;
const MIHOMO_LATEST_API: &str = "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest";

#[derive(Serialize, Clone, Debug)]
pub struct GeoAssetItem {
    pub id: String,
    pub file_name: String,
    pub label: String,
    pub exists: bool,
    pub size_bytes: u64,
    pub updated_at: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CoreUpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: u64,
    pub expected_sha256: Option<String>,
    pub message: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct GeoUpdateReport {
    pub ok: bool,
    pub method: String,
    pub updated: Vec<String>,
    pub failed: Vec<String>,
    pub message: String,
    pub assets: Vec<GeoAssetItem>,
}

#[derive(Serialize, Clone, Debug)]
pub struct CoreUpdateResult {
    pub ok: bool,
    pub version: String,
    pub sha256: String,
    pub restarted: bool,
    pub message: String,
}

struct GeoSpec {
    id: &'static str,
    file_name: &'static str,
    label: &'static str,
    urls: &'static [&'static str],
}

const GEO_SPECS: &[GeoSpec] = &[
    GeoSpec {
        id: "geoip_metadb",
        file_name: "geoip.metadb",
        label: "GeoIP MetaDB（IP 分流库）",
        urls: &[
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb",
            "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb",
            "https://gcore.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.metadb",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.metadb",
        ],
    },
    GeoSpec {
        id: "geosite_dat",
        file_name: "geosite.dat",
        label: "GeoSite（域名规则库）",
        urls: &[
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://gcore.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geosite.dat",
        ],
    },
    GeoSpec {
        id: "geoip_dat",
        file_name: "geoip.dat",
        label: "GeoIP Dat（兼容 IP 库）",
        urls: &[
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://gcore.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/geoip.dat",
        ],
    },
    GeoSpec {
        id: "asn_mmdb",
        file_name: "GeoLite2-ASN.mmdb",
        label: "GeoLite2 ASN（自治域库）",
        urls: &[
            "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb",
            "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb",
            "https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb",
            "https://gcore.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb",
            "https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest/GeoLite2-ASN.mmdb",
        ],
    },
];

fn dl_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    let cell = CLIENT.get_or_init(|| {
        Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .redirect(reqwest::redirect::Policy::limited(6))
            .user_agent("SuNet-Updater/1.0")
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建更新下载客户端失败：{e}")))
}

/// 经由本地 Mihomo 代理端口下载（兜底：直连 GitHub / jsDelivr 失败时让内核代为出网）
fn proxy_client(port: u16) -> Result<Client> {
    let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{port}"))
        .map_err(|e| AppError::coded(E8006).with_detail(format!("构建本地代理下载客户端失败：{e}")))?;
    Client::builder()
        .proxy(proxy)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(300))
        .redirect(reqwest::redirect::Policy::limited(6))
        .user_agent("SuNet-Updater/1.0")
        .build()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("构建本地代理下载客户端失败：{e}")))
}

fn host_of(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    rest.split(['/', ':']).next().unwrap_or(rest)
}

fn brief_err(e: &AppError) -> String {
    let s = e.to_string();
    let mut out: String = s.chars().take(96).collect();
    if s.chars().count() > 96 {
        out.push('…');
    }
    out
}

fn api_client() -> Result<&'static Client> {
    static CLIENT: OnceLock<std::result::Result<Client, String>> = OnceLock::new();
    let cell = CLIENT.get_or_init(|| {
        Client::builder()
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent("SuNet-Updater/1.0")
            .build()
            .map_err(|e| e.to_string())
    });
    cell.as_ref()
        .map_err(|e| AppError::internal(format!("构建更新查询客户端失败：{e}")))
}

fn format_mtime(path: &Path) -> Option<String> {
    let mt = std::fs::metadata(path).ok()?.modified().ok()?;
    let dt: chrono::DateTime<chrono::Local> = mt.into();
    Some(dt.format("%Y-%m-%d %H:%M").to_string())
}

/// 列出本地 GeoIP / GeoSite / MMDB / ASN 文件状态（零网络请求）
pub fn geo_assets_status() -> Vec<GeoAssetItem> {
    let dir = paths::clash_dir();
    GEO_SPECS
        .iter()
        .map(|spec| {
            let path = dir.join(spec.file_name);
            let meta = std::fs::metadata(&path).ok();
            GeoAssetItem {
                id: spec.id.into(),
                file_name: spec.file_name.into(),
                label: spec.label.into(),
                exists: meta.as_ref().is_some_and(|m| m.is_file() && m.len() > 0),
                size_bytes: meta.map(|m| m.len()).unwrap_or(0),
                updated_at: format_mtime(&path),
            }
        })
        .collect()
}

fn download_to_file(
    url: &str,
    dest: &Path,
    expected_sha256: Option<&str>,
    client: &Client,
    min_bytes: u64,
) -> Result<u64> {
    if !url.trim().to_ascii_lowercase().starts_with("https://") {
        return Err(AppError::coded(E8006).with_detail("在线更新仅允许 https:// 下载地址"));
    }
    let resp = client
        .get(url)
        .send()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("下载失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(
            AppError::coded(E8006).with_detail(format!("下载返回 HTTP {}", resp.status().as_u16()))
        );
    }
    if let Some(cl) = resp.content_length() {
        if cl > MAX_DOWNLOAD_BYTES {
            return Err(AppError::coded(E8006).with_detail("远程文件体积超过 200 MiB 安全上限"));
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut reader = resp.take(MAX_DOWNLOAD_BYTES + 1);
    let mut file = std::fs::File::create(dest)?;
    let mut buf = [0u8; 32 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| AppError::coded(E8006).with_detail(format!("读取响应失败：{e}")))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_DOWNLOAD_BYTES {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(AppError::coded(E8006).with_detail("下载流超过 200 MiB 安全上限"));
        }
        file.write_all(&buf[..n])?;
    }
    file.flush()?;
    drop(file);
    if total == 0 {
        let _ = std::fs::remove_file(dest);
        return Err(AppError::coded(E8006).with_detail("下载文件内容为空"));
    }
    if total < min_bytes {
        let _ = std::fs::remove_file(dest);
        return Err(AppError::coded(E8006).with_detail(format!(
            "下载内容仅 {total} 字节，低于 {min_bytes} 字节合法下限（疑似错误页）"
        )));
    }
    if let Some(want) = expected_sha256.filter(|s| !s.trim().is_empty()) {
        let got = crate::util::sha256_file_hex(dest)
            .map_err(|e| AppError::coded(E8003).with_detail(format!("校验 SHA-256 失败：{e}")))?;
        if !got.eq_ignore_ascii_case(want.trim()) {
            let _ = std::fs::remove_file(dest);
            return Err(AppError::coded(E8003).with_detail("下载文件 SHA-256 与官方摘要不一致，已丢弃"));
        }
    }
    Ok(total)
}

fn replace_atomic(tmp: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(target_os = "windows")]
    if dst.exists() {
        // Windows 上 rename 无法覆盖已存在目标，先移除旧文件（已有下载好的 tmp）
        let _ = std::fs::remove_file(dst);
    }
    if std::fs::rename(tmp, dst).is_ok() {
        return Ok(());
    }
    // 兜底：目标文件可能被运行中的内核占用导致 rename 失败，退化为就地覆写拷贝
    std::fs::copy(tmp, dst)?;
    let _ = std::fs::remove_file(tmp);
    Ok(())
}

/// 在线更新 GeoIP / GeoSite / MMDB / ASN 数据库（支持仅更新单个 id，为空则更新全部）。
pub fn update_geo_assets(
    target_id: Option<&str>,
    controller_online: bool,
    controller_upgrade: impl FnOnce() -> Result<()>,
    local_proxy: Option<u16>,
) -> GeoUpdateReport {
    // 若用户触发「全部更新」且本机控制器在线，优先尝试 Mihomo 原生 `/upgrade/geo` 热更新（不打断连接）
    if target_id.is_none() && controller_online {
        if controller_upgrade().is_ok() {
            let assets = geo_assets_status();
            let updated: Vec<String> = assets.iter().filter(|a| a.exists).map(|a| a.file_name.clone()).collect();
            return GeoUpdateReport {
                ok: true,
                method: "controller".into(),
                updated,
                failed: Vec::new(),
                message: "已通过 Mihomo 控制器完成 GeoIP / GeoSite 在线热更新".into(),
                assets,
            };
        }
    }

    let dir = paths::clash_dir();
    let mut updated = Vec::new();
    let mut failed = Vec::new();
    let direct = match dl_client() {
        Ok(c) => c,
        Err(e) => {
            let failed: Vec<String> = GEO_SPECS
                .iter()
                .map(|s| format!("{}（{}）", s.file_name, brief_err(&e)))
                .collect();
            let msg = format!("Geo 数据库更新失败：{}", failed.join("；"));
            log::info!(target: "clash", "{msg}");
            return GeoUpdateReport {
                ok: false,
                method: "direct".into(),
                updated: Vec::new(),
                failed,
                message: msg,
                assets: geo_assets_status(),
            };
        }
    };
    let specs: Vec<&GeoSpec> = GEO_SPECS
        .iter()
        .filter(|s| target_id.is_none_or(|id| id == s.id || id == s.file_name))
        .collect();

    for spec in specs {
        let dst = dir.join(spec.file_name);
        let tmp = dir.join(format!(".{}.tmp", spec.file_name));
        let mut errs: Vec<String> = Vec::new();
        let mut ok = false;
        for url in spec.urls {
            match download_to_file(url, &tmp, None, direct, GEO_MIN_BYTES) {
                Ok(_) => match replace_atomic(&tmp, &dst) {
                    Ok(()) => {
                        updated.push(spec.file_name.to_string());
                        ok = true;
                        break;
                    }
                    Err(e) => {
                        errs.push(format!("{} 替换失败：{}", host_of(url), brief_err(&e)));
                        let _ = std::fs::remove_file(&tmp);
                    }
                },
                Err(e) => {
                    errs.push(format!("{}：{}", host_of(url), brief_err(&e)));
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
        if !ok {
            // 直连全部失败时兜底：经由本机运行中的 Mihomo 代理端口出网重试
            if let Some(port) = local_proxy {
                if let Ok(via) = proxy_client(port) {
                    for url in spec.urls {
                        match download_to_file(url, &tmp, None, &via, GEO_MIN_BYTES) {
                            Ok(_) => match replace_atomic(&tmp, &dst) {
                                Ok(()) => {
                                    updated.push(spec.file_name.to_string());
                                    ok = true;
                                    break;
                                }
                                Err(e) => {
                                    errs.push(format!("经本地代理替换失败：{}", brief_err(&e)));
                                    let _ = std::fs::remove_file(&tmp);
                                }
                            },
                            Err(e) => {
                                errs.push(format!("经本地代理 {}：{}", host_of(url), brief_err(&e)));
                                let _ = std::fs::remove_file(&tmp);
                            }
                        }
                    }
                }
            }
        }
        if !ok {
            failed.push(format!("{}（{}）", spec.file_name, errs.join("；")));
        }
    }

    let ok = !updated.is_empty() && failed.is_empty();
    let msg = if ok {
        format!("已更新 {} 个 Geo 数据库：{}", updated.len(), updated.join("、"))
    } else if !updated.is_empty() {
        format!(
            "部分更新成功（{}），失败：{}",
            updated.join("、"),
            failed.join("；")
        )
    } else {
        format!("Geo 数据库更新失败：{}", failed.join("；"))
    };
    log::info!(target: "clash", "{msg}");
    GeoUpdateReport {
        ok,
        method: "direct".into(),
        updated,
        failed,
        message: msg,
        assets: geo_assets_status(),
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize, Clone)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// 从 `Mihomo Meta v1.19.36` 或 `v1.19.36` 提取纯净语义版本号数组
pub fn extract_semver_tuple(raw: &str) -> Option<(u32, u32, u32)> {
    let re_like = raw
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
        .find_map(|tok| {
            let s = tok.trim_start_matches(['v', 'V']);
            let mut parts = s.split('.');
            let maj = parts.next()?.parse::<u32>().ok()?;
            let min = parts.next()?.parse::<u32>().ok()?;
            let pat = parts.next()?.parse::<u32>().ok()?;
            Some((maj, min, pat))
        });
    re_like
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (extract_semver_tuple(current), extract_semver_tuple(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => !latest.trim().is_empty() && current.trim() != latest.trim(),
    }
}

fn pick_mihomo_asset<'a>(assets: &'a [GhAsset], os: &str, arch: &str, tag: &str) -> Option<&'a GhAsset> {
    let ver = tag.trim_start_matches(['v', 'V']);
    let candidates: Vec<String> = match (os, arch) {
        ("windows", "x86_64") => vec![
            format!("mihomo-windows-amd64-compatible-v{ver}.zip"),
            format!("mihomo-windows-amd64-v{ver}.zip"),
        ],
        ("windows", "aarch64") => vec![format!("mihomo-windows-arm64-v{ver}.zip")],
        ("macos", "aarch64") => vec![format!("mihomo-darwin-arm64-v{ver}.gz")],
        ("macos", "x86_64") => vec![
            format!("mihomo-darwin-amd64-compatible-v{ver}.gz"),
            format!("mihomo-darwin-amd64-v{ver}.gz"),
        ],
        _ => Vec::new(),
    };
    for want in &candidates {
        if let Some(hit) = assets.iter().find(|a| a.name.eq_ignore_ascii_case(want)) {
            return Some(hit);
        }
    }
    None
}

fn strip_sha256_prefix(digest: Option<&str>) -> Option<String> {
    let d = digest?.trim();
    let hex = d
        .strip_prefix("sha256:")
        .or_else(|| d.strip_prefix("SHA256:"))
        .unwrap_or(d);
    (hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// 查询 MetaCubeX/mihomo 最新版本并与本地内置/托管内核版本对比
pub fn check_core_update(cfg: &ClashConfig) -> Result<CoreUpdateCheck> {
    let st = supervisor::status(cfg);
    let current = st.version;
    let resp = api_client()?
        .get(MIHOMO_LATEST_API)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("查询最新版本失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(
            AppError::coded(E8006).with_detail(format!("GitHub API 返回 HTTP {}", resp.status().as_u16()))
        );
    }
    let body = resp
        .text()
        .map_err(|e| AppError::coded(E8006).with_detail(format!("读取版本响应失败：{e}")))?;
    let rel: GhRelease = serde_json::from_str(&body)
        .map_err(|e| AppError::coded(E8006).with_detail(format!("解析版本信息失败：{e}")))?;
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let asset = pick_mihomo_asset(&rel.assets, os, arch, &rel.tag_name).ok_or_else(|| {
        AppError::coded(E8006).with_detail(format!("未在 {} 中找到适配 {os}/{arch} 的发行包", rel.tag_name))
    })?;
    let has_update = is_newer_version(&current, &rel.tag_name);
    let message = if has_update {
        format!("发现新版本 {}（当前 {}）", rel.tag_name, if current.is_empty() { "未知" } else { &current })
    } else {
        format!("当前已是最新版本（{}）", rel.tag_name)
    };
    Ok(CoreUpdateCheck {
        current_version: current,
        latest_version: rel.tag_name,
        has_update,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        expected_sha256: strip_sha256_prefix(asset.digest.as_deref()),
        message,
    })
}

fn extract_mihomo_archive(archive: &Path, out_dir: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(out_dir)?;
    let name_lower = archive
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name_lower.ends_with(".zip") {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            let script = format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                archive.to_string_lossy().replace('\'', "''"),
                out_dir.to_string_lossy().replace('\'', "''")
            );
            let out = Command::new("powershell")
                .args(["-NoProfile", "-NonInteractive", "-Command", &script])
                .stdin(Stdio::null())
                .creation_flags(0x0800_0000)
                .output()
                .map_err(|e| AppError::coded(E8003).with_detail(format!("解压 zip 失败：{e}")))?;
            if !out.status.success() {
                return Err(AppError::coded(E8003).with_detail("PowerShell Expand-Archive 解压失败"));
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let unzip_bin = if cfg!(target_os = "macos") {
                "/usr/bin/unzip"
            } else {
                "unzip"
            };
            let out = Command::new(unzip_bin)
                .args(["-o"])
                .arg(archive)
                .arg("-d")
                .arg(out_dir)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| AppError::coded(E8003).with_detail(format!("解压 zip 失败：{e}")))?;
            if !out.status.success() {
                return Err(AppError::coded(E8003).with_detail("unzip 解压失败"));
            }
        }
        for entry in std::fs::read_dir(out_dir)? {
            let entry = entry?;
            let p = entry.path();
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
            if p.is_file() && fname.starts_with("mihomo") && (fname.ends_with(".exe") || !cfg!(target_os = "windows")) {
                return Ok(p);
            }
        }
        return Err(AppError::coded(E8003).with_detail("压缩包内未找到 mihomo 可执行文件"));
    }

    if name_lower.ends_with(".gz") {
        let out_bin = out_dir.join(if cfg!(target_os = "windows") { "mihomo.exe" } else { "mihomo" });
        let out_file = std::fs::File::create(&out_bin)?;
        let gzip_bin = if cfg!(target_os = "macos") {
            "/usr/bin/gzip"
        } else {
            "gzip"
        };
        let out = Command::new(gzip_bin)
            .args(["-dc"])
            .arg(archive)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out_file))
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| AppError::coded(E8003).with_detail(format!("解压 gz 失败：{e}")))?;
        if !out.status.success() {
            return Err(AppError::coded(E8003).with_detail("gzip 解压失败"));
        }
        return Ok(out_bin);
    }

    Err(AppError::coded(E8003).with_detail(format!("暂不支持的发行包格式：{name_lower}")))
}

/// 在线下载并安装最新 Mihomo 内核至托管目录（校验 SHA-256 与 `-v` 可执行性；失败绝不破坏旧内核）
pub fn download_and_install_core(
    check: &CoreUpdateCheck,
    local_proxy: Option<u16>,
) -> Result<(String, String, String)> {
    let stage = paths::clash_core_dir().join(format!(".update-{}", &uuid::Uuid::new_v4().to_string()[..8]));
    std::fs::create_dir_all(&stage)?;
    let archive = stage.join(&check.asset_name);
    let res = (|| {
        if let Err(e) = download_to_file(
            &check.download_url,
            &archive,
            check.expected_sha256.as_deref(),
            dl_client()?,
            1,
        ) {
            // 直连 GitHub Releases 失败时兜底：经由本机 Mihomo 代理端口出网重试
            let via = local_proxy
                .and_then(|p| proxy_client(p).ok())
                .ok_or(e)?;
            download_to_file(
                &check.download_url,
                &archive,
                check.expected_sha256.as_deref(),
                &via,
                1,
            )?;
        }
        let extracted = extract_mihomo_archive(&archive, &stage.join("extract"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&extracted, std::fs::Permissions::from_mode(0o755));
        }
        // 在替换前先执行一次 `-v` 确保不是损坏文件
        let mut cmd = Command::new(&extracted);
        cmd.arg("-v").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let ver_out = cmd
            .output()
            .map_err(|e| AppError::coded(E8003).with_detail(format!("新内核无法执行：{e}")))?;
        if !ver_out.status.success() {
            return Err(AppError::coded(E8003).with_detail("新内核 -v 自检失败，已取消替换"));
        }
        let ver_line = String::from_utf8_lossy(&ver_out.stdout)
            .lines()
            .next()
            .unwrap_or(&check.latest_version)
            .trim()
            .to_string();
        let sha = crate::util::sha256_file_hex(&extracted)
            .map_err(|e| AppError::coded(E8003).with_detail(format!("计算新内核 SHA-256 失败：{e}")))?;
        Ok((extracted, sha, ver_line))
    })();

    match res {
        Ok((extracted, sha, ver_line)) => {
            let dst = supervisor::managed_binary_path();
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let tmp_dst = dst.with_file_name(format!(
                ".mihomo.new-{}",
                &uuid::Uuid::new_v4().to_string()[..8]
            ));
            // 先拷到目标同目录的新文件再原子 rename：
            // macOS arm64 上原地覆盖已执行过的 Mach-O 会使内核签名页缓存失效，触发 SIGKILL；
            // 用新 inode 原子替换可彻底规避该问题。
            if let Err(e) = std::fs::copy(&extracted, &tmp_dst) {
                let _ = std::fs::remove_file(&tmp_dst);
                let _ = std::fs::remove_dir_all(&stage);
                return Err(AppError::coded(E8003).with_detail(format!("准备新内核文件失败：{e}")));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Err(e) =
                    std::fs::set_permissions(&tmp_dst, std::fs::Permissions::from_mode(0o755))
                {
                    let _ = std::fs::remove_file(&tmp_dst);
                    let _ = std::fs::remove_dir_all(&stage);
                    return Err(AppError::coded(E8003)
                        .with_detail(format!("设置新内核执行权限失败：{e}")));
                }
            }
            supervisor::stop();
            if let Err(e) = replace_atomic(&tmp_dst, &dst) {
                let _ = std::fs::remove_file(&tmp_dst);
                let _ = std::fs::remove_dir_all(&stage);
                return Err(AppError::coded(E8003).with_detail(format!("替换内核文件失败：{e}")));
            }
            let _ = std::fs::remove_dir_all(&stage);
            Ok((dst.to_string_lossy().to_string(), sha, ver_line))
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_compare_handles_mihomo_banner_and_tags() {
        assert_eq!(extract_semver_tuple("Mihomo Meta v1.19.36 windows amd64"), Some((1, 19, 36)));
        assert_eq!(extract_semver_tuple("v1.20.0"), Some((1, 20, 0)));
        assert!(is_newer_version("Mihomo Meta v1.19.36", "v1.19.37"));
        assert!(is_newer_version("v1.19.36", "v1.20.0"));
        assert!(!is_newer_version("Mihomo Meta v1.19.36", "v1.19.36"));
        assert!(!is_newer_version("v1.20.0", "v1.19.36"));
    }

    #[test]
    fn geo_specs_use_multi_source_https_and_host_of_works() {
        for spec in GEO_SPECS {
            assert!(spec.urls.len() >= 5, "{} 应有至少 5 个下载源", spec.file_name);
            for u in spec.urls {
                assert!(u.starts_with("https://"), "{} 非法地址 {u}", spec.file_name);
            }
        }
        assert_eq!(
            host_of("https://fastly.jsdelivr.net/gh/x/y@release/f"),
            "fastly.jsdelivr.net"
        );
        assert_eq!(
            host_of("https://github.com/a/b/releases/download/latest/f"),
            "github.com"
        );
        assert!(GEO_MIN_BYTES > 100 * 1024);
    }

    #[test]
    fn picks_compatible_asset_for_windows_and_macos() {
        let assets = vec![
            GhAsset { name: "mihomo-windows-amd64-compatible-v1.20.0.zip".into(), browser_download_url: "https://example.com/w.zip".into(), size: 1, digest: Some("sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()) },
            GhAsset { name: "mihomo-darwin-arm64-v1.20.0.gz".into(), browser_download_url: "https://example.com/m.gz".into(), size: 1, digest: None },
        ];
        assert_eq!(pick_mihomo_asset(&assets, "windows", "x86_64", "v1.20.0").unwrap().name, "mihomo-windows-amd64-compatible-v1.20.0.zip");
        assert_eq!(pick_mihomo_asset(&assets, "macos", "aarch64", "v1.20.0").unwrap().name, "mihomo-darwin-arm64-v1.20.0.gz");
        assert_eq!(strip_sha256_prefix(assets[0].digest.as_deref()).unwrap().len(), 64);
    }

    #[cfg(unix)]
    #[test]
    fn replace_atomic_creates_fresh_inode_on_unix() {
        use std::os::unix::fs::MetadataExt;
        let dir = std::env::temp_dir().join(format!("sunet-upd-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("mihomo");
        let tmp = dir.join(".mihomo.new");
        std::fs::write(&dst, b"old").unwrap();
        let old_ino = std::fs::metadata(&dst).unwrap().ino();
        std::fs::write(&tmp, b"new").unwrap();
        replace_atomic(&tmp, &dst).unwrap();
        let new_ino = std::fs::metadata(&dst).unwrap().ino();
        assert_ne!(old_ino, new_ino);
        assert_eq!(std::fs::read(&dst).unwrap(), b"new");
        assert!(!tmp.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
