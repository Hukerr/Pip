//! Pure-WinHTTP GitHub Releases Auto-Update & Manual-Update Engine for SwiftPin (`Hukerr/SwiftPin`).
//!
//! Architecture & Safety Guarantees:
//! - **Zero Idle RAM**: Never spawns threads, holds static buffers, or loads `winhttp.dll` at
//!   dormant startup or during `--bench-idle`. Every WinHTTP handle is opened strictly on demand
//!   inside a short-lived check/download call and closed deterministically via RAII `Drop`.
//! - **Zero Extra Dependencies**: Uses delay-loaded Windows `winhttp.dll` + pure-Rust streaming
//!   FIPS 180-4 SHA-256 (`0` large heap allocations while hashing 12+ MB `.exe` payloads).
//! - **Zero-Black-Window Atomic Self-Replacement**: Renames the running `swiftpin.exe` to
//!   `swiftpin.exe.old`, moves/copies the verified staged `.exe` into place (with automatic
//!   rollback on any I/O or spawn failure), and launches the updated binary directly with
//!   `--updated-from <pid> --cleanup-old <path> --updated-version <ver>`.

use crate::ui_contract::{ReleaseInfo, UpdateCheckOutcome, UpdateDownloadEvent};
use core_types::config::{ProxyConfig, ReleaseChannel};
use serde::Deserialize;
use std::cmp::Ordering as CmpOrdering;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NAMED_PROXY,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE,
    WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DECOMPRESSION,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};

/// Official GitHub repository (`owner/repo`) for SwiftPin releases.
pub const GITHUB_REPO: &str = "Hukerr/SwiftPin";
/// Official GitHub REST API base URL.
pub const GITHUB_API_BASE: &str = "https://api.github.com";
/// Official GitHub Releases web page URL (used for manual fallback link).
pub const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/Hukerr/SwiftPin/releases";
/// Minimum expected size of a real compiled Windows x64 `swiftpin.exe` binary (1 MiB).
pub const DEFAULT_MIN_EXE_BYTES: u64 = 1024 * 1024;
/// Streaming read chunk size (64 KiB).
const DOWNLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// Returns the compiled Cargo workspace version of SwiftPin (e.g. `"0.3.1"`).
pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Returns the default staging directory for downloaded updates (`%LOCALAPPDATA%\SwiftPin\updates`).
pub fn default_updates_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("SwiftPin").join("updates")
}

/// Strip leading `'v'` / `'V'` and whitespace from a version/tag string.
pub fn normalize_version_str(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    stripped.trim().to_string()
}

// ============================================================================
// 1. SemVer 2.0.0 Parser & Comparator
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrereleaseIdent {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PrereleaseIdent {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            // SemVer 2.0.0 §11.4.3: numeric identifiers always have lower precedence than non-numeric.
            (Self::Numeric(_), Self::AlphaNum(_)) => CmpOrdering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => CmpOrdering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrereleaseIdent {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PrereleaseIdent>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        let core_cmp = (self.major, self.minor, self.patch).cmp(&(
            other.major,
            other.minor,
            other.patch,
        ));
        if core_cmp != CmpOrdering::Equal {
            return core_cmp;
        }
        match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
            (true, true) => CmpOrdering::Equal,
            // Stable release has higher precedence than prerelease of same core version.
            (true, false) => CmpOrdering::Greater,
            (false, true) => CmpOrdering::Less,
            (false, false) => {
                for (a, b) in self.prerelease.iter().zip(other.prerelease.iter()) {
                    let c = a.cmp(b);
                    if c != CmpOrdering::Equal {
                        return c;
                    }
                }
                self.prerelease.len().cmp(&other.prerelease.len())
            }
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

/// Parse a SemVer string such as `"v0.3.1"`, `"0.3.2"`, `"v0.4.0-beta.1"`, or `"1.2.3-rc.2+build"`.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let cleaned = normalize_version_str(raw);
    if cleaned.is_empty() {
        return None;
    }
    // Strip optional `+build` metadata (ignored for precedence per SemVer 2.0.0 §10).
    let without_build = cleaned.split('+').next().unwrap_or(&cleaned);
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };

    let parts: Vec<&str> = core_str.split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let parse_num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let major = parse_num(parts[0])?;
    let minor = parse_num(parts[1])?;
    let patch = if parts.len() == 3 {
        parse_num(parts[2])?
    } else {
        0
    };

    let mut prerelease = Vec::new();
    if let Some(pre) = pre_str {
        if pre.is_empty() {
            return None;
        }
        for ident in pre.split('.') {
            if ident.is_empty() {
                return None;
            }
            if ident.bytes().all(|b| b.is_ascii_digit()) {
                let n = ident.parse::<u64>().ok()?;
                prerelease.push(PrereleaseIdent::Numeric(n));
            } else {
                prerelease.push(PrereleaseIdent::AlphaNum(ident.to_string()));
            }
        }
    }

    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

/// Returns `true` iff `candidate` parses as a strictly newer SemVer than `current`.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(cand), Some(cur)) => cand > cur,
        _ => false,
    }
}

/// Returns `true` iff `candidate` matches the user's persisted `skipped_version`.
pub fn is_version_skipped(candidate: &str, skipped: Option<&str>) -> bool {
    let Some(skip_raw) = skipped.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    match (parse_semver(candidate), parse_semver(skip_raw)) {
        (Some(a), Some(b)) => a == b,
        _ => normalize_version_str(candidate).eq_ignore_ascii_case(&normalize_version_str(skip_raw)),
    }
}

// ============================================================================
// 2. Pure-Rust Streaming FIPS 180-4 SHA-256 (Zero Heap Allocations!)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
    0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
    0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
    0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
    0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

/// Streaming FIPS 180-4 SHA-256 hasher using fixed stack state (~128 bytes).
#[derive(Debug, Clone)]
pub struct Sha256Hasher {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Default for Sha256Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);

        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress_block(&block);
                self.buf_len = 0;
            }
        }

        let mut chunks = data.chunks_exact(64);
        for chunk in &mut chunks {
            let block: &[u8; 64] = chunk.try_into().expect("64-byte block");
            self.compress_block(block);
        }

        let rem = chunks.remainder();
        if !rem.is_empty() {
            self.buf[..rem.len()].copy_from_slice(rem);
            self.buf_len = rem.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;

        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress_block(&block);
            self.buf_len = 0;
        }

        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress_block(&block);

        let mut out = [0u8; 32];
        for (i, word) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress_block(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(hh);
    }
}

/// Compute raw 32-byte FIPS 180-4 SHA-256 digest of `data`.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Format a byte slice as lowercase hexadecimal.
pub fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Compute lowercase 64-char hex SHA-256 digest of an in-memory byte slice.
pub fn sha256_hex(data: &[u8]) -> String {
    encode_hex_lower(&sha256_bytes(data))
}

/// Stream a file in 64 KiB chunks and return its lowercase 64-char hex SHA-256 digest.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("无法打开待校验文件：{e}"))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; DOWNLOAD_CHUNK_BYTES];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取待校验文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(encode_hex_lower(&hasher.finalize()))
}

// ============================================================================
// 3. GitHub Releases API Fetcher (Pure WinHTTP, Delay-Loaded, Zero Idle RAM)
// ============================================================================

#[derive(Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

/// Query GitHub Releases for a newer version compared to the currently compiled `CARGO_PKG_VERSION`.
///
/// - `ReleaseChannel::Stable` queries `/repos/Hukerr/SwiftPin/releases/latest`.
/// - `ReleaseChannel::Beta` queries `/repos/Hukerr/SwiftPin/releases?per_page=10` and picks the
///   highest SemVer non-draft release (including prereleases).
/// - `api_base_override` overrides `https://api.github.com` for local loopback tests.
pub fn check_github_release(
    channel: ReleaseChannel,
    proxy: &ProxyConfig,
    api_base_override: Option<&str>,
) -> UpdateCheckOutcome {
    check_github_release_for_version(current_app_version(), channel, proxy, api_base_override)
}

/// Same as [`check_github_release`], allowing an explicit `current_version` for deterministic tests.
pub fn check_github_release_for_version(
    current_version: &str,
    channel: ReleaseChannel,
    proxy: &ProxyConfig,
    api_base_override: Option<&str>,
) -> UpdateCheckOutcome {
    let base = api_base_override
        .unwrap_or(GITHUB_API_BASE)
        .trim_end_matches('/');
    let url = match channel {
        ReleaseChannel::Stable => format!("{base}/repos/{GITHUB_REPO}/releases/latest"),
        ReleaseChannel::Beta => format!("{base}/repos/{GITHUB_REPO}/releases?per_page=10"),
    };

    let headers = [
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];

    let (status, body) = match winhttp_get_bytes(&url, &headers, proxy, 4_000, 8_000) {
        Ok(res) => res,
        Err(msg) => return UpdateCheckOutcome::Failed(msg),
    };

    if status == 403 {
        let lower = String::from_utf8_lossy(&body).to_ascii_lowercase();
        if lower.contains("rate limit") {
            return UpdateCheckOutcome::Failed(
                "GitHub API 请求频率受限，请稍后重试或前往 GitHub 手动下载".into(),
            );
        }
        return UpdateCheckOutcome::Failed("访问 GitHub Releases 被拒绝（HTTP 403）".into());
    }
    if status == 404 {
        return UpdateCheckOutcome::Failed("暂未在 GitHub 找到已发布的版本（HTTP 404）".into());
    }
    if !(200..300).contains(&status) {
        return UpdateCheckOutcome::Failed(format!("检查更新失败：GitHub 返回 HTTP {status}"));
    }

    let best = match channel {
        ReleaseChannel::Stable => {
            let release: GhRelease = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(e) => {
                    return UpdateCheckOutcome::Failed(format!("解析 GitHub 版本信息失败：{e}"));
                }
            };
            if release.draft || release.prerelease {
                return UpdateCheckOutcome::UpToDate {
                    current_version: normalize_version_str(current_version),
                };
            }
            convert_gh_release(release)
        }
        ReleaseChannel::Beta => {
            let releases: Vec<GhRelease> = match serde_json::from_slice(&body) {
                Ok(r) => r,
                Err(e) => {
                    return UpdateCheckOutcome::Failed(format!("解析 GitHub 版本列表失败：{e}"));
                }
            };
            releases
                .into_iter()
                .filter(|r| !r.draft)
                .filter_map(|r| {
                    let sv = parse_semver(&r.tag_name)?;
                    let info = convert_gh_release(r)?;
                    Some((sv, info))
                })
                .max_by(|(a, _), (b, _)| a.cmp(b))
                .map(|(_, info)| info)
        }
    };

    let Some(release_info) = best else {
        return UpdateCheckOutcome::Failed(
            "未在 GitHub Release 中找到 Windows x64 (.exe) 安装包".into(),
        );
    };

    if is_newer_version(&release_info.version, current_version) {
        UpdateCheckOutcome::Available(release_info)
    } else {
        UpdateCheckOutcome::UpToDate {
            current_version: normalize_version_str(current_version),
        }
    }
}

fn convert_gh_release(gh: GhRelease) -> Option<ReleaseInfo> {
    let asset = select_windows_exe_asset(&gh.assets)?;
    let notes = gh.body.unwrap_or_default();
    let expected_sha256 = extract_expected_sha256(asset, &notes);
    let version = normalize_version_str(&gh.tag_name);
    if version.is_empty() || asset.browser_download_url.trim().is_empty() {
        return None;
    }
    let title = gh
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("SwiftPin {}", gh.tag_name));
    let html_url = if gh.html_url.trim().is_empty() {
        GITHUB_RELEASES_PAGE_URL.to_string()
    } else {
        gh.html_url
    };
    Some(ReleaseInfo {
        version,
        tag_name: gh.tag_name,
        title,
        notes,
        html_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        expected_sha256,
        asset_size_bytes: asset.size,
        is_prerelease: gh.prerelease,
    })
}

fn select_windows_exe_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    // Priority 1: canonical release binary name `swiftpin-windows-x64.exe`
    if let Some(a) = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("swiftpin-windows-x64.exe"))
    {
        return Some(a);
    }
    // Priority 2: plain `swiftpin.exe`
    if let Some(a) = assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("swiftpin.exe"))
    {
        return Some(a);
    }
    // Priority 3: any Windows x64/amd64 `.exe`
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".exe")
            && (lower.contains("x64") || lower.contains("amd64") || lower.contains("win64"))
    }) {
        return Some(a);
    }
    // Priority 4: any `.exe` that isn't explicitly arm64 / x86
    if let Some(a) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".exe") && !lower.contains("arm64") && !lower.contains("x86")
    }) {
        return Some(a);
    }
    // Priority 5: any `.exe`
    assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
}

fn normalize_sha256_digest(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .or_else(|| trimmed.strip_prefix("sha-256:"))
        .or_else(|| trimmed.strip_prefix("SHA-256:"))
        .unwrap_or(trimmed)
        .trim();
    if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

fn find_hex64_token(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_hexdigit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start == 64 {
                return Some(text[start..i].to_ascii_lowercase());
            }
        } else {
            i += 1;
        }
    }
    None
}

fn extract_expected_sha256(asset: &GhAsset, notes: &str) -> Option<String> {
    // 1. Prefer GitHub's native release asset `"digest": "sha256:..."` field.
    if let Some(ref digest) = asset.digest {
        if let Some(hex) = normalize_sha256_digest(digest) {
            return Some(hex);
        }
    }
    let asset_lower = asset.name.to_ascii_lowercase();
    // 2. Look for a line in release notes explicitly mentioning this asset name + 64-char hex.
    for line in notes.lines() {
        let lower = line.to_ascii_lowercase();
        if !asset_lower.is_empty() && lower.contains(&asset_lower) {
            if let Some(hex) = find_hex64_token(line) {
                return Some(hex);
            }
        }
    }
    // 3. Look for a line mentioning `SHA-256` / `SHA256` with a 64-char hex digest.
    for line in notes.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.contains("sha-256") || lower.contains("sha256") {
            if let Some(hex) = find_hex64_token(line) {
                return Some(hex);
            }
        }
    }
    None
}

// ============================================================================
// 4. Streaming Downloader & PE + SHA-256 Verifier
// ============================================================================

fn sanitize_tag_for_filename(tag: &str) -> String {
    let cleaned: String = tag
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "latest".into()
    } else {
        cleaned
    }
}

fn verify_staged_binary(
    path: &Path,
    expected_sha256: Option<&str>,
    min_size_bytes: u64,
) -> Result<(), String> {
    let meta = fs::metadata(path).map_err(|e| format!("读取下载文件信息失败：{e}"))?;
    if meta.len() < min_size_bytes {
        return Err(format!(
            "校验失败：文件大小异常（{} 字节，低于最小要求 {} 字节）",
            meta.len(),
            min_size_bytes
        ));
    }
    let mut f = File::open(path).map_err(|e| format!("无法打开下载文件校验文件头：{e}"))?;
    let mut magic = [0u8; 2];
    f.read_exact(&mut magic)
        .map_err(|e| format!("读取可执行文件头失败：{e}"))?;
    drop(f);
    if &magic != b"MZ" {
        return Err("校验失败：下载文件不是有效的 Windows 可执行程序（MZ 头校验失败）".into());
    }
    if let Some(expected) = expected_sha256.and_then(normalize_sha256_digest) {
        let actual = sha256_file(path)?;
        if !actual.eq_ignore_ascii_case(&expected) {
            return Err("校验失败：文件 SHA-256 不匹配，已中止更新".into());
        }
    }
    Ok(())
}

/// Download `release.download_url` into `dest_dir/swiftpin-<tag>.exe.part`, verify PE `"MZ"` header,
/// minimum binary size (`DEFAULT_MIN_EXE_BYTES` = 1 MiB), and exact SHA-256 digest (when present),
/// then rename `.part` -> `.exe` and return the staged path.
pub fn download_and_verify_release<F>(
    release: &ReleaseInfo,
    dest_dir: &Path,
    proxy: &ProxyConfig,
    cancel: &AtomicBool,
    on_event: F,
) -> Result<PathBuf, String>
where
    F: FnMut(UpdateDownloadEvent),
{
    download_and_verify_release_with_min_size(
        release,
        dest_dir,
        proxy,
        cancel,
        DEFAULT_MIN_EXE_BYTES,
        on_event,
    )
}

/// Same as [`download_and_verify_release`], allowing a custom `min_size_bytes` for unit tests.
pub fn download_and_verify_release_with_min_size<F>(
    release: &ReleaseInfo,
    dest_dir: &Path,
    proxy: &ProxyConfig,
    cancel: &AtomicBool,
    min_size_bytes: u64,
    mut on_event: F,
) -> Result<PathBuf, String>
where
    F: FnMut(UpdateDownloadEvent),
{
    let fail = |msg: String, cb: &mut F| -> Result<PathBuf, String> {
        cb(UpdateDownloadEvent::Failed(msg.clone()));
        Err(msg)
    };

    if cancel.load(Ordering::Acquire) {
        return fail("已取消下载".into(), &mut on_event);
    }

    if let Err(e) = fs::create_dir_all(dest_dir) {
        return fail(format!("创建更新缓存目录失败：{e}"), &mut on_event);
    }

    let safe_tag = sanitize_tag_for_filename(&release.tag_name);
    let part_path = dest_dir.join(format!("swiftpin-{safe_tag}.exe.part"));
    let final_path = dest_dir.join(format!("swiftpin-{safe_tag}.exe"));

    // Fast path: if an already-staged binary exists AND matches the expected SHA-256, reuse it!
    if final_path.exists() && release.expected_sha256.is_some() {
        on_event(UpdateDownloadEvent::Verifying);
        if verify_staged_binary(&final_path, release.expected_sha256.as_deref(), min_size_bytes)
            .is_ok()
        {
            on_event(UpdateDownloadEvent::ReadyToInstall {
                staged_path: final_path.clone(),
                release: release.clone(),
            });
            return Ok(final_path);
        }
        let _ = fs::remove_file(&final_path);
    }

    if part_path.exists() {
        let _ = fs::remove_file(&part_path);
    }

    let download_res = winhttp_download_to_file(
        &release.download_url,
        &part_path,
        release.asset_size_bytes,
        proxy,
        cancel,
        |downloaded, total| {
            on_event(UpdateDownloadEvent::Progress { downloaded, total });
        },
    );

    if let Err(err) = download_res {
        let _ = fs::remove_file(&part_path);
        return fail(err, &mut on_event);
    }

    if cancel.load(Ordering::Acquire) {
        let _ = fs::remove_file(&part_path);
        return fail("已取消下载".into(), &mut on_event);
    }

    on_event(UpdateDownloadEvent::Verifying);
    if let Err(err) = verify_staged_binary(
        &part_path,
        release.expected_sha256.as_deref(),
        min_size_bytes,
    ) {
        let _ = fs::remove_file(&part_path);
        return fail(err, &mut on_event);
    }

    if final_path.exists() {
        let _ = fs::remove_file(&final_path);
    }
    if let Err(e) = fs::rename(&part_path, &final_path) {
        let _ = fs::remove_file(&part_path);
        return fail(format!("重命名暂存安装包失败：{e}"), &mut on_event);
    }

    on_event(UpdateDownloadEvent::ReadyToInstall {
        staged_path: final_path.clone(),
        release: release.clone(),
    });
    Ok(final_path)
}

// ============================================================================
// 5. Zero-Black-Window Atomic Self-Replacement & Post-Update Cleanup
// ============================================================================

/// Compute the backup path (`swiftpin.exe` -> `swiftpin.exe.old`) for an executable.
pub fn backup_path_for_exe(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

/// Atomically swap `current_exe` with `staged_path` using Windows' in-place rename semantics:
/// 1. Rename `current_exe` -> `current_exe.old` (Windows permits renaming a running `.exe`!).
/// 2. Move (or cross-drive copy + remove) `staged_path` -> `current_exe`.
/// 3. If step 2 fails for any reason, immediately roll back `backup_exe` -> `current_exe`.
pub fn swap_executable_files(current_exe: &Path, staged_path: &Path) -> Result<PathBuf, String> {
    if !current_exe.exists() {
        return Err(format!(
            "当前程序路径不存在：{}",
            current_exe.display()
        ));
    }
    if !staged_path.exists() {
        return Err(format!(
            "待安装更新文件不存在：{}",
            staged_path.display()
        ));
    }
    // Sanity check PE header before touching the live executable.
    {
        let mut f = File::open(staged_path)
            .map_err(|e| format!("无法打开更新文件：{} ({e})", staged_path.display()))?;
        let mut magic = [0u8; 2];
        f.read_exact(&mut magic)
            .map_err(|e| format!("读取更新文件头失败：{e}"))?;
        if &magic != b"MZ" {
            return Err("更新文件不是有效的 Windows 可执行文件（缺少 MZ 头）".into());
        }
    }

    let mut backup_exe = backup_path_for_exe(current_exe);
    if backup_exe.exists() && fs::remove_file(&backup_exe).is_err() {
        let mut alt = backup_exe.as_os_str().to_os_string();
        alt.push(format!(".{}", std::process::id()));
        backup_exe = PathBuf::from(alt);
        let _ = fs::remove_file(&backup_exe);
    }

    fs::rename(current_exe, &backup_exe).map_err(|e| {
        format!(
            "无法备份当前程序文件（请检查程序目录写入权限）：{e}"
        )
    })?;

    // Prefer same-volume atomic rename; gracefully fall back to copy + delete across drives.
    let place_res = match fs::rename(staged_path, current_exe) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(staged_path, current_exe).map(|_| {
            let _ = fs::remove_file(staged_path);
        }),
    };

    if let Err(e) = place_res {
        // Immediate rollback so the user's installation is never left broken!
        if current_exe.exists() {
            let _ = fs::remove_file(current_exe);
        }
        let rollback = fs::rename(&backup_exe, current_exe);
        return match rollback {
            Ok(()) => Err(format!("替换新版本程序失败，已自动回滚旧版本：{e}")),
            Err(re) => Err(format!(
                "替换新版本程序失败（{e}），且回滚旧版本失败（{re}）"
            )),
        };
    }

    Ok(backup_exe)
}

/// Atomically replace the running `swiftpin.exe` with `staged_path` and spawn the new version
/// directly without any `cmd.exe` / PowerShell console flash.
///
/// The caller should exit gracefully (`PostQuitMessage(0)`) immediately after `Ok(())` returns.
pub fn apply_staged_update_and_restart(
    staged_path: &Path,
    release: &ReleaseInfo,
) -> Result<(), String> {
    let current_exe =
        std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
    let backup_exe = swap_executable_files(&current_exe, staged_path)?;

    let pid_str = std::process::id().to_string();
    let backup_str = backup_exe.to_string_lossy().into_owned();
    let version_str = normalize_version_str(&release.version);

    match Command::new(&current_exe)
        .args([
            "--updated-from",
            &pid_str,
            "--cleanup-old",
            &backup_str,
            "--updated-version",
            &version_str,
        ])
        .spawn()
    {
        Ok(_child) => Ok(()),
        Err(spawn_err) => {
            // Rollback if launching the new binary fails!
            let _ = fs::remove_file(&current_exe);
            let _ = fs::rename(&backup_exe, &current_exe);
            Err(format!("启动新版本 SwiftPin 失败，已自动回滚：{spawn_err}"))
        }
    }
}

/// Run on boot of the newly launched SwiftPin instance when `--updated-from` / `--cleanup-old` /
/// `--updated-version` arguments are supplied:
/// 1. Waits up to 5 seconds for `old_pid` to exit cleanly (`OpenProcess(SYNCHRONIZE)` +
///    `WaitForSingleObject`), releasing the single-instance mutex and `.exe.old` file lock.
/// 2. Deletes `old_path` (`swiftpin.exe.old`) with brief retries.
/// 3. Returns the Simplified Chinese post-update toast message (`"SwiftPin 已成功更新至 vX.Y.Z"`).
pub fn cleanup_after_update(
    old_pid: Option<u32>,
    old_path: Option<&Path>,
    updated_version: Option<&str>,
) -> Option<String> {
    if old_pid.is_none() && old_path.is_none() && updated_version.is_none() {
        return None;
    }

    if let Some(pid) = old_pid {
        if pid != 0 && pid != std::process::id() {
            // SAFETY: Valid Win32 synchronization handle closed immediately after waiting.
            unsafe {
                if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                    let _ = WaitForSingleObject(handle, 5_000);
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    if let Some(path) = old_path {
        for attempt in 0..10 {
            if !path.exists() {
                break;
            }
            if fs::remove_file(path).is_ok() {
                break;
            }
            if attempt < 9 {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    // Best-effort cleanup of stale `.part` files inside updates staging folder.
    let updates_dir = default_updates_dir();
    if let Ok(entries) = fs::read_dir(&updates_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().is_some_and(|ext| ext == "part") {
                let _ = fs::remove_file(p);
            }
        }
    }

    if let Some(ver) = updated_version.map(normalize_version_str).filter(|s| !s.is_empty()) {
        Some(format!("SwiftPin 已成功更新至 v{ver}"))
    } else {
        Some(format!("SwiftPin 已成功更新至 v{}", current_app_version()))
    }
}

// ============================================================================
// 6. Native Windows WinHTTP Helpers (Strictly Scoped RAII, Zero Idle RAM)
// ============================================================================

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP handle owned exclusively by this RAII guard.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct CrackedUrl {
    host_w: Vec<u16>,
    path_w: Vec<u16>,
    port: u16,
    is_https: bool,
    is_loopback: bool,
}

fn crack_url(url: &str) -> Result<CrackedUrl, String> {
    let url_w: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];

    let mut comps = URL_COMPONENTS {
        dwStructSize: std::mem::size_of::<URL_COMPONENTS>() as u32,
        lpszHostName: PWSTR(host_buf.as_mut_ptr()),
        dwHostNameLength: host_buf.len() as u32,
        lpszUrlPath: PWSTR(path_buf.as_mut_ptr()),
        dwUrlPathLength: path_buf.len() as u32,
        lpszExtraInfo: PWSTR(extra_buf.as_mut_ptr()),
        dwExtraInfoLength: extra_buf.len() as u32,
        ..Default::default()
    };

    // SAFETY: `url_w` contains valid UTF-16 and output buffers match their specified lengths.
    unsafe {
        WinHttpCrackUrl(&url_w[..url_w.len() - 1], 0, &mut comps)
            .map_err(|e| format!("无效的更新地址 '{url}'：{e}"))?;
    }

    let host_len = comps.dwHostNameLength as usize;
    let host_str = String::from_utf16_lossy(&host_buf[..host_len]);
    let mut host_w = host_buf[..host_len].to_vec();
    host_w.push(0);

    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;
    let mut path_w = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        path_w.push(b'/' as u16);
    } else {
        path_w.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        path_w.extend_from_slice(&extra_buf[..extra_len]);
    }
    path_w.push(0);

    let is_loopback = host_str.eq_ignore_ascii_case("localhost")
        || host_str == "127.0.0.1"
        || host_str == "::1";

    Ok(CrackedUrl {
        host_w,
        path_w,
        port: comps.nPort,
        is_https: comps.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS,
        is_loopback,
    })
}

fn open_winhttp_session(
    proxy: &ProxyConfig,
    is_loopback: bool,
    connect_timeout_ms: i32,
    receive_timeout_ms: i32,
    enable_decompression: bool,
) -> Result<WinHttpHandle, String> {
    let agent_w: Vec<u16> = format!("SwiftPin/{}\0", current_app_version())
        .encode_utf16()
        .collect();
    let proxy_w: Vec<u16>;
    let bypass_w: Vec<u16> = "<local>\0".encode_utf16().collect();

    let (access_type, proxy_ptr, bypass_ptr) = if is_loopback {
        (WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null())
    } else {
        match proxy {
            ProxyConfig::None => (WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null()),
            ProxyConfig::Http { host, port } if !host.trim().is_empty() && *port > 0 => {
                proxy_w = format!("{}:{}\0", host.trim(), port)
                    .encode_utf16()
                    .collect();
                (
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    PCWSTR(proxy_w.as_ptr()),
                    PCWSTR(bypass_w.as_ptr()),
                )
            }
            ProxyConfig::Socks5 { host, port } if !host.trim().is_empty() && *port > 0 => {
                proxy_w = format!("socks={}:{}\0", host.trim(), port)
                    .encode_utf16()
                    .collect();
                (
                    WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                    PCWSTR(proxy_w.as_ptr()),
                    PCWSTR(bypass_w.as_ptr()),
                )
            }
            _ => (
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
            ),
        }
    };

    // SAFETY: Standard WinHTTP session initialization with immediate RAII handle guard.
    unsafe {
        let raw = WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            access_type,
            proxy_ptr,
            bypass_ptr,
            0,
        );
        if raw.is_null() {
            return Err("初始化网络引擎（WinHttpOpen）失败".into());
        }
        let session = WinHttpHandle(raw);
        let _ = WinHttpSetTimeouts(
            session.0,
            connect_timeout_ms,
            connect_timeout_ms,
            receive_timeout_ms,
            receive_timeout_ms,
        );
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session.0 as *const c_void),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&redirect_policy),
        );
        if enable_decompression {
            let decomp = (WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE)
                .to_ne_bytes();
            let _ = WinHttpSetOption(
                Some(session.0 as *const c_void),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(&decomp),
            );
        }
        Ok(session)
    }
}

fn open_and_send_get(
    session: &WinHttpHandle,
    cracked: &CrackedUrl,
    headers: &[(&str, &str)],
) -> Result<(WinHttpHandle, WinHttpHandle, u16), String> {
    let verb_w: Vec<u16> = "GET\0".encode_utf16().collect();
    // SAFETY: Valid WinHTTP session & cracked UTF-16 URL buffers; handles guarded by RAII.
    unsafe {
        let connect_raw = WinHttpConnect(
            session.0,
            PCWSTR(cracked.host_w.as_ptr()),
            cracked.port,
            0,
        );
        if connect_raw.is_null() {
            return Err("无法连接到更新服务器（WinHttpConnect 失败）".into());
        }
        let connect = WinHttpHandle(connect_raw);

        let flags = if cracked.is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let req_raw = WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(cracked.path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if req_raw.is_null() {
            return Err("创建更新网络请求失败（WinHttpOpenRequest）".into());
        }
        let request = WinHttpHandle(req_raw);

        for (k, v) in headers {
            let line: Vec<u16> = format!("{k}: {v}\r\n").encode_utf16().collect();
            WinHttpAddRequestHeaders(
                request.0,
                &line,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| format!("设置 HTTP 请求头失败：{e}"))?;
        }

        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .map_err(|e| format!("无法连接网络或 GitHub 服务器：{e}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("等待更新服务器响应超时或失败：{e}"))?;

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        );

        Ok((connect, request, status_code as u16))
    }
}

fn query_content_length(request: &WinHttpHandle) -> Option<u64> {
    let mut buf = [0u16; 64];
    let mut byte_len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    // SAFETY: `buf` matches `byte_len` in bytes for WinHTTP wide string output.
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut byte_len,
            std::ptr::null_mut(),
        )
        .is_ok()
    };
    if !ok || byte_len == 0 {
        return None;
    }
    let char_len = (byte_len as usize) / std::mem::size_of::<u16>();
    let s = String::from_utf16_lossy(&buf[..char_len.min(buf.len())]);
    s.trim().trim_end_matches('\0').parse::<u64>().ok()
}

fn winhttp_get_bytes(
    url: &str,
    headers: &[(&str, &str)],
    proxy: &ProxyConfig,
    connect_timeout_ms: i32,
    receive_timeout_ms: i32,
) -> Result<(u16, Vec<u8>), String> {
    let cracked = crack_url(url)?;
    let session = open_winhttp_session(
        proxy,
        cracked.is_loopback,
        connect_timeout_ms,
        receive_timeout_ms,
        true,
    )?;
    let (_connect, request, status) = open_and_send_get(&session, &cracked, headers)?;

    let mut out = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    const MAX_API_BYTES: usize = 2 * 1024 * 1024;
    // SAFETY: Synchronous WinHTTP read into fixed stack buffer until EOF (`read == 0`).
    unsafe {
        loop {
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("读取更新响应数据失败：{e}"))?;
            if read == 0 {
                break;
            }
            if out.len().saturating_add(read as usize) > MAX_API_BYTES {
                return Err("GitHub API 响应体积过大，已中止解析".into());
            }
            out.extend_from_slice(&chunk[..read as usize]);
        }
    }
    Ok((status, out))
}

fn winhttp_download_to_file<F>(
    url: &str,
    dest_part_path: &Path,
    fallback_total_bytes: u64,
    proxy: &ProxyConfig,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u64, u64),
{
    let cracked = crack_url(url)?;
    let session = open_winhttp_session(proxy, cracked.is_loopback, 5_000, 20_000, false)?;
    let headers = [("Accept", "application/octet-stream")];
    let (_connect, request, status) = open_and_send_get(&session, &cracked, &headers)?;

    if status == 404 {
        return Err("未找到更新安装包文件（HTTP 404）".into());
    }
    if status == 403 {
        return Err("下载更新被拒绝或触发限流（HTTP 403）".into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("下载更新失败：服务器返回 HTTP {status}"));
    }

    let total = query_content_length(&request)
        .filter(|&n| n > 0)
        .unwrap_or(fallback_total_bytes);

    let file = File::create(dest_part_path)
        .map_err(|e| format!("创建临时下载文件失败：{e}"))?;
    let mut writer = BufWriter::with_capacity(DOWNLOAD_CHUNK_BYTES, file);
    let mut chunk = vec![0u8; DOWNLOAD_CHUNK_BYTES];
    let mut downloaded: u64 = 0;

    on_progress(0, total);

    // SAFETY: Synchronous WinHTTP streaming read into owned 64 KiB buffer.
    unsafe {
        loop {
            if cancel.load(Ordering::Acquire) {
                drop(writer);
                return Err("已取消下载".into());
            }
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|e| format!("下载数据包读取失败：{e}"))?;
            if read == 0 {
                break;
            }
            writer
                .write_all(&chunk[..read as usize])
                .map_err(|e| format!("写入更新临时文件失败：{e}"))?;
            downloaded = downloaded.saturating_add(read as u64);
            on_progress(downloaded, total.max(downloaded));
        }
    }

    writer
        .flush()
        .map_err(|e| format!("刷新更新文件缓冲失败：{e}"))?;
    Ok(downloaded)
}

// ============================================================================
// 7. Unit Tests (NIST SHA-256, SemVer, Loopback HTTP API/Download, Atomic Swap)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn pure_rust_sha256_matches_nist_fips_180_4_vectors() {
        // NIST FIPS 180-4 official standard vectors
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        // Multi-chunk streaming equivalence (1,000,000 'a' bytes NIST vector)
        let mut h = Sha256Hasher::new();
        let block = [b'a'; 1000];
        for _ in 0..1000 {
            h.update(&block);
        }
        assert_eq!(
            encode_hex_lower(&h.finalize()),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn semver_parsing_ordering_and_skip_matching() {
        assert!(is_newer_version("v0.3.2", "0.3.1"));
        assert!(is_newer_version("0.3.2", "v0.3.1"));
        assert!(!is_newer_version("v0.3.1", "0.3.1"));
        assert!(!is_newer_version("0.3.0", "0.3.1"));

        // Prerelease ordering per SemVer 2.0.0
        assert!(is_newer_version("0.4.0", "0.4.0-beta.1"));
        assert!(!is_newer_version("0.4.0-beta.1", "0.4.0"));
        assert!(is_newer_version("v0.4.0-beta.2", "v0.4.0-beta.1"));
        assert!(is_newer_version("v0.4.0-beta.10", "v0.4.0-beta.2"));
        assert!(is_newer_version("v0.4.0-rc.1", "v0.4.0-beta.9"));
        assert!(is_newer_version("v0.4.0-beta.1", "0.3.1"));

        // Skipped version matching ignores leading 'v'
        assert!(is_version_skipped("0.3.2", Some("v0.3.2")));
        assert!(is_version_skipped("v0.3.2", Some("0.3.2")));
        assert!(!is_version_skipped("0.3.3", Some("v0.3.2")));
        assert!(!is_version_skipped("0.3.2", None));
    }

    fn spawn_mock_http_server<F>(max_requests: usize, handler: F) -> (String, thread::JoinHandle<()>)
    where
        F: Fn(&str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        let base_url = format!("http://127.0.0.1:{port}");
        let handle = thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                // Drain request headers
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                        break;
                    }
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                let (status, extra_headers, body) = handler(path);
                let reason = match status {
                    200 => "OK",
                    302 => "Found",
                    403 => "Forbidden",
                    404 => "Not Found",
                    _ => "Error",
                };
                let mut resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (k, v) in extra_headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        (base_url, handle)
    }

    #[test]
    fn loopback_github_api_stable_beta_and_digest_parsing() {
        let valid_sha = "a".repeat(64);
        let beta_notes_sha = "b".repeat(64);

        let (base_url, server) = spawn_mock_http_server(3, move |path| {
            if path == "/repos/Hukerr/SwiftPin/releases/latest" {
                let json = serde_json::json!({
                    "tag_name": "v0.3.2",
                    "name": "SwiftPin v0.3.2",
                    "body": "Bug fixes and faster updates.",
                    "html_url": "https://github.com/Hukerr/SwiftPin/releases/tag/v0.3.2",
                    "draft": false,
                    "prerelease": false,
                    "assets": [
                        {
                            "name": "checksums.txt",
                            "browser_download_url": "http://127.0.0.1/checksums.txt",
                            "size": 128
                        },
                        {
                            "name": "swiftpin-windows-x64.exe",
                            "browser_download_url": "http://127.0.0.1/swiftpin-windows-x64.exe",
                            "size": 12345678,
                            "digest": format!("sha256:{}", valid_sha)
                        }
                    ]
                });
                (
                    200,
                    vec![("Content-Type".into(), "application/json".into())],
                    serde_json::to_vec(&json).unwrap(),
                )
            } else if path == "/repos/Hukerr/SwiftPin/releases?per_page=10" {
                let json = serde_json::json!([
                    {
                        "tag_name": "v0.3.2",
                        "name": "Stable 0.3.2",
                        "body": "Stable release",
                        "html_url": "https://github.com/Hukerr/SwiftPin/releases/tag/v0.3.2",
                        "draft": false,
                        "prerelease": false,
                        "assets": [{
                            "name": "swiftpin-windows-x64.exe",
                            "browser_download_url": "http://127.0.0.1/stable.exe",
                            "size": 11000000
                        }]
                    },
                    {
                        "tag_name": "v0.4.0-beta.2",
                        "name": "Beta 0.4.0-beta.2",
                        "body": format!("Preview build.\nSHA-256: `{}`", beta_notes_sha),
                        "html_url": "https://github.com/Hukerr/SwiftPin/releases/tag/v0.4.0-beta.2",
                        "draft": false,
                        "prerelease": true,
                        "assets": [{
                            "name": "swiftpin.exe",
                            "browser_download_url": "http://127.0.0.1/beta2.exe",
                            "size": 11500000
                        }]
                    },
                    {
                        "tag_name": "v0.9.0",
                        "name": "Draft should be ignored",
                        "draft": true,
                        "prerelease": false,
                        "assets": [{
                            "name": "swiftpin-windows-x64.exe",
                            "browser_download_url": "http://127.0.0.1/draft.exe",
                            "size": 11500000
                        }]
                    }
                ]);
                (
                    200,
                    vec![("Content-Type".into(), "application/json".into())],
                    serde_json::to_vec(&json).unwrap(),
                )
            } else {
                (404, vec![], b"not found".to_vec())
            }
        });

        // 1. Stable newer available with native asset `digest`
        let stable = check_github_release_for_version(
            "0.3.1",
            ReleaseChannel::Stable,
            &ProxyConfig::None,
            Some(&base_url),
        );
        match stable {
            UpdateCheckOutcome::Available(rel) => {
                assert_eq!(rel.version, "0.3.2");
                assert_eq!(rel.tag_name, "v0.3.2");
                assert_eq!(rel.asset_name, "swiftpin-windows-x64.exe");
                assert_eq!(rel.expected_sha256.as_deref(), Some("a".repeat(64).as_str()));
                assert!(!rel.is_prerelease);
            }
            other => panic!("expected Available, got {other:?}"),
        }

        // 2. Stable already up to date when running 0.3.2
        let same = check_github_release_for_version(
            "0.3.2",
            ReleaseChannel::Stable,
            &ProxyConfig::None,
            Some(&base_url),
        );
        assert_eq!(
            same,
            UpdateCheckOutcome::UpToDate {
                current_version: "0.3.2".into()
            }
        );

        // 3. Beta picks highest non-draft prerelease (`v0.4.0-beta.2`) and extracts SHA-256 from notes
        let beta = check_github_release_for_version(
            "0.3.2",
            ReleaseChannel::Beta,
            &ProxyConfig::None,
            Some(&base_url),
        );
        match beta {
            UpdateCheckOutcome::Available(rel) => {
                assert_eq!(rel.version, "0.4.0-beta.2");
                assert!(rel.is_prerelease);
                assert_eq!(rel.asset_name, "swiftpin.exe");
                assert_eq!(rel.expected_sha256.as_deref(), Some("b".repeat(64).as_str()));
            }
            other => panic!("expected Beta Available, got {other:?}"),
        }

        let _ = server.join();
    }

    #[test]
    fn loopback_download_follows_redirect_verifies_sha256_and_rejects_tampering() {
        let mut payload = b"MZ\x90\x00".to_vec();
        payload.extend_from_slice(&vec![0x5Au8; 4096]);
        let good_sha = sha256_hex(&payload);
        let payload_clone = payload.clone();

        // Expect 3 HTTP hits: 302 redirect -> 200 payload (valid run), then 200 payload (tampered SHA run)
        let (base_url, server) = spawn_mock_http_server(3, move |path| {
            if path == "/download/v0.3.2" {
                (
                    302,
                    vec![("Location".into(), "/cdn/swiftpin-windows-x64.exe".into())],
                    Vec::new(),
                )
            } else if path == "/cdn/swiftpin-windows-x64.exe" {
                (
                    200,
                    vec![("Content-Type".into(), "application/octet-stream".into())],
                    payload_clone.clone(),
                )
            } else {
                (404, vec![], Vec::new())
            }
        });

        let tmp = std::env::temp_dir().join(format!("swiftpin_upd_dl_{}", uuid::Uuid::new_v4()));
        let cancel = AtomicBool::new(false);

        let good_release = ReleaseInfo {
            version: "0.3.2".into(),
            tag_name: "v0.3.2".into(),
            title: "SwiftPin v0.3.2".into(),
            notes: String::new(),
            html_url: GITHUB_RELEASES_PAGE_URL.into(),
            asset_name: "swiftpin-windows-x64.exe".into(),
            download_url: format!("{base_url}/download/v0.3.2"),
            expected_sha256: Some(good_sha.clone()),
            asset_size_bytes: payload.len() as u64,
            is_prerelease: false,
        };

        let mut saw_progress = false;
        let mut saw_verifying = false;
        let mut saw_ready = false;
        let staged = download_and_verify_release_with_min_size(
            &good_release,
            &tmp,
            &ProxyConfig::None,
            &cancel,
            64,
            |ev| match ev {
                UpdateDownloadEvent::Progress { .. } => saw_progress = true,
                UpdateDownloadEvent::Verifying => saw_verifying = true,
                UpdateDownloadEvent::ReadyToInstall { .. } => saw_ready = true,
                UpdateDownloadEvent::Failed(_) => {}
            },
        )
        .expect("valid download + SHA-256 should succeed");
        assert!(staged.exists());
        assert!(saw_progress && saw_verifying && saw_ready);
        assert_eq!(sha256_file(&staged).unwrap(), good_sha);

        // Tampered expected SHA-256 MUST fail with exact Chinese error and delete `.part`!
        let mut tampered_release = good_release.clone();
        tampered_release.tag_name = "v0.3.2-tampered".into();
        tampered_release.download_url = format!("{base_url}/cdn/swiftpin-windows-x64.exe");
        tampered_release.expected_sha256 = Some("0".repeat(64));

        let err = download_and_verify_release_with_min_size(
            &tampered_release,
            &tmp,
            &ProxyConfig::None,
            &cancel,
            64,
            |_| {},
        )
        .expect_err("tampered SHA-256 must be rejected");
        assert!(err.contains("SHA-256"), "unexpected error: {err}");
        assert!(!tmp.join("swiftpin-v0.3.2-tampered.exe.part").exists());
        assert!(!tmp.join("swiftpin-v0.3.2-tampered.exe").exists());

        let _ = fs::remove_dir_all(&tmp);
        let _ = server.join();
    }

    #[test]
    fn atomic_executable_swap_and_rollback_safety() {
        let tmp = std::env::temp_dir().join(format!("swiftpin_upd_swap_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();

        let current_exe = tmp.join("swiftpin.exe");
        let staged_exe = tmp.join("staged-v0.3.2.exe");
        fs::write(&current_exe, b"MZ_OLD_VERSION_BINARY").unwrap();
        fs::write(&staged_exe, b"MZ_NEW_VERSION_BINARY").unwrap();

        let backup = swap_executable_files(&current_exe, &staged_exe).expect("swap succeeds");
        assert_eq!(backup, tmp.join("swiftpin.exe.old"));
        assert_eq!(fs::read(&current_exe).unwrap(), b"MZ_NEW_VERSION_BINARY");
        assert_eq!(fs::read(&backup).unwrap(), b"MZ_OLD_VERSION_BINARY");

        // Post-update cleanup removes `.exe.old` cleanly and returns Chinese toast!
        let toast = cleanup_after_update(None, Some(&backup), Some("0.3.2"));
        assert_eq!(toast.as_deref(), Some("SwiftPin 已成功更新至 v0.3.2"));
        assert!(!backup.exists());

        // Non-MZ staged file is rejected BEFORE touching `current_exe`!
        let bad_staged = tmp.join("corrupt.exe");
        fs::write(&bad_staged, b"NOT_A_PE_FILE").unwrap();
        let err = swap_executable_files(&current_exe, &bad_staged).unwrap_err();
        assert!(err.contains("MZ"));
        assert_eq!(fs::read(&current_exe).unwrap(), b"MZ_NEW_VERSION_BINARY");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rate_limit_403_and_pre_cancelled_download_report_clean_chinese_errors() {
        let (base_url, server) = spawn_mock_http_server(1, |_path| {
            (
                403,
                vec![("Content-Type".into(), "application/json".into())],
                br#"{"message":"API rate limit exceeded"}"#.to_vec(),
            )
        });

        let outcome = check_github_release_for_version(
            "0.3.1",
            ReleaseChannel::Stable,
            &ProxyConfig::None,
            Some(&base_url),
        );
        match outcome {
            UpdateCheckOutcome::Failed(msg) => {
                assert!(msg.contains("频率受限"), "unexpected rate-limit msg: {msg}");
            }
            other => panic!("expected Failed rate-limit, got {other:?}"),
        }
        let _ = server.join();

        let tmp = std::env::temp_dir().join(format!("swiftpin_upd_cancel_{}", uuid::Uuid::new_v4()));
        let cancel = AtomicBool::new(true);
        let rel = ReleaseInfo {
            version: "0.3.2".into(),
            tag_name: "v0.3.2".into(),
            title: "SwiftPin v0.3.2".into(),
            notes: String::new(),
            html_url: GITHUB_RELEASES_PAGE_URL.into(),
            asset_name: "swiftpin-windows-x64.exe".into(),
            download_url: "http://127.0.0.1:1/never-called.exe".into(),
            expected_sha256: None,
            asset_size_bytes: 1024,
            is_prerelease: false,
        };
        let mut failed_event = None;
        let err = download_and_verify_release_with_min_size(
            &rel,
            &tmp,
            &ProxyConfig::None,
            &cancel,
            64,
            |ev| {
                if let UpdateDownloadEvent::Failed(m) = ev {
                    failed_event = Some(m);
                }
            },
        )
        .unwrap_err();
        assert!(err.contains("取消"));
        assert_eq!(failed_event.as_deref(), Some(err.as_str()));
        let _ = fs::remove_dir_all(&tmp);
    }
}
