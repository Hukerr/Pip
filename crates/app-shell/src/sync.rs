//! Portable `.swiftconf` / `.pixconf` Diff-Only Export & Incremental Merge Import,
//! plus bidirectional multi-device cloud config sync supporting:
//! - `SyncFolder` (OneDrive / Dropbox / iCloud / LAN shared directory with atomic write)
//! - `WebDav` (native Windows WinHTTP `GET` + `PUT` with Basic Authentication)
//! - `CustomHttp` (native Windows WinHTTP `GET` + `PUT` with Bearer Authentication)
//! - `S3` (native Windows WinHTTP `GET` + `PUT` with pure-Rust AWS Signature V4)
//!
//! Zero idle RAM: `winhttp.dll` is delay-loaded and all handles are closed immediately via RAII.

use crate::ui_contract::{PortableExportReport, PortableImportReport, SyncError, SyncReport};
use chrono::Utc;
use core_types::config::{CloudSyncBackend, NON_PORTABLE_CONFIG_PATHS};
use core_types::AppConfig;
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::c_void;
use std::path::Path;
use uuid::Uuid;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Networking::WinHttp::{
    URL_COMPONENTS, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE,
    WINHTTP_INTERNET_SCHEME_HTTPS, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts,
};

const SYNC_FOLDER_FILENAME: &str = "swiftpin_cloud_sync.json";
const LOCAL_STATE_FILENAME: &str = "sync_state.json";
const SYNC_SCHEMA_VERSION: u32 = 1;

// ============================================================================
// Portable `.swiftconf` / `.pixconf` Export & Import
// ============================================================================

/// Extra internal sync metadata keys that must never leak into portable exports or remote sync.
const EXTRA_NON_PORTABLE_PATHS: &[&str] = &[
    "save.manual_save.last_format",
    "sync.key_updated_at_ms",
    "sync.last_sync_ms",
    "sync.backend",
];

fn is_non_portable_path(path: &str) -> bool {
    NON_PORTABLE_CONFIG_PATHS
        .iter()
        .chain(EXTRA_NON_PORTABLE_PATHS.iter())
        .any(|&blocked| path == blocked || path.starts_with(&format!("{blocked}.")))
}

/// Flatten a JSON tree into dot-separated leaf paths (`"appearance.selection_border_width"`).
fn flatten_json_leaves(prefix: &str, value: &JsonValue, out: &mut BTreeMap<String, JsonValue>) {
    match value {
        JsonValue::Object(map) if !map.is_empty() => {
            for (k, v) in map {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_json_leaves(&next, v, out);
            }
        }
        other => {
            if !prefix.is_empty() {
                out.insert(prefix.to_string(), other.clone());
            }
        }
    }
}

/// Reconstruct a nested JSON object patch from dot-separated leaf entries.
fn unflatten_json_leaves(leaves: &BTreeMap<String, JsonValue>) -> JsonValue {
    let mut root = JsonMap::new();
    for (dot_path, val) in leaves {
        insert_dot_path(&mut root, dot_path, val.clone());
    }
    JsonValue::Object(root)
}

fn insert_dot_path(root: &mut JsonMap<String, JsonValue>, dot_path: &str, value: JsonValue) {
    let mut parts = dot_path.split('.').peekable();
    let mut cur = root;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            cur.insert(part.to_string(), value);
            return;
        }
        let entry = cur
            .entry(part.to_string())
            .or_insert_with(|| JsonValue::Object(JsonMap::new()));
        if !entry.is_object() {
            *entry = JsonValue::Object(JsonMap::new());
        }
        cur = entry.as_object_mut().expect("object guaranteed");
    }
}

/// Apply a dot-path leaf value into an existing `AppConfig` JSON object, returning true if inserted.
fn set_dot_path_in_json(root: &mut JsonValue, dot_path: &str, value: JsonValue) -> bool {
    let Some(map) = root.as_object_mut() else {
        return false;
    };
    insert_dot_path(map, dot_path, value);
    true
}

/// Export ONLY non-default portable keys from `config` to `output_path` (`.swiftconf` / `.pixconf`).
/// Local-only settings (paths, proxy, auto-start, admin, context menu, capture engine, API keys,
/// sync credentials) are excluded and counted in `skipped_local_keys`.
pub fn export_portable_conf(
    config: &AppConfig,
    output_path: &Path,
) -> Result<PortableExportReport, SyncError> {
    let current_val =
        serde_json::to_value(config).map_err(|e| SyncError::Serde(e.to_string()))?;
    let default_val =
        serde_json::to_value(AppConfig::default()).map_err(|e| SyncError::Serde(e.to_string()))?;

    let mut cur_leaves = BTreeMap::new();
    let mut def_leaves = BTreeMap::new();
    flatten_json_leaves("", &current_val, &mut cur_leaves);
    flatten_json_leaves("", &default_val, &mut def_leaves);

    let mut exported = BTreeMap::new();
    let mut skipped_local_keys = 0usize;

    for (path, cur_v) in &cur_leaves {
        let def_v = def_leaves.get(path);
        if def_v == Some(cur_v) {
            continue;
        }
        if is_non_portable_path(path) {
            skipped_local_keys += 1;
            continue;
        }
        exported.insert(path.clone(), cur_v.clone());
    }

    let patch_obj = unflatten_json_leaves(&exported);
    let json_text =
        serde_json::to_string_pretty(&patch_obj).map_err(|e| SyncError::Serde(e.to_string()))?;
    write_bytes_atomic(output_path, json_text.as_bytes())?;

    Ok(PortableExportReport {
        exported_keys: exported.len(),
        skipped_local_keys,
        output_path: output_path.to_path_buf(),
    })
}

/// Incrementally import a `.swiftconf` / `.pixconf` file into `config`.
/// Unspecified keys remain untouched; non-portable local-only keys in the file are ignored.
pub fn import_portable_conf(
    config: &mut AppConfig,
    input_path: &Path,
) -> Result<PortableImportReport, SyncError> {
    let raw = std::fs::read_to_string(input_path)?;
    let parsed: JsonValue =
        serde_json::from_str(&raw).map_err(|e| SyncError::Serde(e.to_string()))?;

    // Support both bare JSON diff objects and optional `{ "settings": { ... } }` envelopes.
    let patch_root = if let Some(inner) = parsed.get("settings").filter(|v| v.is_object()) {
        inner
    } else if parsed.is_object() {
        &parsed
    } else {
        return Err(SyncError::Serde(
            "portable configuration root must be a JSON object".into(),
        ));
    };

    let mut incoming_leaves = BTreeMap::new();
    flatten_json_leaves("", patch_root, &mut incoming_leaves);

    let mut current_val =
        serde_json::to_value(&*config).map_err(|e| SyncError::Serde(e.to_string()))?;
    let mut merged_keys = 0usize;
    let mut skipped_local_keys = 0usize;
    let now_ms = Utc::now().timestamp_millis();
    let mut updated_paths = Vec::new();

    for (path, val) in incoming_leaves {
        if is_non_portable_path(&path) {
            skipped_local_keys += 1;
            continue;
        }
        if set_dot_path_in_json(&mut current_val, &path, val) {
            merged_keys += 1;
            updated_paths.push(path);
        }
    }

    let mut updated: AppConfig =
        serde_json::from_value(current_val).map_err(|e| SyncError::Serde(e.to_string()))?;
    for path in updated_paths {
        updated.sync.key_updated_at_ms.insert(path, now_ms);
    }
    *config = updated;

    Ok(PortableImportReport {
        merged_keys,
        skipped_local_keys,
    })
}

// ============================================================================
// Bidirectional Multi-Device Cloud Config Sync
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudKeyEntry {
    value: JsonValue,
    updated_at_ms: i64,
    device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CloudSyncPayload {
    version: u32,
    updated_at_ms: i64,
    entries: BTreeMap<String, CloudKeyEntry>,
}

impl Default for CloudSyncPayload {
    fn default() -> Self {
        Self {
            version: SYNC_SCHEMA_VERSION,
            updated_at_ms: 0,
            entries: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalSyncState {
    device_id: String,
    last_synced_at_ms: i64,
    last_synced_values: BTreeMap<String, JsonValue>,
    key_updated_at_ms: BTreeMap<String, i64>,
}

impl Default for LocalSyncState {
    fn default() -> Self {
        Self {
            device_id: Uuid::new_v4().to_string(),
            last_synced_at_ms: 0,
            last_synced_values: BTreeMap::new(),
            key_updated_at_ms: BTreeMap::new(),
        }
    }
}

/// Extract all portable leaf key-values from `config`.
fn extract_portable_leaves(config: &AppConfig) -> Result<BTreeMap<String, JsonValue>, SyncError> {
    let val = serde_json::to_value(config).map_err(|e| SyncError::Serde(e.to_string()))?;
    let mut leaves = BTreeMap::new();
    flatten_json_leaves("", &val, &mut leaves);
    leaves.retain(|k, _| !is_non_portable_path(k));
    Ok(leaves)
}

/// Run a real per-key modification-timestamp bidirectional cloud sync for `config`, persisting
/// sync state in `state_path_or_dir` (either a `.json` file path like `sync_state.json`, or a
/// directory under which `sync_state.json` is stored).
pub fn run_cloud_sync(
    config: &mut AppConfig,
    state_path_or_dir: &Path,
) -> Result<SyncReport, SyncError> {
    if matches!(config.sync.backend, CloudSyncBackend::Disabled) {
        return Err(SyncError::Disabled);
    }

    let state_path = if state_path_or_dir
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || state_path_or_dir.is_file()
    {
        if let Some(parent) = state_path_or_dir.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        state_path_or_dir.to_path_buf()
    } else {
        std::fs::create_dir_all(state_path_or_dir)?;
        state_path_or_dir.join(LOCAL_STATE_FILENAME)
    };
    let mut state: LocalSyncState = if state_path.is_file() {
        let raw = std::fs::read_to_string(&state_path)?;
        serde_json::from_str(&raw).unwrap_or_default()
    } else {
        LocalSyncState::default()
    };

    let now_ms = Utc::now().timestamp_millis();
    let default_leaves = extract_portable_leaves(&AppConfig::default())?;
    let local_leaves = extract_portable_leaves(config)?;

    // Determine effective per-key local modification timestamps and detect local changes since last sync.
    let mut local_timestamps: BTreeMap<String, i64> = state.key_updated_at_ms.clone();
    for (k, &ts) in &config.sync.key_updated_at_ms {
        if !is_non_portable_path(k) {
            let entry = local_timestamps.entry(k.clone()).or_insert(0);
            if ts > *entry {
                *entry = ts;
            }
        }
    }

    let mut local_dirty_keys = BTreeSet::new();
    let is_first_sync = state.last_synced_values.is_empty() && state.last_synced_at_ms == 0;
    for (key, cur_v) in &local_leaves {
        let baseline = if is_first_sync {
            default_leaves.get(key)
        } else {
            state.last_synced_values.get(key).or_else(|| default_leaves.get(key))
        };
        if baseline != Some(cur_v) {
            local_dirty_keys.insert(key.clone());
            let ts = local_timestamps.entry(key.clone()).or_insert(0);
            if *ts <= state.last_synced_at_ms {
                *ts = now_ms;
            }
        }
    }

    // 1. Fetch remote payload from configured backend.
    let (remote_opt, backend_summary) = fetch_remote_payload(&config.sync.backend)?;
    let remote_existed = remote_opt.is_some();
    let remote = remote_opt.unwrap_or_default();

    // 2. Per-key bidirectional merge by modification timestamp.
    let mut merged_remote_entries = remote.entries.clone();
    let mut keys_to_apply_locally: BTreeMap<String, JsonValue> = BTreeMap::new();
    let mut pushed_keys = 0usize;
    let mut pulled_keys = 0usize;
    let mut unchanged_keys = 0usize;
    let mut conflicts_resolved = 0usize;

    let mut all_keys: BTreeSet<String> = BTreeSet::new();
    for k in local_dirty_keys.iter() {
        all_keys.insert(k.clone());
    }
    for k in local_timestamps.keys() {
        if local_leaves.contains_key(k) {
            all_keys.insert(k.clone());
        }
    }
    for k in remote.entries.keys() {
        if !is_non_portable_path(k) {
            all_keys.insert(k.clone());
        }
    }

    for key in all_keys {
        let local_val = local_leaves.get(&key);
        let local_ts = local_timestamps.get(&key).copied().unwrap_or(0);
        let local_changed = local_dirty_keys.contains(&key);
        let remote_entry = remote.entries.get(&key);

        match (local_val, remote_entry) {
            (Some(lv), Some(re)) => {
                if lv == &re.value {
                    unchanged_keys += 1;
                    local_timestamps.insert(key.clone(), local_ts.max(re.updated_at_ms));
                } else {
                    let remote_changed =
                        state.last_synced_values.get(&key) != Some(&re.value);
                    if local_changed && remote_changed {
                        conflicts_resolved += 1;
                        if local_ts >= re.updated_at_ms {
                            merged_remote_entries.insert(
                                key.clone(),
                                CloudKeyEntry {
                                    value: lv.clone(),
                                    updated_at_ms: local_ts.max(now_ms),
                                    device_id: state.device_id.clone(),
                                },
                            );
                            pushed_keys += 1;
                        } else {
                            keys_to_apply_locally.insert(key.clone(), re.value.clone());
                            local_timestamps.insert(key.clone(), re.updated_at_ms);
                            pulled_keys += 1;
                        }
                    } else if local_changed && !remote_changed {
                        let eff_ts = local_ts.max(re.updated_at_ms + 1).max(now_ms);
                        merged_remote_entries.insert(
                            key.clone(),
                            CloudKeyEntry {
                                value: lv.clone(),
                                updated_at_ms: eff_ts,
                                device_id: state.device_id.clone(),
                            },
                        );
                        local_timestamps.insert(key.clone(), eff_ts);
                        pushed_keys += 1;
                    } else if !local_changed && remote_changed {
                        keys_to_apply_locally.insert(key.clone(), re.value.clone());
                        local_timestamps.insert(key.clone(), re.updated_at_ms);
                        pulled_keys += 1;
                    } else if re.updated_at_ms > local_ts {
                        keys_to_apply_locally.insert(key.clone(), re.value.clone());
                        local_timestamps.insert(key.clone(), re.updated_at_ms);
                        pulled_keys += 1;
                    } else {
                        let eff_ts = local_ts.max(now_ms);
                        merged_remote_entries.insert(
                            key.clone(),
                            CloudKeyEntry {
                                value: lv.clone(),
                                updated_at_ms: eff_ts,
                                device_id: state.device_id.clone(),
                            },
                        );
                        pushed_keys += 1;
                    }
                }
            }
            (Some(lv), None) => {
                // Only push keys that differ from defaults or were explicitly modified locally.
                if local_changed || default_leaves.get(&key) != Some(lv) {
                    let eff_ts = if local_ts > 0 { local_ts } else { now_ms };
                    merged_remote_entries.insert(
                        key.clone(),
                        CloudKeyEntry {
                            value: lv.clone(),
                            updated_at_ms: eff_ts,
                            device_id: state.device_id.clone(),
                        },
                    );
                    local_timestamps.insert(key.clone(), eff_ts);
                    pushed_keys += 1;
                } else {
                    unchanged_keys += 1;
                }
            }
            (None, Some(re)) => {
                keys_to_apply_locally.insert(key.clone(), re.value.clone());
                local_timestamps.insert(key.clone(), re.updated_at_ms);
                pulled_keys += 1;
            }
            (None, None) => {}
        }
    }

    // 3. Apply pulled remote keys into `config`.
    if !keys_to_apply_locally.is_empty() {
        let mut current_json =
            serde_json::to_value(&*config).map_err(|e| SyncError::Serde(e.to_string()))?;
        for (path, val) in &keys_to_apply_locally {
            set_dot_path_in_json(&mut current_json, path, val.clone());
        }
        *config =
            serde_json::from_value(current_json).map_err(|e| SyncError::Serde(e.to_string()))?;
    }

    // 4. Push merged payload back to remote when local edits were pushed or remote did not exist.
    if pushed_keys > 0 || !remote_existed {
        let new_payload = CloudSyncPayload {
            version: SYNC_SCHEMA_VERSION,
            updated_at_ms: now_ms,
            entries: merged_remote_entries,
        };
        push_remote_payload(&config.sync.backend, &new_payload)?;
    }

    // 5. Persist updated local sync state manifest (`sync_state.json`) & config metadata.
    let final_leaves = extract_portable_leaves(config)?;
    config.sync.last_sync_ms = Some(now_ms);
    config.sync.key_updated_at_ms = local_timestamps.clone();

    state.last_synced_at_ms = now_ms;
    state.last_synced_values = final_leaves;
    state.key_updated_at_ms = local_timestamps;
    let state_json =
        serde_json::to_string_pretty(&state).map_err(|e| SyncError::Serde(e.to_string()))?;
    write_bytes_atomic(&state_path, state_json.as_bytes())?;

    Ok(SyncReport {
        pushed_keys,
        pulled_keys,
        unchanged_keys,
        conflicts_resolved,
        synced_at_ms: now_ms,
        backend_summary,
    })
}

/// Fetch the latest remote cloud sync snapshot (read-only) and merge any portable remote keys
/// into `config` so interactive UI state stays synchronized after a host-driven `run_cloud_sync`.
pub fn apply_remote_snapshot_to_config(config: &mut AppConfig) -> Result<usize, SyncError> {
    let (remote_opt, _) = fetch_remote_payload(&config.sync.backend)?;
    let Some(remote) = remote_opt else {
        return Ok(0);
    };
    let mut current_json =
        serde_json::to_value(&*config).map_err(|e| SyncError::Serde(e.to_string()))?;
    let mut applied = 0usize;
    let mut updated_ts = Vec::new();
    for (path, entry) in remote.entries {
        if is_non_portable_path(&path) {
            continue;
        }
        if set_dot_path_in_json(&mut current_json, &path, entry.value) {
            applied += 1;
            updated_ts.push((path, entry.updated_at_ms));
        }
    }
    let mut next: AppConfig =
        serde_json::from_value(current_json).map_err(|e| SyncError::Serde(e.to_string()))?;
    for (path, ts) in updated_ts {
        next.sync.key_updated_at_ms.insert(path, ts);
    }
    *config = next;
    Ok(applied)
}

// ============================================================================
// Backend Transport Implementations (SyncFolder, WebDAV, CustomHTTP, S3)
// ============================================================================

fn fetch_remote_payload(
    backend: &CloudSyncBackend,
) -> Result<(Option<CloudSyncPayload>, String), SyncError> {
    match backend {
        CloudSyncBackend::Disabled => Err(SyncError::Disabled),
        CloudSyncBackend::SyncFolder { folder_path } => {
            if folder_path.trim().is_empty() {
                return Err(SyncError::InvalidConfig(
                    "SyncFolder path cannot be empty".into(),
                ));
            }
            let dir = Path::new(folder_path);
            let file = dir.join(SYNC_FOLDER_FILENAME);
            let summary = format!("SyncFolder({})", dir.display());
            if !file.is_file() {
                return Ok((None, summary));
            }
            let raw = std::fs::read_to_string(&file)?;
            let payload: CloudSyncPayload =
                serde_json::from_str(&raw).map_err(|e| SyncError::Serde(e.to_string()))?;
            Ok((Some(payload), summary))
        }
        CloudSyncBackend::WebDav {
            url,
            username,
            password,
        } => {
            if url.trim().is_empty() {
                return Err(SyncError::InvalidConfig("WebDAV URL cannot be empty".into()));
            }
            let target = normalize_webdav_url(url);
            let mut headers = Vec::new();
            if !username.is_empty() || !password.is_empty() {
                let cred = base64_encode(format!("{username}:{password}").as_bytes());
                headers.push(("Authorization".to_string(), format!("Basic {cred}")));
            }
            let (status, body) = winhttp_request("GET", &target, &headers, &[])?;
            let summary = format!("WebDAV({target})");
            if status == 404 {
                return Ok((None, summary));
            }
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&body).chars().take(240).collect(),
                });
            }
            if body.is_empty() {
                return Ok((None, summary));
            }
            let payload: CloudSyncPayload =
                serde_json::from_slice(&body).map_err(|e| SyncError::Serde(e.to_string()))?;
            Ok((Some(payload), summary))
        }
        CloudSyncBackend::CustomHttp {
            endpoint,
            bearer_token,
        } => {
            if endpoint.trim().is_empty() {
                return Err(SyncError::InvalidConfig(
                    "CustomHttp endpoint URL cannot be empty".into(),
                ));
            }
            let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
            if !bearer_token.trim().is_empty() {
                headers.push((
                    "Authorization".to_string(),
                    format!("Bearer {}", bearer_token.trim()),
                ));
            }
            let (status, body) = winhttp_request("GET", endpoint, &headers, &[])?;
            let summary = format!("CustomHttp({endpoint})");
            if status == 404 {
                return Ok((None, summary));
            }
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&body).chars().take(240).collect(),
                });
            }
            if body.is_empty() {
                return Ok((None, summary));
            }
            let payload: CloudSyncPayload =
                serde_json::from_slice(&body).map_err(|e| SyncError::Serde(e.to_string()))?;
            Ok((Some(payload), summary))
        }
        CloudSyncBackend::S3 {
            endpoint,
            bucket,
            region,
            access_key,
            secret_key,
            object_key,
        } => {
            let (url, canonical_uri, host) = build_s3_target(endpoint, bucket, object_key)?;
            let headers = sign_s3_v4_headers(
                "GET",
                &host,
                &canonical_uri,
                region,
                access_key,
                secret_key,
                &[],
                None,
            );
            let (status, body) = winhttp_request("GET", &url, &headers, &[])?;
            let summary = format!("S3({bucket}/{object_key})");
            if status == 404 {
                return Ok((None, summary));
            }
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&body).chars().take(240).collect(),
                });
            }
            if body.is_empty() {
                return Ok((None, summary));
            }
            let payload: CloudSyncPayload =
                serde_json::from_slice(&body).map_err(|e| SyncError::Serde(e.to_string()))?;
            Ok((Some(payload), summary))
        }
    }
}

fn push_remote_payload(
    backend: &CloudSyncBackend,
    payload: &CloudSyncPayload,
) -> Result<(), SyncError> {
    let body = serde_json::to_vec_pretty(payload).map_err(|e| SyncError::Serde(e.to_string()))?;
    match backend {
        CloudSyncBackend::Disabled => Err(SyncError::Disabled),
        CloudSyncBackend::SyncFolder { folder_path } => {
            let dir = Path::new(folder_path);
            std::fs::create_dir_all(dir)?;
            let file = dir.join(SYNC_FOLDER_FILENAME);
            write_bytes_atomic(&file, &body)
        }
        CloudSyncBackend::WebDav {
            url,
            username,
            password,
        } => {
            let target = normalize_webdav_url(url);
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !username.is_empty() || !password.is_empty() {
                let cred = base64_encode(format!("{username}:{password}").as_bytes());
                headers.push(("Authorization".to_string(), format!("Basic {cred}")));
            }
            let (status, resp) = winhttp_request("PUT", &target, &headers, &body)?;
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&resp).chars().take(240).collect(),
                });
            }
            Ok(())
        }
        CloudSyncBackend::CustomHttp {
            endpoint,
            bearer_token,
        } => {
            let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
            if !bearer_token.trim().is_empty() {
                headers.push((
                    "Authorization".to_string(),
                    format!("Bearer {}", bearer_token.trim()),
                ));
            }
            let (status, resp) = winhttp_request("PUT", endpoint, &headers, &body)?;
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&resp).chars().take(240).collect(),
                });
            }
            Ok(())
        }
        CloudSyncBackend::S3 {
            endpoint,
            bucket,
            region,
            access_key,
            secret_key,
            object_key,
        } => {
            let (url, canonical_uri, host) = build_s3_target(endpoint, bucket, object_key)?;
            let headers = sign_s3_v4_headers(
                "PUT",
                &host,
                &canonical_uri,
                region,
                access_key,
                secret_key,
                &body,
                Some("application/json"),
            );
            let (status, resp) = winhttp_request("PUT", &url, &headers, &body)?;
            if status >= 400 {
                return Err(SyncError::Http {
                    status,
                    message: String::from_utf8_lossy(&resp).chars().take(240).collect(),
                });
            }
            Ok(())
        }
    }
}

fn normalize_webdav_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.ends_with(".json") {
        trimmed.to_string()
    } else {
        format!("{}/{SYNC_FOLDER_FILENAME}", trimmed.trim_end_matches('/'))
    }
}

fn build_s3_target(
    endpoint: &str,
    bucket: &str,
    object_key: &str,
) -> Result<(String, String, String), SyncError> {
    let ep = endpoint.trim().trim_end_matches('/');
    let b = bucket.trim().trim_matches('/');
    let k = object_key.trim().trim_start_matches('/');
    if ep.is_empty() || b.is_empty() {
        return Err(SyncError::InvalidConfig(
            "S3 endpoint and bucket must not be empty".into(),
        ));
    }
    let key = if k.is_empty() {
        SYNC_FOLDER_FILENAME
    } else {
        k
    };
    let canonical_uri = format!("/{b}/{key}");
    let url = format!("{ep}{canonical_uri}");
    let host = ep
        .strip_prefix("https://")
        .or_else(|| ep.strip_prefix("http://"))
        .unwrap_or(ep)
        .split('/')
        .next()
        .unwrap_or_default()
        .to_string();
    Ok((url, canonical_uri, host))
}

// ============================================================================
// Native Windows WinHTTP Synchronous Client (Delay-Loaded, Zero Idle RAM)
// ============================================================================

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid WinHTTP handle owned by this RAII guard.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn winhttp_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<(u16, Vec<u8>), SyncError> {
    let url_w: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let mut host_buf = vec![0u16; 256];
    let mut path_buf = vec![0u16; 1024];
    let mut extra_buf = vec![0u16; 1024];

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

    // SAFETY: `url_w` is NUL-terminated UTF-16 and output buffers match their lengths.
    unsafe {
        WinHttpCrackUrl(&url_w[..url_w.len() - 1], 0, &mut comps).map_err(|e| {
            SyncError::InvalidConfig(format!("invalid URL '{url}': {e}"))
        })?;
    }

    let host_len = comps.dwHostNameLength as usize;
    let host_str = String::from_utf16_lossy(&host_buf[..host_len]);
    let mut host_w: Vec<u16> = host_buf[..host_len].to_vec();
    host_w.push(0);

    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;
    let mut full_path: Vec<u16> = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path.push(b'/' as u16);
    } else {
        full_path.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        full_path.extend_from_slice(&extra_buf[..extra_len]);
    }
    full_path.push(0);

    let is_https = comps.nScheme == WINHTTP_INTERNET_SCHEME_HTTPS;
    let port = comps.nPort;
    let is_loopback = host_str.eq_ignore_ascii_case("localhost")
        || host_str == "127.0.0.1"
        || host_str == "::1";
    let access_type = if is_loopback {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };

    let agent_w: Vec<u16> = "SwiftPin-Sync/0.1\0".encode_utf16().collect();
    let verb_w: Vec<u16> = method
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: Standard synchronous WinHTTP request flow with RAII handle cleanup.
    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent_w.as_ptr()),
            access_type,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(SyncError::Http {
                status: 0,
                message: "WinHttpOpen failed".into(),
            });
        }
        let session = WinHttpHandle(session);
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 20_000, 30_000);

        let connect = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            return Err(SyncError::Http {
                status: 0,
                message: format!("WinHttpConnect failed for {url}"),
            });
        }
        let connect = WinHttpHandle(connect);

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpOpenRequest(
            connect.0,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(full_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(SyncError::Http {
                status: 0,
                message: "WinHttpOpenRequest failed".into(),
            });
        }
        let request = WinHttpHandle(request);

        for (k, v) in headers {
            let line: Vec<u16> = format!("{k}: {v}\r\n").encode_utf16().collect();
            WinHttpAddRequestHeaders(
                request.0,
                &line,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
            .map_err(|e| SyncError::Http {
                status: 0,
                message: format!("WinHttpAddRequestHeaders failed: {e}"),
            })?;
        }

        let opt_ptr = if body.is_empty() {
            None
        } else {
            Some(body.as_ptr() as *const c_void)
        };
        let body_len = u32::try_from(body.len()).map_err(|_| SyncError::Http {
            status: 0,
            message: "request body exceeds 4 GiB".into(),
        })?;
        WinHttpSendRequest(request.0, None, opt_ptr, body_len, body_len, 0).map_err(|e| {
            SyncError::Http {
                status: 0,
                message: format!("WinHttpSendRequest failed: {e}"),
            }
        })?;

        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| SyncError::Http {
            status: 0,
            message: format!("WinHttpReceiveResponse failed: {e}"),
        })?;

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

        let mut resp_bytes = Vec::new();
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut avail).map_err(|e| SyncError::Http {
                status: status_code as u16,
                message: format!("WinHttpQueryDataAvailable failed: {e}"),
            })?;
            if avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            )
            .map_err(|e| SyncError::Http {
                status: status_code as u16,
                message: format!("WinHttpReadData failed: {e}"),
            })?;
            if read == 0 {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..read as usize]);
        }

        Ok((status_code as u16, resp_bytes))
    }
}

// ============================================================================
// Atomic File Write, Pure-Rust Base64 & AWS SigV4 (SHA-256 / HMAC-SHA256)
// ============================================================================

fn write_bytes_atomic(path: &Path, data: &[u8]) -> Result<(), SyncError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("swiftpin"),
        Uuid::new_v4().simple()
    );
    let tmp_path = path.with_file_name(tmp_name);
    std::fs::write(&tmp_path, data)?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp_path, path)?;
    Ok(())
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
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
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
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
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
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
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut digest = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(64 + 32);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn sign_s3_v4_headers(
    method: &str,
    host: &str,
    canonical_uri: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    payload: &[u8],
    content_type: Option<&str>,
) -> Vec<(String, String)> {
    let now = Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let eff_region = if region.trim().is_empty() {
        "us-east-1"
    } else {
        region.trim()
    };
    let payload_hash = hex_lower(&sha256(payload));

    let mut headers = vec![
        ("x-amz-content-sha256".to_string(), payload_hash.clone()),
        ("x-amz-date".to_string(), amz_date.clone()),
    ];
    if let Some(ct) = content_type {
        headers.push(("Content-Type".to_string(), ct.to_string()));
    }

    if !access_key.trim().is_empty() && !secret_key.trim().is_empty() {
        let canonical_headers = format!(
            "host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n"
        );
        let signed_headers = "host;x-amz-content-sha256;x-amz-date";
        let canonical_request = format!(
            "{method}\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
        );
        let scope = format!("{date_stamp}/{eff_region}/s3/aws4_request");
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
            hex_lower(&sha256(canonical_request.as_bytes()))
        );
        let k_date = hmac_sha256(format!("AWS4{secret_key}").as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, eff_region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"s3");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

        let auth = format!(
            "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
        );
        headers.push(("Authorization".to_string(), auth));
    }

    headers
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn unique_test_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "swiftpin_sync_test_{tag}_{}",
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn portable_conf_diff_export_and_incremental_import() {
        let dir = unique_test_dir("portable");
        let conf_path = dir.join("profile.swiftconf");

        let mut src = AppConfig::default();
        src.appearance.selection_border_width = 9;
        src.screenshot.history_limit = 333;
        // Local-only settings that must be excluded on export:
        src.system.auto_start = true;
        src.system.run_as_admin = true;
        src.save.quick_save.path_template = r"D:\LocalMachineOnly\shot.png".into();

        let exp = export_portable_conf(&src, &conf_path).unwrap();
        assert_eq!(exp.exported_keys, 2);
        assert_eq!(exp.skipped_local_keys, 3);
        let text = std::fs::read_to_string(&conf_path).unwrap();
        assert!(text.contains("selection_border_width"));
        assert!(!text.contains("auto_start"));
        assert!(!text.contains("LocalMachineOnly"));

        // Inject a local-only key directly into the file to ensure import also skips it.
        let mut raw_json: JsonValue = serde_json::from_str(&text).unwrap();
        set_dot_path_in_json(&mut raw_json, "system.auto_start", JsonValue::Bool(true));
        std::fs::write(&conf_path, serde_json::to_string_pretty(&raw_json).unwrap()).unwrap();

        let mut dst = AppConfig::default();
        dst.pin.wheel_zoom_step_percent = 18; // untouched key must remain preserved
        let imp = import_portable_conf(&mut dst, &conf_path).unwrap();
        assert_eq!(imp.merged_keys, 2);
        assert_eq!(imp.skipped_local_keys, 1);
        assert_eq!(dst.appearance.selection_border_width, 9);
        assert_eq!(dst.screenshot.history_limit, 333);
        assert_eq!(dst.pin.wheel_zoom_step_percent, 18);
        assert!(!dst.system.auto_start);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bidirectional_sync_folder_two_devices_and_conflict_resolution() {
        let dir = unique_test_dir("folder_sync");
        let cloud_dir = dir.join("cloud");
        let state_a = dir.join("dev_a").join("sync_state.json");
        let state_b = dir.join("dev_b");
        std::fs::create_dir_all(&cloud_dir).unwrap();

        let backend = CloudSyncBackend::SyncFolder {
            folder_path: cloud_dir.to_string_lossy().into_owned(),
        };

        // Device A changes border width & pushes.
        let mut dev_a = AppConfig::default();
        dev_a.sync.backend = backend.clone();
        dev_a.appearance.selection_border_width = 7;
        dev_a.screenshot.history_limit = 200;
        let rep_a1 = run_cloud_sync(&mut dev_a, &state_a).unwrap();
        assert_eq!(rep_a1.pushed_keys, 2);
        assert_eq!(rep_a1.pulled_keys, 0);

        // Device B starts fresh, edits a different key, and syncs -> pulls A's 2 keys & pushes B's 1 key.
        let mut dev_b = AppConfig::default();
        dev_b.sync.backend = backend.clone();
        dev_b.pin.wheel_zoom_step_percent = 15;
        let rep_b1 = run_cloud_sync(&mut dev_b, &state_b).unwrap();
        assert_eq!(rep_b1.pulled_keys, 2);
        assert_eq!(rep_b1.pushed_keys, 1);
        assert_eq!(dev_b.appearance.selection_border_width, 7);
        assert_eq!(dev_b.screenshot.history_limit, 200);
        assert_eq!(dev_b.pin.wheel_zoom_step_percent, 15);

        // Device A syncs again -> pulls B's `wheel_zoom_step_percent`!
        let rep_a2 = run_cloud_sync(&mut dev_a, &state_a).unwrap();
        assert_eq!(rep_a2.pulled_keys, 1);
        assert_eq!(rep_a2.pushed_keys, 0);
        assert_eq!(dev_a.pin.wheel_zoom_step_percent, 15);

        // Conflict test: both edit `screenshot.history_limit`, Device B has a strictly newer timestamp.
        let base_ts = Utc::now().timestamp_millis() + 10_000;
        dev_a.screenshot.history_limit = 400;
        dev_a
            .sync
            .key_updated_at_ms
            .insert("screenshot.history_limit".into(), base_ts);
        let _ = run_cloud_sync(&mut dev_a, &state_a).unwrap();

        dev_b.screenshot.history_limit = 555;
        dev_b
            .sync
            .key_updated_at_ms
            .insert("screenshot.history_limit".into(), base_ts + 5_000);
        let rep_b_conflict = run_cloud_sync(&mut dev_b, &state_b).unwrap();
        assert_eq!(rep_b_conflict.conflicts_resolved, 1);
        assert_eq!(rep_b_conflict.pushed_keys, 1);

        let rep_a_final = run_cloud_sync(&mut dev_a, &state_a).unwrap();
        assert_eq!(rep_a_final.pulled_keys, 1);
        assert_eq!(dev_a.screenshot.history_limit, 555);

        // Repeated idempotent sync reports 0 pushed & 0 pulled.
        let rep_noop = run_cloud_sync(&mut dev_a, &state_a).unwrap();
        assert_eq!(rep_noop.pushed_keys, 0);
        assert_eq!(rep_noop.pulled_keys, 0);

        // Read-only remote snapshot refresh updates a stale UI AppConfig cleanly.
        let mut stale_ui = AppConfig::default();
        stale_ui.sync.backend = backend;
        let refreshed = apply_remote_snapshot_to_config(&mut stale_ui).unwrap();
        assert!(refreshed >= 3);
        assert_eq!(stale_ui.screenshot.history_limit, 555);
        assert_eq!(stale_ui.appearance.selection_border_width, 7);
        assert_eq!(stale_ui.pin.wheel_zoom_step_percent, 15);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn spawn_loopback_kv_http_server(
        expected_auth: String,
        max_requests: usize,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let store: Arc<Mutex<Option<Vec<u8>>>> = Arc::new(Mutex::new(None));
        let store_clone = Arc::clone(&store);

        let handle = thread::spawn(move || {
            for _ in 0..max_requests {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr_str = String::from_utf8_lossy(&buf[..pos]);
                            for line in hdr_str.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(hend) = header_end {
                        if buf.len() >= hend + content_len {
                            break;
                        }
                    }
                }
                let hend = header_end.unwrap_or(buf.len());
                let hdr_text = String::from_utf8_lossy(&buf[..hend]).into_owned();
                let body = buf[hend..].to_vec();
                let first_line = hdr_text.lines().next().unwrap_or("");
                let method = first_line.split_whitespace().next().unwrap_or("GET");
                let auth_ok = hdr_text.lines().any(|l| {
                    l.split_once(':').is_some_and(|(k, v)| {
                        k.trim().eq_ignore_ascii_case("authorization")
                            && v.trim() == expected_auth
                    })
                });

                let (status_line, resp_body) = if !auth_ok {
                    ("HTTP/1.1 401 Unauthorized", b"unauthorized".to_vec())
                } else if method == "GET" {
                    let guard = store_clone.lock().unwrap();
                    if let Some(data) = guard.as_ref() {
                        ("HTTP/1.1 200 OK", data.clone())
                    } else {
                        ("HTTP/1.1 404 Not Found", Vec::new())
                    }
                } else if method == "PUT" {
                    *store_clone.lock().unwrap() = Some(body);
                    ("HTTP/1.1 200 OK", b"{\"ok\":true}".to_vec())
                } else {
                    ("HTTP/1.1 405 Method Not Allowed", Vec::new())
                };

                let resp = format!(
                    "{status_line}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    resp_body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&resp_body);
                let _ = stream.flush();
            }
        });

        (format!("http://127.0.0.1:{}", addr.port()), handle)
    }

    #[test]
    fn loopback_winhttp_custom_http_and_webdav_roundtrip() {
        let dir = unique_test_dir("http_sync");
        let state_1 = dir.join("http_dev1");
        let state_2 = dir.join("http_dev2");

        // 1. CustomHttp with Bearer Token (3 requests: dev1 GET 404 + PUT 200, dev2 GET 200)
        let (base_url, srv1) = spawn_loopback_kv_http_server("Bearer secret-token-123".into(), 3);
        let endpoint = format!("{base_url}/sync/config");

        let mut dev1 = AppConfig::default();
        dev1.sync.backend = CloudSyncBackend::CustomHttp {
            endpoint: endpoint.clone(),
            bearer_token: "secret-token-123".into(),
        };
        dev1.appearance.selection_border_width = 11;
        let r1 = run_cloud_sync(&mut dev1, &state_1).unwrap();
        assert_eq!(r1.pushed_keys, 1);

        let mut dev2 = AppConfig::default();
        dev2.sync.backend = CloudSyncBackend::CustomHttp {
            endpoint,
            bearer_token: "secret-token-123".into(),
        };
        let r2 = run_cloud_sync(&mut dev2, &state_2).unwrap();
        assert_eq!(r2.pulled_keys, 1);
        assert_eq!(dev2.appearance.selection_border_width, 11);
        srv1.join().unwrap();

        // 2. WebDAV with Basic Auth (3 requests: dev3 GET 404 + PUT 200, dev4 GET 200)
        let expected_basic = format!("Basic {}", base64_encode(b"alice:pass42"));
        let (dav_base, srv2) = spawn_loopback_kv_http_server(expected_basic, 3);
        let state_3 = dir.join("dav_dev3");
        let state_4 = dir.join("dav_dev4");

        let mut dev3 = AppConfig::default();
        dev3.sync.backend = CloudSyncBackend::WebDav {
            url: format!("{dav_base}/dav/swiftpin"),
            username: "alice".into(),
            password: "pass42".into(),
        };
        dev3.screenshot.polyline_corner_radius = 9;
        let r3 = run_cloud_sync(&mut dev3, &state_3).unwrap();
        assert_eq!(r3.pushed_keys, 1);

        let mut dev4 = AppConfig::default();
        dev4.sync.backend = CloudSyncBackend::WebDav {
            url: format!("{dav_base}/dav/swiftpin"),
            username: "alice".into(),
            password: "pass42".into(),
        };
        let r4 = run_cloud_sync(&mut dev4, &state_4).unwrap();
        assert_eq!(r4.pulled_keys, 1);
        assert_eq!(dev4.screenshot.polyline_corner_radius, 9);
        srv2.join().unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }
}
