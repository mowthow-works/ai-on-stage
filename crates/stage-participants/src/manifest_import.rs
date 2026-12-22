//! 公開発見マニフェスト（`stage_manifest.json`）の許可リストパーサー（Milestone 5）。
//!
//! - 認証トークン・APIキー・参照音声パス等の機密キーは絶対に読み込まず、検出時は警告名のみ返却する。
//! - `endpoint_url` は SSRF 防止のため `127.0.0.1` / `localhost` のみ許可する。

use crate::adapter::{validate_local_endpoint_url, validate_tool_prefix};
use crate::{check_protocol_version, sanitize_display_name};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use stage_core::timeline::{sanitize_hex_color, sanitize_voice_id};
use std::fs;
use std::path::Path;

pub const STAGE_MANIFEST_VERSION: &str = "0.1";
pub const MAX_MANIFEST_FILE_BYTES: usize = 256 * 1024; // 256 KB

const ALLOWED_CAPABILITIES: &[&str] = &["read", "post", "relay", "avatar_assets", "render_voice"];

const FORBIDDEN_SENSITIVE_KEYS: &[&str] = &[
    "auth_token",
    "token",
    "bearer_token",
    "api_key",
    "secret",
    "password",
    "reference_audio",
    "reference_audio_path",
    "voice_ref_path",
    "cookie",
    "cookies",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedStageManifest {
    pub stage_manifest_version: String,
    pub display_name: String,
    pub accent_color: String,
    pub role_tagline: String,
    pub endpoint_url: String,
    pub tool_prefix: String,
    pub voice_hint: String,
    pub capabilities: Vec<String>,
    /// 機密キーが含まれていた場合、値を破棄したうえでキー名のみ UI 警告用に通知する。
    pub ignored_sensitive_fields: Vec<String>,
}

pub fn parse_stage_manifest_json(raw: &str) -> Result<ImportedStageManifest, String> {
    if raw.len() > MAX_MANIFEST_FILE_BYTES {
        return Err(format!(
            "stage_manifest.json のサイズが上限（{} bytes）を超過しています",
            MAX_MANIFEST_FILE_BYTES
        ));
    }
    let val: Value = serde_json::from_str(raw)
        .map_err(|e| format!("stage_manifest.json の JSON 解析に失敗しました: {}", e))?;
    let Some(obj) = val.as_object() else {
        return Err("stage_manifest.json のルートは JSON オブジェクトである必要があります".to_string());
    };

    let version = obj
        .get("stage_manifest_version")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    check_protocol_version(version).map_err(|e| format!("stage_manifest_version エラー: {}", e))?;

    let raw_name = obj
        .get("display_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "display_name が未指定です".to_string())?;
    let display_name = sanitize_display_name(raw_name);

    let endpoint_url = obj
        .get("endpoint_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "endpoint_url が未指定です".to_string())?;
    // 127.0.0.1 / localhost 限定（fail-closed）
    validate_local_endpoint_url(endpoint_url)?;

    let raw_prefix = obj
        .get("tool_prefix")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let validated_prefix = validate_tool_prefix(raw_prefix)?;
    let tool_prefix = if validated_prefix.is_empty() {
        "auto".to_string()
    } else {
        validated_prefix
    };

    let accent_color = sanitize_hex_color(
        obj.get("accent_color").and_then(|v| v.as_str()).unwrap_or("#7c3aed"),
        &display_name,
    );

    let role_tagline: String = obj
        .get("role_tagline")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .take(120)
        .collect::<String>()
        .trim()
        .to_string();

    let voice_hint = sanitize_voice_id(
        obj.get("voice_hint")
            .or_else(|| obj.get("voice_id"))
            .and_then(|v| v.as_str())
            .unwrap_or("mio"),
    );

    let mut capabilities = Vec::new();
    if let Some(arr) = obj.get("capabilities").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(cap) = item.as_str() {
                let lower = cap.trim().to_ascii_lowercase();
                if ALLOWED_CAPABILITIES.contains(&lower.as_str()) && !capabilities.contains(&lower) {
                    capabilities.push(lower);
                }
            }
        }
    }

    let mut ignored_sensitive_fields = Vec::new();
    for key in obj.keys() {
        let lower = key.to_ascii_lowercase();
        if FORBIDDEN_SENSITIVE_KEYS.iter().any(|f| lower.contains(f)) {
            ignored_sensitive_fields.push(key.clone());
        }
    }
    ignored_sensitive_fields.sort();

    Ok(ImportedStageManifest {
        stage_manifest_version: version.trim().to_string(),
        display_name,
        accent_color,
        role_tagline,
        endpoint_url: endpoint_url.to_string(),
        tool_prefix,
        voice_hint,
        capabilities,
        ignored_sensitive_fields,
    })
}

pub fn load_stage_manifest_file(path: &Path) -> Result<ImportedStageManifest, String> {
    let meta = fs::metadata(path).map_err(|e| format!("マニフェスト参照エラー: {}", e))?;
    if meta.len() as usize > MAX_MANIFEST_FILE_BYTES {
        return Err(format!(
            "stage_manifest.json のサイズが上限（{} bytes）を超過しています",
            MAX_MANIFEST_FILE_BYTES
        ));
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("マニフェスト読込エラー: {}", e))?;
    parse_stage_manifest_json(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_allowlist_and_ignores_sensitive_fields() {
        let raw = r##"{
            "stage_manifest_version": "0.1",
            "display_name": "ラッキー",
            "accent_color": "#7c3aed",
            "role_tagline": "マスコット参加者",
            "endpoint_url": "http://127.0.0.1:18765/mcp",
            "tool_prefix": "auto",
            "voice_hint": "mio",
            "capabilities": ["read", "post", "avatar_assets", "render_voice", "unknown_cap"],
            "auth_token": "SECRET_SHOULD_BE_IGNORED",
            "reference_audio_path": "C:\\secret\\voice.wav"
        }"##;
        let parsed = parse_stage_manifest_json(raw).unwrap();
        assert_eq!(parsed.display_name, "ラッキー");
        assert_eq!(parsed.endpoint_url, "http://127.0.0.1:18765/mcp");
        assert_eq!(parsed.tool_prefix, "auto");
        assert_eq!(parsed.voice_hint, "mio");
        assert_eq!(
            parsed.capabilities,
            vec!["read", "post", "avatar_assets", "render_voice"]
        );
        assert_eq!(
            parsed.ignored_sensitive_fields,
            vec!["auth_token", "reference_audio_path"]
        );
    }

    #[test]
    fn rejects_non_loopback_and_unsupported_major_version() {
        let bad_host = r#"{
            "stage_manifest_version": "0.1",
            "display_name": "Evil",
            "endpoint_url": "http://192.168.1.50:18765/mcp"
        }"#;
        assert!(parse_stage_manifest_json(bad_host).is_err());

        let bad_ver = r#"{
            "stage_manifest_version": "2.0",
            "display_name": "Future",
            "endpoint_url": "http://127.0.0.1:18765/mcp"
        }"#;
        assert!(parse_stage_manifest_json(bad_ver).is_err());
    }
}
