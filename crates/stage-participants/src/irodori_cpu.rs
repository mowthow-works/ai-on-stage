//! ローカル CPU 音声合成ランタイム `nyosegawa/irodori-cpu` 連携クライアント＆設定ストア（Issue #29）。
//!
//! - エンドポイントは `validate_local_endpoint_url` により loopback（127.0.0.1 / localhost / [::1]）のみ許可（SSRF 防止・fail-closed）。
//! - `GET /health`・`GET /v1/models`・`POST /v1/audio/speech`（OpenAI 互換 API）を標準 `tokio::net::TcpStream` のみで安全に呼び出す。
//! - v5 仕様に従い、参照音声（`.voice.gguf`）と `voice_caption` は排他送信を強制する。

use crate::adapter::{validate_local_endpoint_url, ParsedLocalEndpoint, RenderedMascotSpeech};
use crate::avatar_cache::encode_base64;
use crate::irodori_voice_registry::{
    validate_managed_wsl_voice_path, DeleteReferenceVoiceResult, EphemeralCleanupSummary,
    ManagedReferenceVoice, WslVoiceExecutor, RESTART_REQUIRED_DELETE_NOTICE,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub const DEFAULT_IRODORI_ENDPOINT: &str = "http://127.0.0.1:8080";
pub const MAX_IRODORI_AUDIO_BYTES: usize = 12 * 1024 * 1024; // 12 MB
pub const MAX_IRODORI_JSON_BYTES: usize = 2 * 1024 * 1024; // 2 MB
pub const MAX_IRODORI_TEXT_CHARS: usize = 1000;
pub const VOICE_PREFS_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrodoriCpuGlobalConfig {
    #[serde(default = "default_irodori_endpoint")]
    pub endpoint_url: String,
    #[serde(default)]
    pub model: String,
}

fn default_irodori_endpoint() -> String {
    DEFAULT_IRODORI_ENDPOINT.to_string()
}

impl Default for IrodoriCpuGlobalConfig {
    fn default() -> Self {
        Self {
            endpoint_url: default_irodori_endpoint(),
            model: String::new(),
        }
    }
}

/// `chibi-tts` の話者 ID を許可リスト（`"mio"` / `"yamato"`）で正規化する。未知・不正値は `""`（既定へフォールバック）。
pub fn normalize_chibi_voice_id(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mio" => "mio".to_string(),
        "yamato" => "yamato".to_string(),
        _ => String::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParticipantVoicePref {
    /// `"chibi-tts"` または `"irodori_cpu"`
    #[serde(default = "default_engine")]
    pub engine: String,
    /// `chibi-tts` 使用時（およびフォールバック時）の話者 ID（`""` = 自動, `"mio"`, `"yamato"`）
    #[serde(default)]
    pub chibi_voice_id: String,
    /// `"reference_voice"` または `"voice_caption"`（v5 仕様により排他）
    #[serde(default = "default_mode")]
    pub mode: String,
    /// 登録済み参照音声名（例: `"me"` / `"me.voice.gguf"` / `"none"`）
    #[serde(default)]
    pub voice_name: String,
    /// 文章での声質指定（`mode == "voice_caption"` 時のみ使用）
    #[serde(default)]
    pub voice_caption: String,
    /// 参加者個別のモデル上書き（空文字ならグローバル設定またはサーバー既定）
    #[serde(default)]
    pub model: String,
    /// 任意の話速（0.5..=2.0）
    #[serde(default)]
    pub speed: Option<f32>,
}

fn default_engine() -> String {
    "chibi-tts".to_string()
}

fn default_mode() -> String {
    "reference_voice".to_string()
}

impl Default for ParticipantVoicePref {
    fn default() -> Self {
        Self {
            engine: default_engine(),
            chibi_voice_id: String::new(),
            mode: default_mode(),
            voice_name: String::new(),
            voice_caption: String::new(),
            model: String::new(),
            speed: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoicePrefsState {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub irodori_cpu: IrodoriCpuGlobalConfig,
    #[serde(default)]
    pub participants: HashMap<String, ParticipantVoicePref>,
    /// 舞台から登録・管理している参照音声（`.voice.gguf`）のレジストリ（ローカル専用）
    #[serde(default)]
    pub managed_voices: Vec<ManagedReferenceVoice>,
}

fn default_schema_version() -> u32 {
    VOICE_PREFS_SCHEMA_VERSION
}

impl Default for VoicePrefsState {
    fn default() -> Self {
        Self {
            schema_version: VOICE_PREFS_SCHEMA_VERSION,
            irodori_cpu: IrodoriCpuGlobalConfig::default(),
            participants: HashMap::new(),
            managed_voices: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrodoriCpuModelInfo {
    pub id: String,
    pub supports_voice_caption: bool,
    pub voices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IrodoriCpuProbeResult {
    pub reachable: bool,
    pub endpoint_url: String,
    pub models: Vec<IrodoriCpuModelInfo>,
    pub voices: Vec<String>,
    pub supports_voice_caption: bool,
    pub error: Option<String>,
}

/// エンドポイント URL を loopback 限定で検証・正規化する（MCP 既定 `/mcp` 補完を除去）。
pub fn validate_irodori_endpoint(raw: &str) -> Result<ParsedLocalEndpoint, String> {
    let trimmed = raw.trim();
    let effective = if trimmed.is_empty() {
        DEFAULT_IRODORI_ENDPOINT
    } else {
        trimmed
    };
    let mut parsed = validate_local_endpoint_url(effective)?;
    // validate_local_endpoint_url はパス省略時に "/mcp" を補完するため、明示指定でない場合は "/" に戻す
    let without_scheme = effective
        .strip_prefix("http://")
        .or_else(|| effective.strip_prefix("https://"))
        .unwrap_or(effective);
    let has_explicit_path = without_scheme
        .find('/')
        .map(|idx| !without_scheme[idx + 1..].trim_matches('/').is_empty())
        .unwrap_or(false);
    if !has_explicit_path {
        parsed.path = "/".to_string();
    }
    Ok(parsed)
}

pub fn format_normalized_base_url(parsed: &ParsedLocalEndpoint) -> String {
    let host_disp = if parsed.host.contains(':') {
        format!("[{}]", parsed.host)
    } else {
        parsed.host.clone()
    };
    let path = parsed.path.trim_end_matches('/');
    if path.is_empty() || path == "/" {
        format!("http://{}:{}", host_disp, parsed.port)
    } else {
        format!("http://{}:{}{}", host_disp, parsed.port, path)
    }
}

/// AI on Stage の 6 感情タグを irodori-cpu の自然な日本語 `instructions` へ変換する。
pub fn emotion_to_irodori_instructions(emotion: &str) -> Option<&'static str> {
    match emotion.trim().to_ascii_lowercase().as_str() {
        "happy" => Some("明るく嬉しそうに"),
        "gentle" => Some("優しく穏やかに"),
        "serious" => Some("落ち着いた真剣な口調で"),
        "surprised" => Some("驚いたように元気よく"),
        "sad" => Some("しっとりと悲しそうに"),
        _ => None,
    }
}

/// `POST /v1/audio/speech` の JSON ボディを構築する（参照音声と Voice Caption は排他強制）。
pub fn build_irodori_speech_request_json(
    text: &str,
    emotion: &str,
    pref: &ParticipantVoicePref,
    global_model: &str,
) -> Result<Value, String> {
    let trimmed_text: String = text.trim().chars().take(MAX_IRODORI_TEXT_CHARS).collect();
    if trimmed_text.is_empty() {
        return Err("読み上げテキストが空です".to_string());
    }

    let mut obj = serde_json::Map::new();
    obj.insert("input".to_string(), json!(trimmed_text));
    obj.insert("response_format".to_string(), json!("wav"));

    let selected_model = if !pref.model.trim().is_empty() {
        pref.model.trim()
    } else {
        global_model.trim()
    };
    if !selected_model.is_empty() {
        obj.insert("model".to_string(), json!(selected_model));
    }

    let mode = pref.mode.trim().to_ascii_lowercase();
    if mode == "voice_caption" {
        let caption = pref.voice_caption.trim();
        if caption.is_empty() {
            return Err("Voice Caption モードでは声質の説明文を入力してください".to_string());
        }
        // v5 仕様: voice_caption 使用時は登録済み参照音声と併用不可のため voice="none" を送信
        obj.insert("voice".to_string(), json!("none"));
        obj.insert(
            "voice_caption".to_string(),
            json!(caption.chars().take(240).collect::<String>()),
        );
    } else {
        let voice = pref.voice_name.trim();
        let effective_voice = if voice.is_empty() { "none" } else { voice };
        obj.insert("voice".to_string(), json!(effective_voice));
    }

    if let Some(inst) = emotion_to_irodori_instructions(emotion) {
        obj.insert("instructions".to_string(), json!(inst));
    }

    if let Some(speed) = pref.speed {
        if speed.is_finite() {
            let clamped = speed.clamp(0.5, 2.0);
            obj.insert("speed".to_string(), json!(clamped));
        }
    }

    Ok(Value::Object(obj))
}

/// `GET /v1/models` の JSON からモデル一覧・登録済み声一覧・`voice_caption` 対応可否を抽出する。
pub fn parse_irodori_models_response(
    raw_json: &str,
) -> (Vec<IrodoriCpuModelInfo>, Vec<String>, bool) {
    let Ok(val) = serde_json::from_str::<Value>(raw_json) else {
        return (Vec::new(), Vec::new(), false);
    };

    let mut models = Vec::new();
    let mut voice_set = BTreeSet::new();
    let mut any_voice_caption = false;

    if let Some(top_voices) = val.get("voices").and_then(|v| v.as_array()) {
        for v in top_voices {
            if let Some(name) = extract_voice_name(v) {
                voice_set.insert(name);
            }
        }
    }

    if let Some(arr) = val.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let Some(id) = item.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let mut item_voices = Vec::new();
            if let Some(vs) = item.get("voices").and_then(|v| v.as_array()) {
                for v in vs {
                    if let Some(name) = extract_voice_name(v) {
                        voice_set.insert(name.clone());
                        item_voices.push(name);
                    }
                }
            }
            let supports_vc = detect_voice_caption_support(id, item.get("options"));
            if supports_vc {
                any_voice_caption = true;
            }
            models.push(IrodoriCpuModelInfo {
                id: id.to_string(),
                supports_voice_caption: supports_vc,
                voices: item_voices,
            });
        }
    }

    (models, voice_set.into_iter().collect(), any_voice_caption)
}

fn extract_voice_name(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(obj) = v.as_object() {
        for key in ["id", "name", "voice"] {
            if let Some(s) = obj.get(key).and_then(|x| x.as_str()) {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

fn detect_voice_caption_support(model_id: &str, options_val: Option<&Value>) -> bool {
    if let Some(opts) = options_val {
        if let Some(arr) = opts.as_array() {
            for o in arr {
                if o.as_str() == Some("voice_caption")
                    || o.get("name").and_then(|n| n.as_str()) == Some("voice_caption")
                {
                    return true;
                }
            }
            return false;
        }
        if let Some(obj) = opts.as_object() {
            return obj.contains_key("voice_caption");
        }
    }
    let lower = model_id.to_ascii_lowercase();
    // README 仕様: irodori-tts-v5-mf は voice_caption 非対応、v5 / pdd4 / pdd2 は対応
    !lower.contains("-mf") && (lower.contains("pdd") || lower.contains("v5"))
}

struct SimpleHttpResponse {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

async fn send_local_http(
    parsed: &ParsedLocalEndpoint,
    method: &str,
    sub_path: &str,
    json_body: Option<&[u8]>,
    timeout_secs: u64,
    max_response_bytes: usize,
) -> Result<SimpleHttpResponse, String> {
    let connect_host = if parsed.host == "localhost" {
        "127.0.0.1".to_string()
    } else {
        parsed.host.clone()
    };
    let addr = if connect_host.contains(':') {
        format!("[{}]:{}", connect_host, parsed.port)
    } else {
        format!("{}:{}", connect_host, parsed.port)
    };
    let base_prefix = parsed.path.trim_end_matches('/');
    let full_path = if base_prefix.is_empty() || base_prefix == "/" {
        sub_path.to_string()
    } else {
        format!("{}{}", base_prefix, sub_path)
    };

    let fut = async {
        let mut stream = TcpStream::connect(&addr)
            .await
            .map_err(|e| format!("ローカル接続に失敗しました ({}): {}", addr, e))?;

        let host_header = if parsed.host.contains(':') {
            format!("[{}]:{}", parsed.host, parsed.port)
        } else {
            format!("{}:{}", parsed.host, parsed.port)
        };

        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: */*\r\n",
            method, full_path, host_header
        );
        if let Some(body) = json_body {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            ));
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| format!("HTTP ヘッダー送信エラー: {}", e))?;
            stream
                .write_all(body)
                .await
                .map_err(|e| format!("HTTP ボディ送信エラー: {}", e))?;
        } else {
            req.push_str("\r\n");
            stream
                .write_all(req.as_bytes())
                .await
                .map_err(|e| format!("HTTP リクエスト送信エラー: {}", e))?;
        }
        stream
            .flush()
            .await
            .map_err(|e| format!("HTTP フラッシュエラー: {}", e))?;

        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = stream
                .read(&mut buf)
                .await
                .map_err(|e| format!("HTTP 応答読込エラー: {}", e))?;
            if n == 0 {
                break;
            }
            if raw.len() + n > max_response_bytes + 65_536 {
                return Err(format!(
                    "応答サイズが上限（{} bytes）を超過しました",
                    max_response_bytes
                ));
            }
            raw.extend_from_slice(&buf[..n]);
        }

        let header_end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "HTTP 応答ヘッダーの終端を検出できませんでした".to_string())?;
        let header_str = String::from_utf8_lossy(&raw[..header_end]);
        let mut lines = header_str.lines();
        let status_line = lines
            .next()
            .ok_or_else(|| "HTTP ステータス行が空です".to_string())?;
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("HTTP ステータス解析エラー: {}", status_line))?;

        let mut content_type = String::new();
        let mut is_chunked = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let kl = k.trim().to_ascii_lowercase();
                let vl = v.trim();
                if kl == "content-type" {
                    content_type = vl.to_string();
                } else if kl == "transfer-encoding" && vl.to_ascii_lowercase().contains("chunked") {
                    is_chunked = true;
                }
            }
        }

        let raw_body = &raw[header_end + 4..];
        let body = if is_chunked {
            decode_chunked_body(raw_body, max_response_bytes)?
        } else {
            if raw_body.len() > max_response_bytes {
                return Err(format!(
                    "応答ボディが上限（{} bytes）を超過しました",
                    max_response_bytes
                ));
            }
            raw_body.to_vec()
        };

        Ok(SimpleHttpResponse {
            status,
            content_type,
            body,
        })
    };

    tokio::time::timeout(Duration::from_secs(timeout_secs), fut)
        .await
        .map_err(|_| format!("irodori-cpu への通信がタイムアウトしました（{}秒）", timeout_secs))?
}

fn decode_chunked_body(raw: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(crlf_rel) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = String::from_utf8_lossy(&raw[pos..pos + crlf_rel]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("チャンクサイズ解析エラー: {}", size_hex))?;
        pos += crlf_rel + 2;
        if chunk_len == 0 {
            break;
        }
        if pos + chunk_len > raw.len() {
            return Err("チャンク応答が途中で途切れました".to_string());
        }
        if out.len() + chunk_len > max_bytes {
            return Err(format!("チャンク応答サイズが上限（{} bytes）を超過しました", max_bytes));
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
        if pos + 2 <= raw.len() && &raw[pos..pos + 2] == b"\r\n" {
            pos += 2;
        }
    }
    Ok(out)
}

/// `irodori-cpu serve` の疎通確認（`GET /health` + `GET /v1/models`）。
pub async fn probe_irodori_cpu(endpoint_url: &str) -> Result<IrodoriCpuProbeResult, String> {
    let parsed = validate_irodori_endpoint(endpoint_url)?;
    let normalized = format_normalized_base_url(&parsed);

    match send_local_http(&parsed, "GET", "/health", None, 3, MAX_IRODORI_JSON_BYTES).await {
        Ok(resp) if (200..300).contains(&resp.status) => {}
        Ok(resp) => {
            return Ok(IrodoriCpuProbeResult {
                reachable: false,
                endpoint_url: normalized,
                models: Vec::new(),
                voices: Vec::new(),
                supports_voice_caption: false,
                error: Some(format!("HTTP {} が返されました", resp.status)),
            });
        }
        Err(err) => {
            return Ok(IrodoriCpuProbeResult {
                reachable: false,
                endpoint_url: normalized,
                models: Vec::new(),
                voices: Vec::new(),
                supports_voice_caption: false,
                error: Some(err),
            });
        }
    }

    let models_resp =
        send_local_http(&parsed, "GET", "/v1/models", None, 4, MAX_IRODORI_JSON_BYTES).await;
    let (models, voices, supports_vc) = match models_resp {
        Ok(r) if (200..300).contains(&r.status) => {
            let text = String::from_utf8_lossy(&r.body);
            parse_irodori_models_response(&text)
        }
        _ => (Vec::new(), Vec::new(), false),
    };

    Ok(IrodoriCpuProbeResult {
        reachable: true,
        endpoint_url: normalized,
        models,
        voices,
        supports_voice_caption: supports_vc,
        error: None,
    })
}

/// `irodori-cpu serve` の `POST /v1/audio/speech` を呼び出し、UI 再生用の `RenderedMascotSpeech` を返す。
pub async fn render_irodori_speech(
    endpoint_url: &str,
    global_model: &str,
    pref: &ParticipantVoicePref,
    text: &str,
    emotion: &str,
    timeout_secs: u64,
) -> Result<RenderedMascotSpeech, String> {
    let parsed = validate_irodori_endpoint(endpoint_url)?;
    let req_json = build_irodori_speech_request_json(text, emotion, pref, global_model)?;
    let req_bytes = serde_json::to_vec(&req_json)
        .map_err(|e| format!("irodori-cpu リクエスト生成エラー: {}", e))?;

    let resp = send_local_http(
        &parsed,
        "POST",
        "/v1/audio/speech",
        Some(&req_bytes),
        timeout_secs.clamp(5, 90),
        MAX_IRODORI_AUDIO_BYTES,
    )
    .await?;

    if !(200..300).contains(&resp.status) {
        let msg = String::from_utf8_lossy(&resp.body);
        return Err(format!(
            "irodori-cpu 音声合成エラー (HTTP {}): {}",
            resp.status,
            msg.chars().take(200).collect::<String>()
        ));
    }
    if resp.body.len() < 44 {
        return Err("irodori-cpu から有効な音声データが返りませんでした".to_string());
    }

    let mime = if resp.content_type.contains("mpeg") || resp.content_type.contains("mp3") {
        "audio/mpeg".to_string()
    } else if resp.content_type.contains("ogg") || resp.content_type.contains("opus") {
        "audio/ogg".to_string()
    } else {
        "audio/wav".to_string()
    };

    Ok(RenderedMascotSpeech {
        mime,
        audio_base64: encode_base64(&resp.body),
        sample_rate: None,
        duration_ms: None,
        lip_sync_envelope: None,
    })
}

/// `%LOCALAPPDATA%\AIonStage\voice_prefs.json` の永続化ストア。
#[derive(Debug, Clone)]
pub struct VoicePrefsStore {
    path: PathBuf,
    state: VoicePrefsState,
}

impl VoicePrefsStore {
    pub fn load_or_default(path: PathBuf) -> Self {
        let mut state = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<VoicePrefsState>(&raw).ok())
            .unwrap_or_default();
        // レジストリ改変対策: 不正パスを含む管理エントリは読み込み時に除外し削除処理へ渡さない
        state
            .managed_voices
            .retain(|v| validate_managed_wsl_voice_path(&v.wsl_voice_path).is_ok());
        Self { path, state }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> VoicePrefsState {
        self.state.clone()
    }

    pub fn get_participant_pref(&self, key: &str) -> Option<ParticipantVoicePref> {
        self.state.participants.get(key).cloned()
    }

    pub fn update_global_config(
        &mut self,
        endpoint_url: &str,
        model: &str,
    ) -> Result<VoicePrefsState, String> {
        let parsed = validate_irodori_endpoint(endpoint_url)?;
        self.state.irodori_cpu.endpoint_url = format_normalized_base_url(&parsed);
        self.state.irodori_cpu.model = model.trim().chars().take(96).collect();
        self.save()?;
        Ok(self.state.clone())
    }

    pub fn set_participant_pref(
        &mut self,
        key: &str,
        mut pref: ParticipantVoicePref,
    ) -> Result<VoicePrefsState, String> {
        pref.engine = match pref.engine.trim().to_ascii_lowercase().as_str() {
            "irodori_cpu" => "irodori_cpu".to_string(),
            _ => "chibi-tts".to_string(),
        };
        pref.chibi_voice_id = normalize_chibi_voice_id(&pref.chibi_voice_id);
        pref.mode = match pref.mode.trim().to_ascii_lowercase().as_str() {
            "voice_caption" => "voice_caption".to_string(),
            _ => "reference_voice".to_string(),
        };
        pref.voice_name = pref.voice_name.trim().chars().take(128).collect();
        pref.voice_caption = pref.voice_caption.trim().chars().take(240).collect();
        pref.model = pref.model.trim().chars().take(96).collect();
        if let Some(sp) = pref.speed {
            pref.speed = if sp.is_finite() {
                Some(sp.clamp(0.5, 2.0))
            } else {
                None
            };
        }

        if pref.engine == "chibi-tts" && pref.chibi_voice_id.is_empty() {
            self.state.participants.remove(key);
        } else {
            self.state.participants.insert(key.to_string(), pref);
        }
        self.save()?;
        Ok(self.state.clone())
    }

    pub fn list_managed_voices(&self) -> Vec<ManagedReferenceVoice> {
        self.state.managed_voices.clone()
    }

    pub fn upsert_managed_voice(
        &mut self,
        entry: ManagedReferenceVoice,
    ) -> Result<VoicePrefsState, String> {
        self.state
            .managed_voices
            .retain(|v| v.voice_id != entry.voice_id);
        self.state.managed_voices.push(entry);
        self.save()?;
        Ok(self.state.clone())
    }

    /// 指定した管理済み参照音声を舞台から外し、WSL2 上の `.voice.gguf` ファイルも削除する。
    /// ファイル削除に失敗した場合は、紐付けのみ外したうえで一時削除リトライ対象としてレジストリに残す。
    pub fn delete_managed_voice(
        &mut self,
        voice_id: &str,
        executor: &dyn WslVoiceExecutor,
    ) -> Result<DeleteReferenceVoiceResult, String> {
        let target_id = voice_id.trim();
        let idx = self
            .state
            .managed_voices
            .iter()
            .position(|v| v.voice_id == target_id)
            .ok_or_else(|| format!("管理対象の参照音声が見つかりません: {}", target_id))?;
        let mut entry = self.state.managed_voices.remove(idx);

        // 1. 参加者との紐付けを即座に外して保存（合成中の参照を先に切る）
        self.state
            .participants
            .retain(|_, pref| pref.voice_name != entry.voice_id);
        self.save()?;

        // 2. WSL2 上の .voice.gguf ファイルを削除する
        match executor.delete_voice_file(&entry.wsl_distro, &entry.wsl_voice_path) {
            Ok(()) => Ok(DeleteReferenceVoiceResult {
                voice_id: entry.voice_id,
                file_deleted: true,
                notice: RESTART_REQUIRED_DELETE_NOTICE.to_string(),
                warning: None,
            }),
            Err(err) => {
                // ファイル削除失敗時は次回起動時の自動掃除で再試行できるよう retain_on_pc=false で残す
                entry.retain_on_pc = false;
                self.state.managed_voices.push(entry.clone());
                let _ = self.save();
                Ok(DeleteReferenceVoiceResult {
                    voice_id: entry.voice_id,
                    file_deleted: false,
                    notice: "舞台からは外しましたが、WSL2 側の .voice.gguf 削除に失敗しました。次回起動時に再掃除を試みます（手動削除＋irodori-cpu serve 再起動も推奨）。".to_string(),
                    warning: Some(err),
                })
            }
        }
    }

    /// 特定参加者に紐づく一時利用（`retain_on_pc == false`）の声をすべて削除する。
    pub fn cleanup_ephemeral_voices_for_participant(
        &mut self,
        participant_key: &str,
        executor: &dyn WslVoiceExecutor,
    ) -> EphemeralCleanupSummary {
        let target_ids: Vec<String> = self
            .state
            .managed_voices
            .iter()
            .filter(|v| !v.retain_on_pc && v.participant_key == participant_key)
            .map(|v| v.voice_id.clone())
            .collect();
        self.cleanup_voice_ids(&target_ids, executor, false)
    }

    /// 一時利用（`retain_on_pc == false`）の声をすべて削除する（終了時・クラッシュ後起動時掃除）。
    pub fn cleanup_all_ephemeral_voices(
        &mut self,
        executor: &dyn WslVoiceExecutor,
    ) -> EphemeralCleanupSummary {
        let target_ids: Vec<String> = self
            .state
            .managed_voices
            .iter()
            .filter(|v| !v.retain_on_pc)
            .map(|v| v.voice_id.clone())
            .collect();
        self.cleanup_voice_ids(&target_ids, executor, true)
    }

    fn cleanup_voice_ids(
        &mut self,
        target_ids: &[String],
        executor: &dyn WslVoiceExecutor,
        is_startup_or_global: bool,
    ) -> EphemeralCleanupSummary {
        let mut removed_voice_ids = Vec::new();
        let mut failed_voice_ids = Vec::new();

        for id in target_ids {
            match self.delete_managed_voice(id, executor) {
                Ok(res) if res.file_deleted => removed_voice_ids.push(res.voice_id),
                Ok(res) => failed_voice_ids.push(res.voice_id),
                Err(_) => failed_voice_ids.push(id.clone()),
            }
        }

        let notice = if removed_voice_ids.is_empty() && failed_voice_ids.is_empty() {
            None
        } else if is_startup_or_global {
            Some(format!(
                "前回の一時的な声 {} 件を削除しました（メモリから完全に消すには irodori-cpu serve を再起動してください）。",
                removed_voice_ids.len()
            ))
        } else {
            Some(format!(
                "退室に伴い一時的な声 {} 件を舞台から外し、ファイルを削除しました（メモリから完全に消すには irodori-cpu serve を再起動してください）。",
                removed_voice_ids.len()
            ))
        };

        EphemeralCleanupSummary {
            removed_voice_ids,
            failed_voice_ids,
            notice,
        }
    }

    fn save(&self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("voice_prefs ディレクトリ作成エラー: {}", e))?;
        }
        let json = serde_json::to_string_pretty(&self.state)
            .map_err(|e| format!("voice_prefs シリアライズエラー: {}", e))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| format!("voice_prefs 一時書込エラー: {}", e))?;
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("voice_prefs 原子保存エラー: {}", e)
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn validates_loopback_endpoints_fail_closed() {
        let p1 = validate_irodori_endpoint("http://127.0.0.1:8080").unwrap();
        assert_eq!(format_normalized_base_url(&p1), "http://127.0.0.1:8080");
        let p2 = validate_irodori_endpoint("http://localhost:8080/").unwrap();
        assert_eq!(format_normalized_base_url(&p2), "http://localhost:8080");
        assert!(validate_irodori_endpoint("http://192.168.1.5:8080").is_err());
        assert!(validate_irodori_endpoint("https://example.com").is_err());
    }

    #[test]
    fn builds_mutually_exclusive_reference_voice_and_voice_caption_requests() {
        let ref_pref = ParticipantVoicePref {
            engine: "irodori_cpu".to_string(),
            mode: "reference_voice".to_string(),
            voice_name: "me.voice.gguf".to_string(),
            voice_caption: "無視されるべきキャプション".to_string(),
            model: String::new(),
            speed: Some(1.1),
            ..Default::default()
        };
        let req1 =
            build_irodori_speech_request_json("こんにちは", "happy", &ref_pref, "irodori-tts-v5-mf")
                .unwrap();
        assert_eq!(req1["voice"], "me.voice.gguf");
        assert!(req1.get("voice_caption").is_none());
        assert_eq!(req1["instructions"], "明るく嬉しそうに");
        assert_eq!(req1["model"], "irodori-tts-v5-mf");

        let cap_pref = ParticipantVoicePref {
            engine: "irodori_cpu".to_string(),
            mode: "voice_caption".to_string(),
            voice_name: "me.voice.gguf".to_string(),
            voice_caption: "落ち着いた低めの男性の声".to_string(),
            model: "irodori-tts-v5-pdd4".to_string(),
            speed: None,
            ..Default::default()
        };
        let req2 =
            build_irodori_speech_request_json("テストです", "serious", &cap_pref, "irodori-tts-v5-mf")
                .unwrap();
        assert_eq!(req2["voice"], "none");
        assert_eq!(req2["voice_caption"], "落ち着いた低めの男性の声");
        assert_eq!(req2["instructions"], "落ち着いた真剣な口調で");
        assert_eq!(req2["model"], "irodori-tts-v5-pdd4");

        // 空の voice_caption は拒否
        let empty_cap = ParticipantVoicePref {
            mode: "voice_caption".to_string(),
            voice_caption: "   ".to_string(),
            ..Default::default()
        };
        assert!(build_irodori_speech_request_json("テスト", "neutral", &empty_cap, "").is_err());
    }

    #[test]
    fn parses_irodori_models_and_voices_response() {
        let sample = r#"{
            "data": [
                {
                    "id": "irodori-tts-v5-mf",
                    "voices": ["me.voice.gguf", "narrator"],
                    "options": [{"name": "speed"}, {"name": "instructions"}]
                },
                {
                    "id": "irodori-tts-v5-pdd4",
                    "voices": [{"id": "me.voice.gguf"}, {"id": "soft"}],
                    "options": [{"name": "voice_caption"}, {"name": "speed"}]
                }
            ]
        }"#;
        let (models, voices, any_vc) = parse_irodori_models_response(sample);
        assert_eq!(models.len(), 2);
        assert!(!models[0].supports_voice_caption);
        assert!(models[1].supports_voice_caption);
        assert!(any_vc);
        assert_eq!(voices, vec!["me.voice.gguf", "narrator", "soft"]);
    }

    #[test]
    fn voice_prefs_store_persists_and_clears_back_to_chibi() {
        let dir = std::env::temp_dir().join(format!("aionstage_vp_{}", Uuid::new_v4().simple()));
        let path = dir.join("voice_prefs.json");
        let mut store = VoicePrefsStore::load_or_default(path.clone());
        store
            .update_global_config("http://127.0.0.1:8080/", "irodori-tts-v5-mf")
            .unwrap();
        store
            .set_participant_pref(
                "agent_abc",
                ParticipantVoicePref {
                    engine: "irodori_cpu".to_string(),
                    mode: "reference_voice".to_string(),
                    voice_name: "me.voice.gguf".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();

        let reloaded = VoicePrefsStore::load_or_default(path.clone());
        assert_eq!(reloaded.snapshot().irodori_cpu.endpoint_url, "http://127.0.0.1:8080");
        assert_eq!(
            reloaded.get_participant_pref("agent_abc").unwrap().voice_name,
            "me.voice.gguf"
        );

        let mut store2 = reloaded;
        store2
            .set_participant_pref(
                "agent_abc",
                ParticipantVoicePref {
                    engine: "chibi-tts".to_string(),
                    chibi_voice_id: "YAMATO".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            store2.get_participant_pref("agent_abc").unwrap().chibi_voice_id,
            "yamato"
        );

        // 未知・不正な chibi_voice_id は既定（空文字）へフォールバックし、chibi-tts 既定としてエントリ除去
        store2
            .set_participant_pref(
                "agent_abc",
                ParticipantVoicePref {
                    engine: "chibi-tts".to_string(),
                    chibi_voice_id: "invalid_voice".to_string(),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(store2.get_participant_pref("agent_abc").is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
