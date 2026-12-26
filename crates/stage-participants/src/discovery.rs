use crate::adapter::validate_local_endpoint_url;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

pub const DISCOVERY_SCHEMA_VERSION: u32 = 1;
pub const MAX_DISCOVERY_FILE_BYTES: u64 = 32 * 1024;

/// `%LOCALAPPDATA%\AIonStage\mascots\<mascot_id>.json` の公開発見ファイル規約。
///
/// セキュリティ方針（Issue #23 / Muse レビュー合意）:
/// - このファイルには「そこにいる」公開プレゼンス情報のみを記載し、認証トークンや秘密は一切扱わない。
/// - 万一未知フィールド（`token`, `auth_token`, `bearer` 等）が含まれていても serde の既定挙動で無視し、読み込まない。
/// - `endpoint_url` は `validate_local_endpoint_url` により loopback (`127.0.0.1` / `localhost` / `[::1]`) のみ受理する。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredMascotRecord {
    pub schema_version: u32,
    pub mascot_id: String,
    pub display_name: String,
    #[serde(default)]
    pub kind: Option<String>,
    pub endpoint_url: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub voice_id: Option<String>,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub supports_stage_profile: bool,
    #[serde(default)]
    pub supports_render_voice: bool,
    #[serde(default)]
    pub supports_stage_participation: bool,
}

/// UI の独立セクション「近くのマスコット」へ返す統合済みエントリ。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NearbyMascotInfo {
    pub mascot_id: String,
    pub display_name: String,
    pub kind: Option<String>,
    pub endpoint_url: String,
    pub pid: Option<u32>,
    pub updated_at: Option<String>,
    pub voice_id: Option<String>,
    pub accent_color: Option<String>,
    pub supports_stage_profile: bool,
    pub supports_render_voice: bool,
    pub supports_stage_participation: bool,
    pub reachable: bool,
    pub has_saved_token: bool,
    pub saved_participant_id: Option<String>,
    pub in_stage: bool,
    pub lease_active: bool,
    pub source: String,
}

pub fn normalize_endpoint_key(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// 単一の発見 JSON 文字列を厳密検証してパースする（非 loopback・バージョン不一致・空項目は fail-closed 拒否）。
pub fn parse_discovery_json(raw: &str) -> Result<DiscoveredMascotRecord, String> {
    if raw.len() as u64 > MAX_DISCOVERY_FILE_BYTES {
        return Err("discovery file exceeds 32KB limit".to_string());
    }
    let mut rec: DiscoveredMascotRecord =
        serde_json::from_str(raw).map_err(|e| format!("invalid discovery json: {}", e))?;

    if rec.schema_version != DISCOVERY_SCHEMA_VERSION {
        return Err(format!(
            "unsupported discovery schema_version: {}",
            rec.schema_version
        ));
    }

    rec.mascot_id = rec.mascot_id.trim().chars().take(64).collect();
    rec.display_name = rec.display_name.trim().chars().take(32).collect();
    if rec.mascot_id.is_empty() || rec.display_name.is_empty() {
        return Err("mascot_id and display_name are required".to_string());
    }

    let parsed = validate_local_endpoint_url(&rec.endpoint_url)?;
    let host_disp = if parsed.host.contains(':') {
        format!("[{}]", parsed.host)
    } else {
        parsed.host
    };
    rec.endpoint_url = format!("http://{}:{}{}", host_disp, parsed.port, parsed.path);

    if let Some(ref mut k) = rec.kind {
        let trimmed = k.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            rec.kind = None;
        } else {
            *k = trimmed.chars().take(24).collect();
        }
    }

    Ok(rec)
}

/// `%LOCALAPPDATA%\AIonStage\mascots\` 配下の `*.json` を安全にスキャンする。
/// 壊れたファイル・サイズ超過・非 loopback エントリは無視し、正常なレコードだけを返す。
pub fn scan_mascots_discovery_dir(dir: &Path) -> Vec<DiscoveredMascotRecord> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let is_json = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|ext| ext.eq_ignore_ascii_case("json"))
            .unwrap_or(false);
        if !is_json {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_DISCOVERY_FILE_BYTES {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(rec) = parse_discovery_json(&raw) {
            results.push(rec);
        }
    }
    results.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use uuid::Uuid;

    fn temp_dir(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("aionstage_disc_{}_{}", label, Uuid::new_v4()));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn parses_valid_discovery_json_and_ignores_unknown_secret_fields() {
        let raw = r#"{
            "schema_version": 1,
            "mascot_id": "muse_lucky",
            "display_name": "ラッキー",
            "kind": "muse",
            "endpoint_url": "http://127.0.0.1:18765/mcp",
            "pid": 12345,
            "supports_stage_profile": true,
            "supports_render_voice": true,
            "supports_stage_participation": true,
            "auth_token": "should-never-be-read",
            "bearer": "secret-ignored"
        }"#;
        let rec = parse_discovery_json(raw).unwrap();
        assert_eq!(rec.mascot_id, "muse_lucky");
        assert_eq!(rec.display_name, "ラッキー");
        assert_eq!(rec.kind.as_deref(), Some("muse"));
        assert_eq!(rec.endpoint_url, "http://127.0.0.1:18765/mcp");
        assert!(rec.supports_stage_participation);
        // 構造体自体に秘密フィールドが存在しないことをシリアライズ結果でも保証
        let reserialized = serde_json::to_string(&rec).unwrap();
        assert!(!reserialized.contains("should-never-be-read"));
        assert!(!reserialized.contains("secret-ignored"));
    }

    #[test]
    fn rejects_non_loopback_and_unsupported_schema_version() {
        let remote = r#"{
            "schema_version": 1,
            "mascot_id": "evil",
            "display_name": "Evil",
            "endpoint_url": "http://192.168.1.50:18765/mcp"
        }"#;
        assert!(parse_discovery_json(remote).is_err());

        let bad_ver = r#"{
            "schema_version": 2,
            "mascot_id": "future",
            "display_name": "Future",
            "endpoint_url": "http://127.0.0.1:18765/mcp"
        }"#;
        assert!(parse_discovery_json(bad_ver).is_err());
    }

    #[test]
    fn scans_directory_safely_skipping_corrupt_and_non_loopback_files() {
        let dir = temp_dir("scan");
        fs::write(
            dir.join("lucky.json"),
            r#"{"schema_version":1,"mascot_id":"muse","display_name":"ラッキー","kind":"muse","endpoint_url":"http://127.0.0.1:18765/mcp"}"#,
        )
        .unwrap();
        fs::write(dir.join("corrupt.json"), "{not-json").unwrap();
        fs::write(
            dir.join("remote.json"),
            r#"{"schema_version":1,"mascot_id":"r","display_name":"Remote","endpoint_url":"https://example.com/mcp"}"#,
        )
        .unwrap();
        fs::write(dir.join("ignore.txt"), "hello").unwrap();

        let found = scan_mascots_discovery_dir(&dir);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].display_name, "ラッキー");

        let _ = fs::remove_dir_all(&dir);
    }
}
