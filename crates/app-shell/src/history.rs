//! Disk-backed 100-item Screenshot History (0 raw RGBA bitmaps held in RAM!),
//! 100-item Region History, Quick-Save / Auto-Save (all 7 triggers + N-day cleanup),
//! and Windows Registry/Task-Scheduler shell integration (Explorer menu, Auto-Start, `swiftpin://`).

use core_types::config::{
    AutoSaveSettings, ExplorerContextMenuMode, NameConflictPolicy, SaveSettings,
};
use core_types::{
    expand_path_template, AnnotationScene, AppConfig, BgraFrame, CaptureRegion, ExportFormat,
    ExportOptions, PhysicalRect, RgbaFrame, ShotAction, TemplateContext,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
};

/// Standard local data paths for SwiftPin (supports both Installed and Portable layouts).
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub sync_state_file: PathBuf,
    pub pins_session_file: PathBuf,
    pub history_dir: PathBuf,
    pub regions_file: PathBuf,
    pub temp_dir: PathBuf,
    pub recovery_dir: PathBuf,
}

impl AppPaths {
    pub fn discover() -> Self {
        let portable_root = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|dir| dir.join("portable.flag").exists() || dir.join("config.toml").exists());

        let root = portable_root.unwrap_or_else(|| {
            let base = std::env::var("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|_| std::env::temp_dir());
            base.join("SwiftPin")
        });
        Self::from_root(root)
    }

    pub fn from_root(root: PathBuf) -> Self {
        Self {
            config_file: root.join("config.toml"),
            sync_state_file: root.join("sync_state.json"),
            pins_session_file: root.join("pins.json"),
            history_dir: root.join("history"),
            regions_file: root.join("regions.json"),
            temp_dir: root.join("temp"),
            recovery_dir: root.join("recovery"),
            root,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(&self.history_dir)?;
        fs::create_dir_all(&self.temp_dir)?;
        fs::create_dir_all(&self.recovery_dir)?;
        Ok(())
    }

    pub fn load_config(&self) -> AppConfig {
        let mut cfg = match fs::read_to_string(&self.config_file) {
            Ok(txt) => AppConfig::from_toml_str(&txt).unwrap_or_default(),
            Err(_) => AppConfig::default(),
        };
        let migrated_prtsc = cfg.shortcuts.ensure_default_prtsc_action();
        let migrated_rec = cfg.shortcuts.ensure_default_record_actions();
        if (migrated_prtsc || migrated_rec) && self.config_file.exists() {
            let _ = self.save_config(&cfg);
        }
        cfg
    }

    pub fn save_config(&self, config: &AppConfig) -> Result<(), String> {
        let _ = fs::create_dir_all(&self.root);
        let toml_text = config
            .to_toml_string()
            .map_err(|e| format!("序列化配置文件失败: {e}"))?;
        let tmp = self.config_file.with_extension("toml.tmp");
        fs::write(&tmp, toml_text).map_err(|e| format!("写入临时配置文件失败: {e}"))?;
        fs::rename(&tmp, &self.config_file).map_err(|e| format!("替换配置文件失败: {e}"))?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntryMeta {
    pub id: String,
    pub created_at_ms: i64,
    pub region: CaptureRegion,
    pub image_path: PathBuf,
    pub scene_path: PathBuf,
}

struct ScreenshotHistoryInner {
    dir: PathBuf,
    index_path: PathBuf,
    entries: VecDeque<HistoryEntryMeta>,
    loaded: bool,
    cursor: Option<usize>,
    limit: usize,
}

impl ScreenshotHistoryInner {
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.entries = fs::read_to_string(&self.index_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
    }

    fn prune_excess(&mut self) {
        while self.entries.len() > self.limit {
            if let Some(old) = self.entries.pop_front() {
                let _ = fs::remove_file(&old.image_path);
                let _ = fs::remove_file(&old.scene_path);
            }
        }
    }

    fn persist_index(&self) {
        let _ = fs::create_dir_all(&self.dir);
        if let Ok(json) = serde_json::to_string_pretty(&self.entries) {
            let _ = fs::write(&self.index_path, json);
        }
    }

    fn load_entry(&self, idx: usize) -> Option<(BgraFrame, CaptureRegion, AnnotationScene)> {
        let meta = self.entries.get(idx)?;
        let png_bytes = fs::read(&meta.image_path).ok()?;
        let frame = decode_png_bgra(&png_bytes)?;
        let scene: AnnotationScene = fs::read_to_string(&meta.scene_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Some((frame, meta.region.clone(), scene))
    }
}

/// Disk-backed compressed screenshot history (`< 20 KB` RAM for 100 entries, **0 startup I/O**).
///
/// Lazy-loads `index.json` on first access so dormant tray idle consumes 0 disk reads / JSON
/// allocations. Cheaply `Clone`-able (`Arc<Mutex<...>>`) so background I/O workers can persist
/// compressed PNGs off the UI thread without stalling `Enter` copy.
#[derive(Clone)]
pub struct ScreenshotHistory {
    inner: Arc<Mutex<ScreenshotHistoryInner>>,
}

impl ScreenshotHistory {
    /// Create a lazy handle to disk-backed history (performs ZERO disk I/O until first access).
    pub fn load(dir: PathBuf, limit: u32) -> Self {
        let index_path = dir.join("index.json");
        Self {
            inner: Arc::new(Mutex::new(ScreenshotHistoryInner {
                dir,
                index_path,
                entries: VecDeque::new(),
                loaded: false,
                cursor: None,
                limit: limit as usize,
            })),
        }
    }

    /// Returns `true` if `index.json` has been lazily loaded from disk.
    pub fn is_loaded(&self) -> bool {
        self.inner.lock().loaded
    }

    pub fn set_limit(&mut self, limit: u32) {
        let mut inner = self.inner.lock();
        inner.limit = limit as usize;
        if inner.loaded {
            inner.prune_excess();
            inner.persist_index();
        }
    }

    pub fn len(&self) -> usize {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        inner.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Persist a new capture (compressed PNG + editable JSON `AnnotationScene`) to disk.
    pub fn push(
        &mut self,
        frame: &RgbaFrame,
        region: &CaptureRegion,
        scene: &AnnotationScene,
    ) -> Result<(), String> {
        self.push_frame(frame, region, scene)
    }

    /// Thread-safe `&self` variant suitable for background I/O workers (encodes PNG outside lock).
    pub fn push_frame(
        &self,
        frame: &RgbaFrame,
        region: &CaptureRegion,
        scene: &AnnotationScene,
    ) -> Result<(), String> {
        let (dir, limit) = {
            let inner = self.inner.lock();
            (inner.dir.clone(), inner.limit)
        };
        if limit == 0 {
            return Ok(());
        }
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let id = uuid::Uuid::now_v7().to_string();
        let image_path = dir.join(format!("{id}.png"));
        let scene_path = dir.join(format!("{id}.scene.json"));

        let png_opts = ExportOptions {
            format: ExportFormat::Png,
            ..ExportOptions::default()
        };
        render_canvas::export_image_to_file(&image_path, frame, None, &png_opts)
            .map_err(|e| format!("保存截图历史 PNG 失败: {e}"))?;
        let scene_json = serde_json::to_string(scene).map_err(|e| e.to_string())?;
        fs::write(&scene_path, scene_json).map_err(|e| e.to_string())?;

        self.record_written_entry(id, region, image_path, scene_path);
        Ok(())
    }

    /// Persist a new capture using ALREADY-ENCODED PNG bytes (eliminates redundant PNG encoding!).
    pub fn push_preencoded_png(
        &self,
        png_bytes: &[u8],
        region: &CaptureRegion,
        scene: &AnnotationScene,
    ) -> Result<(), String> {
        let (dir, limit) = {
            let inner = self.inner.lock();
            (inner.dir.clone(), inner.limit)
        };
        if limit == 0 {
            return Ok(());
        }
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let id = uuid::Uuid::now_v7().to_string();
        let image_path = dir.join(format!("{id}.png"));
        let scene_path = dir.join(format!("{id}.scene.json"));

        fs::write(&image_path, png_bytes).map_err(|e| format!("保存截图历史 PNG 失败: {e}"))?;
        let scene_json = serde_json::to_string(scene).map_err(|e| e.to_string())?;
        fs::write(&scene_path, scene_json).map_err(|e| e.to_string())?;

        self.record_written_entry(id, region, image_path, scene_path);
        Ok(())
    }

    fn record_written_entry(
        &self,
        id: String,
        region: &CaptureRegion,
        image_path: PathBuf,
        scene_path: PathBuf,
    ) {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        inner.entries.push_back(HistoryEntryMeta {
            id,
            created_at_ms: now_unix_ms(),
            region: region.clone(),
            image_path,
            scene_path,
        });
        inner.cursor = None;
        inner.prune_excess();
        inner.persist_index();
    }

    /// Navigate backward (`,`) through saved history, lazily decoding the selected PNG & scene.
    pub fn step_prev(&mut self) -> Option<(BgraFrame, CaptureRegion, AnnotationScene)> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        if inner.entries.is_empty() {
            return None;
        }
        let next_idx = match inner.cursor {
            None => inner.entries.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        inner.cursor = Some(next_idx);
        inner.load_entry(next_idx)
    }

    /// Navigate forward (`.`) through saved history.
    pub fn step_next(&mut self) -> Option<(BgraFrame, CaptureRegion, AnnotationScene)> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        let cur = inner.cursor?;
        if cur + 1 >= inner.entries.len() {
            return None;
        }
        let next_idx = cur + 1;
        inner.cursor = Some(next_idx);
        inner.load_entry(next_idx)
    }

    pub fn clear(&mut self) {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        for meta in inner.entries.drain(..) {
            let _ = fs::remove_file(&meta.image_path);
            let _ = fs::remove_file(&meta.scene_path);
        }
        inner.cursor = None;
        inner.persist_index();
    }

    /// Load an entry by reverse chronological offset (`0` = most recent, `1` = second newest, ...).
    pub fn load_recent_rgba(&self, rev_index: usize) -> Option<(RgbaFrame, AnnotationScene)> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        if rev_index >= inner.entries.len() {
            return None;
        }
        let idx = inner.entries.len() - 1 - rev_index;
        let (bgra, _, scene) = inner.load_entry(idx)?;
        Some((bgra.to_rgba(), scene))
    }
}

struct RegionHistoryInner {
    file: PathBuf,
    regions: VecDeque<PhysicalRect>,
    loaded: bool,
    cursor: Option<usize>,
    limit: usize,
}

impl RegionHistoryInner {
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.regions = fs::read_to_string(&self.file)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        self.prune_excess();
    }

    fn prune_excess(&mut self) {
        if self.regions.len() > self.limit {
            self.regions.drain(..self.regions.len() - self.limit);
            self.cursor = None;
            self.save();
        }
    }

    fn save(&self) {
        if let Some(p) = self.file.parent() {
            let _ = fs::create_dir_all(p);
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.regions) {
            let _ = fs::write(&self.file, json);
        }
    }
}

/// 100-item Region History (`R` / `Shift+R` & `SpRectLastShotRect`, **0 startup I/O**).
pub struct RegionHistory {
    inner: Mutex<RegionHistoryInner>,
}

impl RegionHistory {
    /// Create a lazy handle to `regions.json` (performs ZERO disk I/O until first access).
    pub fn load(file: PathBuf, limit: u32) -> Self {
        Self {
            inner: Mutex::new(RegionHistoryInner {
                file,
                regions: VecDeque::new(),
                loaded: false,
                cursor: None,
                limit: limit as usize,
            }),
        }
    }

    /// Returns `true` if `regions.json` has been lazily loaded from disk.
    pub fn is_loaded(&self) -> bool {
        self.inner.lock().loaded
    }

    pub fn set_limit(&mut self, limit: u32) {
        let mut inner = self.inner.lock();
        inner.limit = limit as usize;
        inner.prune_excess();
    }

    pub fn push(&mut self, rect: PhysicalRect) {
        let mut inner = self.inner.lock();
        if inner.limit == 0 || rect.is_empty() {
            return;
        }
        inner.ensure_loaded();
        if inner.regions.back() == Some(&rect) {
            inner.cursor = None;
            return;
        }
        inner.regions.push_back(rect);
        let limit = inner.limit;
        while inner.regions.len() > limit {
            inner.regions.pop_front();
        }
        inner.cursor = None;
        inner.save();
    }

    pub fn last(&self) -> Option<PhysicalRect> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        inner.regions.back().copied()
    }

    pub fn len(&self) -> usize {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        inner.regions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Fetch a historical region by reverse chronological offset (`0` = most recent).
    pub fn get_recent(&self, rev_index: usize) -> Option<PhysicalRect> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        if rev_index >= inner.regions.len() {
            return None;
        }
        let idx = inner.regions.len() - 1 - rev_index;
        inner.regions.get(idx).copied()
    }

    pub fn step_prev(&mut self) -> Option<PhysicalRect> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        if inner.regions.is_empty() {
            return None;
        }
        let idx = match inner.cursor {
            None => inner.regions.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        inner.cursor = Some(idx);
        inner.regions.get(idx).copied()
    }

    pub fn step_next(&mut self) -> Option<PhysicalRect> {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        let cur = inner.cursor?;
        if cur + 1 >= inner.regions.len() {
            return None;
        }
        let idx = cur + 1;
        inner.cursor = Some(idx);
        inner.regions.get(idx).copied()
    }

    pub fn clear(&mut self) {
        let mut inner = self.inner.lock();
        inner.ensure_loaded();
        inner.regions.clear();
        inner.cursor = None;
        inner.save();
    }
}

/// Expand a save path template and resolve filename collisions cleanly.
pub fn resolve_save_path(
    template: &str,
    ctx: &TemplateContext,
    conflict: NameConflictPolicy,
) -> PathBuf {
    let raw = expand_path_template(template, ctx);
    let candidate = PathBuf::from(&raw);
    if conflict == NameConflictPolicy::Overwrite || !candidate.exists() {
        return candidate;
    }
    let parent = candidate.parent().unwrap_or_else(|| Path::new("."));
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("SwiftPin");
    let ext = candidate.extension().and_then(|s| s.to_str());
    for n in 1..=9999u32 {
        let next = match ext {
            Some(e) => parent.join(format!("{stem}_{n}.{e}")),
            None => parent.join(format!("{stem}_{n}")),
        };
        if !next.exists() {
            return next;
        }
    }
    candidate
}

/// Determine whether a given `ShotAction` triggers Auto-Save under `AutoSaveSettings`.
pub fn should_auto_save_for_action(settings: &AutoSaveSettings, action: ShotAction) -> bool {
    if !settings.enabled {
        return false;
    }
    match action {
        ShotAction::Copy => settings.trigger_on_copy,
        ShotAction::Pin => settings.trigger_on_pin,
        ShotAction::CopyOcrText => settings.trigger_on_ocr,
        ShotAction::Translate => settings.trigger_on_translate,
        ShotAction::Save | ShotAction::QuickSave => settings.trigger_on_save,
        ShotAction::LongShot => settings.trigger_on_long_shot,
        ShotAction::Edit | ShotAction::ImageEdit => settings.trigger_on_image_edit,
        _ => false,
    }
}

/// Execute Auto-Save (if triggered by `action`) and prune auto-saved files older than `auto_clean_days`.
pub fn maybe_auto_save(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    action: ShotAction,
    save_settings: &SaveSettings,
    ctx: &TemplateContext,
) -> Result<Option<PathBuf>, String> {
    maybe_auto_save_with_png_bytes(frame, scene, None, action, save_settings, ctx)
}

/// Execute Auto-Save, optionally reusing `preencoded_png` bytes when target format is PNG and
/// `write_exif` is disabled (avoids encoding a full 4K PNG a second time!).
pub fn maybe_auto_save_with_png_bytes(
    frame: &RgbaFrame,
    scene: Option<&AnnotationScene>,
    preencoded_png: Option<&[u8]>,
    action: ShotAction,
    save_settings: &SaveSettings,
    ctx: &TemplateContext,
) -> Result<Option<PathBuf>, String> {
    if !should_auto_save_for_action(&save_settings.auto_save, action) {
        return Ok(None);
    }
    let path = resolve_save_path(
        &save_settings.auto_save.path_template,
        ctx,
        save_settings.auto_save.conflict_policy,
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let format = format_from_path(&path).unwrap_or(ExportFormat::Png);
    if format == ExportFormat::Png
        && !save_settings.write_exif
        && scene.is_none()
        && let Some(bytes) = preencoded_png
    {
        fs::write(&path, bytes).map_err(|e| format!("自动保存失败: {e}"))?;
    } else {
        let opts = ExportOptions {
            format,
            quality: save_settings.image_quality,
            write_exif: save_settings.write_exif,
            ..ExportOptions::default()
        };
        render_canvas::export_image_to_file(&path, frame, scene, &opts)
            .map_err(|e| format!("自动保存失败: {e}"))?;
    }

    if save_settings.auto_save.auto_clean_enabled {
        if let Some(dir) = path.parent() {
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("png");
            let _ = cleanup_old_files(dir, ext, save_settings.auto_save.auto_clean_days);
        }
    }
    Ok(Some(path))
}

/// Delete files in `dir` matching `extension` whose modified time is older than `max_age_days`.
pub fn cleanup_old_files(dir: &Path, extension: &str, max_age_days: u16) -> usize {
    let days = (max_age_days.clamp(1, 365)) as u64;
    let cutoff = SystemTime::now()
        .checked_sub(Duration::from_secs(days * 86_400))
        .unwrap_or(UNIX_EPOCH);
    let target_ext = extension.to_ascii_lowercase();
    let mut deleted = 0usize;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let ext_matches = p
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case(&target_ext));
            if !ext_matches {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if let Ok(modified) = meta.modified() {
                    if modified < cutoff && fs::remove_file(&p).is_ok() {
                        deleted += 1;
                    }
                }
            }
        }
    }
    deleted
}

pub fn format_from_path(path: &Path) -> Option<ExportFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(ExportFormat::Png),
        "jpg" | "jpeg" => Some(ExportFormat::Jpg),
        "bmp" => Some(ExportFormat::Bmp),
        "webp" => Some(ExportFormat::Webp),
        "avif" => Some(ExportFormat::Avif),
        "tif" | "tiff" => Some(ExportFormat::Tiff),
        "svg" => Some(ExportFormat::Svg),
        "pdf" => Some(ExportFormat::Pdf),
        _ => None,
    }
}

// ============================================================================
// Windows Shell Integration (HKCU Registry & Scheduled Task — Zero UAC for HKCU)
// ============================================================================

/// Register or remove Windows Explorer right-click "Pin with SwiftPin" menu under `HKCU\Software\Classes`.
pub fn apply_explorer_context_menu(
    mode: ExplorerContextMenuMode,
    exe_path: &Path,
) -> Result<(), String> {
    let img_key = r"Software\Classes\SystemFileAssociations\image\shell\SwiftPinPin";
    let all_key = r"Software\Classes\*\shell\SwiftPinPin";
    reg_delete_tree_hkcu(img_key);
    reg_delete_tree_hkcu(all_key);

    let target = match mode {
        ExplorerContextMenuMode::Disabled => return Ok(()),
        ExplorerContextMenuMode::ImagesOnly => img_key,
        ExplorerContextMenuMode::AllFiles => all_key,
    };
    let exe_str = exe_path.to_string_lossy();
    reg_set_sz_hkcu(target, "", "使用点影贴图")?;
    reg_set_sz_hkcu(target, "Icon", &format!("\"{exe_str}\",0"))?;
    let cmd = format!("\"{exe_str}\" --pin-file \"%1\"");
    reg_set_sz_hkcu(&format!(r"{target}\command"), "", &cmd)?;
    Ok(())
}

/// Configure Launch-at-Startup (`HKCU\...\Run` or `schtasks` `SwiftPin (Run As Admin)`).
pub fn apply_auto_start(
    enabled: bool,
    run_as_admin: bool,
    exe_path: &Path,
) -> Result<(), String> {
    let run_key = r"Software\Microsoft\Windows\CurrentVersion\Run";
    let task_name = "SwiftPin (Run As Admin)";
    let exe_str = exe_path.to_string_lossy();

    if !enabled {
        reg_delete_value_hkcu(run_key, "SwiftPin");
        let _ = Command::new("schtasks")
            .args(["/Delete", "/TN", task_name, "/F"])
            .output();
        return Ok(());
    }

    if run_as_admin {
        reg_delete_value_hkcu(run_key, "SwiftPin");
        let out = Command::new("schtasks")
            .args([
                "/Create",
                "/TN",
                task_name,
                "/SC",
                "ONLOGON",
                "/RL",
                "HIGHEST",
                "/TR",
                &format!("\"{exe_str}\""),
                "/F",
            ])
            .output()
            .map_err(|e| format!("调用计划任务失败（schtasks）: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "创建开机自启计划任务失败: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    } else {
        let _ = Command::new("schtasks")
            .args(["/Delete", "/TN", task_name, "/F"])
            .output();
        reg_set_sz_hkcu(run_key, "SwiftPin", &format!("\"{exe_str}\""))?;
    }
    Ok(())
}

/// Register the `swiftpin://` URL protocol handler under `HKCU\Software\Classes\swiftpin`.
pub fn register_url_scheme(exe_path: &Path) -> Result<(), String> {
    let base = r"Software\Classes\swiftpin";
    let exe_str = exe_path.to_string_lossy();
    reg_set_sz_hkcu(base, "", "URL:Pip 点影协议")?;
    reg_set_sz_hkcu(base, "URL Protocol", "")?;
    reg_set_sz_hkcu(&format!(r"{base}\DefaultIcon"), "", &format!("\"{exe_str}\",0"))?;
    reg_set_sz_hkcu(
        &format!(r"{base}\shell\open\command"),
        "",
        &format!("\"{exe_str}\" --url \"%1\""),
    )?;
    Ok(())
}

fn reg_set_sz_hkcu(subkey: &str, value_name: &str, data: &str) -> Result<(), String> {
    unsafe {
        let sub_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        let status = RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), &mut hkey);
        if status.is_err() {
            return Err(format!("创建注册表项失败 ({subkey}): {status:?}"));
        }
        let val_w = to_wide(value_name);
        let data_w = to_wide(data);
        let bytes = std::slice::from_raw_parts(data_w.as_ptr() as *const u8, data_w.len() * 2);
        let res = RegSetValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            Some(0),
            REG_SZ,
            Some(bytes),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() {
            Err(format!("写入注册表值失败 ({subkey}\\{value_name}): {res:?}"))
        } else {
            Ok(())
        }
    }
}

fn reg_delete_tree_hkcu(subkey: &str) {
    unsafe {
        let sub_w = to_wide(subkey);
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()));
    }
}

fn reg_delete_value_hkcu(subkey: &str, value_name: &str) {
    unsafe {
        let sub_w = to_wide(subkey);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_ok()
        {
            let val_w = to_wide(value_name);
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
            let _ = RegCloseKey(hkey);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn decode_png_bgra(bytes: &[u8]) -> Option<BgraFrame> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let w = info.width;
    let h = info.height;
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    match info.color_type {
        png::ColorType::Rgba => {
            for (s, d) in buf[..info.buffer_size()]
                .chunks_exact(4)
                .zip(bgra.chunks_exact_mut(4))
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        png::ColorType::Rgb => {
            for (s, d) in buf[..info.buffer_size()]
                .chunks_exact(3)
                .zip(bgra.chunks_exact_mut(4))
            {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        _ => return None,
    }
    BgraFrame::from_vec(w, h, w * 4, bgra)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::RgbaColor;

    #[test]
    fn disk_backed_history_and_autosave_conflict_resolution() {
        let tmp = std::env::temp_dir().join(format!("swiftpin_hist_test_{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(tmp.clone());
        paths.ensure_dirs().unwrap();

        let mut hist = ScreenshotHistory::load(paths.history_dir.clone(), 2);
        let f1 = RgbaFrame::new_solid(16, 12, RgbaColor::BRAND_BLUE);
        let f2 = RgbaFrame::new_solid(16, 12, RgbaColor::rgb(255, 0, 0));
        let f3 = RgbaFrame::new_solid(16, 12, RgbaColor::rgb(0, 255, 0));
        let r = CaptureRegion::from_rect(PhysicalRect::new(0, 0, 16, 12));
        let scene = AnnotationScene::default();

        hist.push(&f1, &r, &scene).unwrap();
        hist.push(&f2, &r, &scene).unwrap();
        hist.push(&f3, &r, &scene).unwrap();
        assert_eq!(hist.len(), 2); // Pruned oldest beyond limit 2!

        let (loaded, _, _) = hist.step_prev().unwrap();
        assert_eq!(loaded.pixel_at(0, 0), Some(RgbaColor::rgb(0, 255, 0)));
        let (loaded2, _, _) = hist.step_prev().unwrap();
        assert_eq!(loaded2.pixel_at(0, 0), Some(RgbaColor::rgb(255, 0, 0)));

        // Auto-save with conflict suffixing
        let mut save_cfg = SaveSettings::default();
        save_cfg.auto_save.enabled = true;
        save_cfg.auto_save.path_template = format!(r"{}\shot.png", paths.temp_dir.display());
        let ctx = TemplateContext::default();
        let p1 = maybe_auto_save(&f1, None, ShotAction::Copy, &save_cfg, &ctx)
            .unwrap()
            .unwrap();
        let p2 = maybe_auto_save(&f2, None, ShotAction::Copy, &save_cfg, &ctx)
            .unwrap()
            .unwrap();
        assert_ne!(p1, p2);
        assert!(p1.exists() && p2.exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn screenshot_and_region_history_lazy_load_on_first_access() {
        let tmp = std::env::temp_dir().join(format!("swiftpin_lazy_hist_{}", uuid::Uuid::new_v4()));
        let paths = AppPaths::from_root(tmp.clone());
        paths.ensure_dirs().unwrap();

        let f1 = RgbaFrame::new_solid(8, 8, RgbaColor::rgb(12, 34, 56));
        let r = CaptureRegion::from_rect(PhysicalRect::new(10, 20, 8, 8));
        let scene = AnnotationScene::default();

        // Populate initial disk state
        {
            let mut sh = ScreenshotHistory::load(paths.history_dir.clone(), 10);
            assert!(!sh.is_loaded());
            sh.push(&f1, &r, &scene).unwrap();
            assert!(sh.is_loaded());

            let mut rh = RegionHistory::load(paths.regions_file.clone(), 10);
            assert!(!rh.is_loaded());
            rh.push(PhysicalRect::new(10, 20, 8, 8));
            assert!(rh.is_loaded());
        }

        // Re-open: MUST stay unloaded (0 disk reads) until first access!
        let sh2 = ScreenshotHistory::load(paths.history_dir.clone(), 10);
        assert!(!sh2.is_loaded(), "ScreenshotHistory must NOT read disk eagerly at startup");
        assert_eq!(sh2.len(), 1);
        assert!(sh2.is_loaded());

        let rh2 = RegionHistory::load(paths.regions_file.clone(), 10);
        assert!(!rh2.is_loaded(), "RegionHistory must NOT read disk eagerly at startup");
        assert_eq!(rh2.last(), Some(PhysicalRect::new(10, 20, 8, 8)));
        assert!(rh2.is_loaded());

        let _ = fs::remove_dir_all(&tmp);
    }
}
