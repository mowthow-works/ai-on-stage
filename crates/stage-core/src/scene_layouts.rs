//! 場面ごとの配置レイアウト永続ストアおよび正規化・クランプ規則（Issue #6）。
//!
//! - 住人配置アンカー: ステージ領域に対する **キャラクター足元中央**（`x_pct`, `y_pct`）。
//! - スレッド JSONL の `scene_changed` が上演記録の正本であり、本ストア（`scene_layouts.json`）は
//!   「次にその背景場面へ切り替えたときの初期値（既定配置）」を `scene_key` 単位で原子保存する。

use crate::background_cache::is_safe_background_id;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

pub const DEFAULT_BLUR_OVERRIDE: &str = "off";
pub const DEFAULT_LAYOUT_PRESET: &str = "auto_even";
pub const MAX_CAST_PLACEMENTS: usize = 24;
pub const MAX_SAVED_SCENE_LAYOUTS: usize = 96;

fn round3(v: f32) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    (v * 1000.0).round() / 1000.0
}

fn default_scale() -> f32 {
    1.0
}

fn default_z_index() -> i32 {
    1
}

pub const DEFAULT_DISPLAY_MODE: &str = "auto";

fn default_display_mode() -> String {
    DEFAULT_DISPLAY_MODE.to_string()
}

pub fn normalize_display_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bust" => "bust".to_string(),
        "circle" => "circle".to_string(),
        _ => "auto".to_string(),
    }
}

/// ステージ上の住人 1 人分の自由配置データ（足元中央アンカー）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct CastPlacement {
    pub participant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name_hint: Option<String>,
    pub x_pct: f32,
    pub y_pct: f32,
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default = "default_z_index")]
    pub z_index: i32,
    #[serde(default = "default_display_mode")]
    pub display_mode: String,
}

impl CastPlacement {
    pub fn sanitized(mut self) -> Option<Self> {
        let pid: String = self
            .participant_id
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        if pid.is_empty() {
            return None;
        }
        self.participant_id = pid;
        self.display_name_hint = self
            .display_name_hint
            .take()
            .map(|s| s.trim().chars().filter(|c| !c.is_control()).take(48).collect::<String>())
            .filter(|s| !s.is_empty());
        self.x_pct = round3(if self.x_pct.is_finite() { self.x_pct } else { 0.5 }.clamp(0.08, 0.92));
        self.y_pct = round3(if self.y_pct.is_finite() { self.y_pct } else { 0.92 }.clamp(0.24, 0.96));
        self.scale = round3(if self.scale.is_finite() { self.scale } else { 1.0 }.clamp(0.65, 1.80));
        self.z_index = self.z_index.clamp(1, 20);
        self.display_mode = normalize_display_mode(&self.display_mode);
        Some(self)
    }
}

pub fn sanitize_cast_placements(items: Vec<CastPlacement>) -> Vec<CastPlacement> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if out.len() >= MAX_CAST_PLACEMENTS {
            break;
        }
        if let Some(clean) = item.sanitized() {
            if seen.insert(clean.participant_id.clone()) {
                out.push(clean);
            }
        }
    }
    out
}

fn default_log_mode() -> String {
    "dock_right".to_string()
}

fn default_true() -> bool {
    true
}

fn default_dock_size() -> u32 {
    390
}

fn default_float_x() -> f32 {
    0.62
}

fn default_float_y() -> f32 {
    0.08
}

fn default_float_w() -> f32 {
    0.34
}

fn default_float_h() -> f32 {
    0.72
}

/// ログパネルのドッキング／フローティング配置状態。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct LogPanelLayout {
    #[serde(default = "default_log_mode")]
    pub mode: String,
    #[serde(default = "default_true")]
    pub open: bool,
    #[serde(default = "default_dock_size")]
    pub dock_size: u32,
    #[serde(default = "default_float_x")]
    pub float_x_pct: f32,
    #[serde(default = "default_float_y")]
    pub float_y_pct: f32,
    #[serde(default = "default_float_w")]
    pub float_w_pct: f32,
    #[serde(default = "default_float_h")]
    pub float_h_pct: f32,
}

impl Default for LogPanelLayout {
    fn default() -> Self {
        Self {
            mode: default_log_mode(),
            open: true,
            dock_size: default_dock_size(),
            float_x_pct: default_float_x(),
            float_y_pct: default_float_y(),
            float_w_pct: default_float_w(),
            float_h_pct: default_float_h(),
        }
    }
}

impl LogPanelLayout {
    pub fn sanitized(mut self) -> Self {
        self.mode = match self.mode.trim().to_ascii_lowercase().as_str() {
            "dock_left" => "dock_left".to_string(),
            "dock_bottom" => "dock_bottom".to_string(),
            "floating" => "floating".to_string(),
            _ => "dock_right".to_string(),
        };
        self.dock_size = if self.mode == "dock_bottom" {
            self.dock_size.clamp(170, 480)
        } else {
            self.dock_size.clamp(260, 640)
        };
        let fw = if self.float_w_pct.is_finite() {
            self.float_w_pct
        } else {
            0.34
        }
        .clamp(0.22, 0.70);
        let fh = if self.float_h_pct.is_finite() {
            self.float_h_pct
        } else {
            0.72
        }
        .clamp(0.24, 0.85);
        let max_x = (0.98 - fw).max(0.02);
        let max_y = (0.98 - fh).max(0.02);
        let fx = if self.float_x_pct.is_finite() {
            self.float_x_pct
        } else {
            0.62
        }
        .clamp(0.02, max_x);
        let fy = if self.float_y_pct.is_finite() {
            self.float_y_pct
        } else {
            0.08
        }
        .clamp(0.02, max_y);
        self.float_w_pct = round3(fw);
        self.float_h_pct = round3(fh);
        self.float_x_pct = round3(fx);
        self.float_y_pct = round3(fy);
        self
    }
}

pub fn normalize_blur_override(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "off" => Ok("off".to_string()),
        "light" => Ok("light".to_string()),
        "strong" => Ok("strong".to_string()),
        other => Err(format!(
            "不正な blur_override です（off / light / strong のみ許可）: '{}'",
            other
        )),
    }
}

pub fn normalize_layout_preset(raw: &str) -> Result<String, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto_even" => Ok("auto_even".to_string()),
        "auto_spotlight" => Ok("auto_spotlight".to_string()),
        "custom" => Ok("custom".to_string()),
        other => Err(format!(
            "不正な layout_preset です（auto_even / auto_spotlight / custom のみ許可）: '{}'",
            other
        )),
    }
}

pub fn is_valid_scene_key(key: &str) -> bool {
    let Some((kind, bg_id)) = key.split_once(':') else {
        return false;
    };
    matches!(kind, "preset" | "user" | "user_video") && is_safe_background_id(bg_id)
}

fn default_dim_override() -> String {
    "auto".to_string()
}

fn default_blur_override() -> String {
    DEFAULT_BLUR_OVERRIDE.to_string()
}

fn default_speech_mode() -> String {
    "subtitle".to_string()
}

fn default_layout_preset() -> String {
    DEFAULT_LAYOUT_PRESET.to_string()
}

/// 場面キー（`<background_kind>:<background_id>`）ごとに保存する既定レイアウト。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SavedSceneLayout {
    pub scene_key: String,
    #[serde(default = "default_dim_override")]
    pub dim_override: String,
    #[serde(default = "default_blur_override")]
    pub blur_override: String,
    #[serde(default = "default_speech_mode")]
    pub speech_display_mode: String,
    #[serde(default = "default_layout_preset")]
    pub layout_preset: String,
    #[serde(default)]
    pub cast_placements: Vec<CastPlacement>,
    #[serde(default)]
    pub log_layout: LogPanelLayout,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Default)]
struct StoredSceneLayoutsFile {
    schema_version: u32,
    layouts: BTreeMap<String, SavedSceneLayout>,
}

#[derive(Clone, Debug)]
pub struct SceneLayoutStore {
    file_path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl SceneLayoutStore {
    pub fn new(file_path: PathBuf) -> Self {
        Self {
            file_path,
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    fn read_map_locked(&self) -> BTreeMap<String, SavedSceneLayout> {
        let Ok(raw) = fs::read_to_string(&self.file_path) else {
            return BTreeMap::new();
        };
        let Ok(parsed) = serde_json::from_str::<StoredSceneLayoutsFile>(&raw) else {
            return BTreeMap::new();
        };
        parsed
            .layouts
            .into_iter()
            .filter(|(k, _)| is_valid_scene_key(k))
            .collect()
    }

    fn write_map_locked(&self, map: &BTreeMap<String, SavedSceneLayout>) -> Result<(), String> {
        if let Some(parent) = self.file_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("scene_layouts ディレクトリ作成失敗: {}", e))?;
        }
        let payload = StoredSceneLayoutsFile {
            schema_version: 2,
            layouts: map.clone(),
        };
        let json = serde_json::to_string_pretty(&payload)
            .map_err(|e| format!("scene_layouts シリアライズ失敗: {}", e))?;
        let tmp = self.file_path.with_extension(format!(
            "json.tmp.{}",
            Uuid::new_v4().simple()
        ));
        fs::write(&tmp, json.as_bytes())
            .map_err(|e| format!("scene_layouts 一時ファイル書き込み失敗: {}", e))?;
        if let Err(e) = fs::rename(&tmp, &self.file_path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("scene_layouts 原子置換失敗: {}", e));
        }
        Ok(())
    }

    pub fn list(&self) -> BTreeMap<String, SavedSceneLayout> {
        let Ok(_g) = self.lock.lock() else {
            return BTreeMap::new();
        };
        self.read_map_locked()
    }

    pub fn upsert(&self, mut entry: SavedSceneLayout) -> Result<SavedSceneLayout, String> {
        let key = entry.scene_key.trim().to_string();
        if !is_valid_scene_key(&key) {
            return Err(format!("不正な scene_key です: '{}'", key));
        }
        entry.scene_key = key.clone();
        entry.dim_override = match entry.dim_override.trim().to_ascii_lowercase().as_str() {
            "auto" => "auto".to_string(),
            "light" => "light".to_string(),
            "strong" => "strong".to_string(),
            "off" => "off".to_string(),
            other => {
                return Err(format!("不正な dim_override です: '{}'", other));
            }
        };
        entry.blur_override = normalize_blur_override(&entry.blur_override)?;
        entry.speech_display_mode =
            match entry.speech_display_mode.trim().to_ascii_lowercase().as_str() {
                "bubble" => "bubble".to_string(),
                "subtitle" => "subtitle".to_string(),
                other => {
                    return Err(format!("不正な speech_display_mode です: '{}'", other));
                }
            };
        entry.layout_preset = normalize_layout_preset(&entry.layout_preset)?;
        entry.cast_placements = sanitize_cast_placements(entry.cast_placements);
        entry.log_layout = entry.log_layout.sanitized();
        entry.updated_at = chrono::Local::now().to_rfc3339();

        let _g = self
            .lock
            .lock()
            .map_err(|_| "scene_layouts mutex poisoned".to_string())?;
        let mut map = self.read_map_locked();
        if !map.contains_key(&key) && map.len() >= MAX_SAVED_SCENE_LAYOUTS {
            if let Some(oldest_key) = map
                .iter()
                .min_by(|a, b| a.1.updated_at.cmp(&b.1.updated_at))
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(key, entry.clone());
        self.write_map_locked(&map)?;
        Ok(entry)
    }

    pub fn delete(&self, scene_key: &str) -> Result<bool, String> {
        let key = scene_key.trim();
        if !is_valid_scene_key(key) {
            return Err(format!("不正な scene_key です: '{}'", key));
        }
        let _g = self
            .lock
            .lock()
            .map_err(|_| "scene_layouts mutex poisoned".to_string())?;
        let mut map = self.read_map_locked();
        let removed = map.remove(key).is_some();
        if removed {
            self.write_map_locked(&map)?;
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_clamps_and_resets_scene_layouts_per_scene_key() {
        let path = std::env::temp_dir().join(format!(
            "aionstage_scene_layouts_{}.json",
            Uuid::new_v4().simple()
        ));
        let store = SceneLayoutStore::new(path.clone());

        // 不正 scene_key は fail-closed 拒否
        assert!(store
            .upsert(SavedSceneLayout {
                scene_key: "../evil".to_string(),
                dim_override: "auto".to_string(),
                blur_override: "off".to_string(),
                speech_display_mode: "subtitle".to_string(),
                layout_preset: "custom".to_string(),
                cast_placements: vec![],
                log_layout: LogPanelLayout::default(),
                updated_at: String::new(),
            })
            .is_err());

        // 範囲外の座標・倍率・ログ幅は安全域へクランプされて永続化される
        let saved = store
            .upsert(SavedSceneLayout {
                scene_key: "preset:preset_warm_lounge".to_string(),
                dim_override: "light".to_string(),
                blur_override: "light".to_string(),
                speech_display_mode: "bubble".to_string(),
                layout_preset: "custom".to_string(),
                cast_placements: vec![
                    CastPlacement {
                        participant_id: "p_mio".to_string(),
                        display_name_hint: Some("ミオ".to_string()),
                        x_pct: -0.5,
                        y_pct: 1.5,
                        scale: 5.0,
                        z_index: 99,
                        display_mode: "invalid_mode".to_string(),
                    },
                    CastPlacement {
                        participant_id: "p_lucky".to_string(),
                        display_name_hint: Some("ラッキー".to_string()),
                        x_pct: 0.72,
                        y_pct: 0.92,
                        scale: 1.1,
                        z_index: 5,
                        display_mode: "bust".to_string(),
                    },
                ],
                log_layout: LogPanelLayout {
                    mode: "floating".to_string(),
                    open: true,
                    dock_size: 100,
                    float_x_pct: 0.99,
                    float_y_pct: 0.99,
                    float_w_pct: 0.35,
                    float_h_pct: 0.50,
                },
                updated_at: String::new(),
            })
            .unwrap();

        assert_eq!(saved.cast_placements[0].x_pct, 0.08);
        assert_eq!(saved.cast_placements[0].y_pct, 0.96);
        assert_eq!(saved.cast_placements[0].scale, 1.8);
        assert_eq!(saved.cast_placements[0].z_index, 20);
        assert_eq!(saved.cast_placements[0].display_mode, "auto");
        assert_eq!(saved.cast_placements[1].display_mode, "bust");
        assert!(saved.log_layout.float_x_pct + saved.log_layout.float_w_pct <= 0.981);

        // 旧JSON（display_mode フィールド省略）の後方互換デシリアライズ確認
        let legacy: CastPlacement = serde_json::from_str(
            r#"{"participant_id":"p_old","x_pct":0.5,"y_pct":0.9,"scale":1.0,"z_index":2}"#,
        )
        .unwrap();
        assert_eq!(legacy.display_mode, "auto");

        // 再生成（アプリ再起動相当）でも場面別にそのまま読み戻せる
        let reloaded_store = SceneLayoutStore::new(path.clone());
        let list = reloaded_store.list();
        assert_eq!(list.len(), 1);
        assert_eq!(
            list.get("preset:preset_warm_lounge").unwrap().log_layout.mode,
            "floating"
        );

        // リセット（削除）
        assert!(reloaded_store.delete("preset:preset_warm_lounge").unwrap());
        assert!(reloaded_store.list().is_empty());

        let _ = fs::remove_file(&path);
    }
}
