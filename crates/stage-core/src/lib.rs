pub mod background_cache;
pub mod emotion;
pub mod export_html;
pub mod prefix;
pub mod pushed_audio;
pub mod rate_pacer;
pub mod scene_layouts;
pub mod stop_reason;
pub mod store;
pub mod timeline;

use std::path::PathBuf;

pub const EVENT_VERSION: u32 = 1;
pub const DEFAULT_MAX_ROUNDS: u32 = 20;
pub const MIN_MAX_ROUNDS: u32 = 1;
pub const MAX_MAX_ROUNDS: u32 = 50;

/// Desktop Mascot とは完全に独立した AI on Stage 専用データルートを返す。
pub fn default_data_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let trimmed = local_app_data.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("AIonStage");
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join(".local")
                .join("share")
                .join("ai-on-stage");
        }
    }
    std::env::temp_dir().join("ai-on-stage")
}

pub fn default_threads_dir() -> PathBuf {
    default_data_root().join("threads")
}

pub fn default_logs_dir() -> PathBuf {
    default_data_root().join("logs")
}

pub fn default_mcp_info_path() -> PathBuf {
    default_data_root().join("mcp_server.json")
}

pub fn default_adapters_path() -> PathBuf {
    default_data_root().join("adapters.json")
}

pub fn default_exports_dir() -> PathBuf {
    default_data_root().join("exports")
}

pub fn default_avatar_cache_dir() -> PathBuf {
    default_data_root().join("cache").join("avatars")
}

pub fn default_background_cache_dir() -> PathBuf {
    default_data_root().join("cache").join("backgrounds")
}

pub fn default_scene_layouts_path() -> PathBuf {
    default_data_root().join("scene_layouts.json")
}
