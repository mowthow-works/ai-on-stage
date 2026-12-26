//! ローカル CPU 音声（`irodori-cpu`）の参照音声 WAV 検証・WSL2 変換登録・ライフサイクル管理（Issue #30）。
//!
//! - ローカル版（同一PC・同一所有者）限定の任意拡張として設計。
//! - WSL2 コマンドはシェル文字列を一切組み立てず、必ず引数配列（`Command::arg` + `--exec`）で実行する。
//! - 変換元 WAV は RAII ガード（`TempFileGuard`）で成功・失敗・キャンセル問わず必ず即時削除する。
//! - 声 ID は参加者名を含まない不透明 ID（`stage_<12hex>.voice.gguf`）を使用する。

use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

pub const MAX_REFERENCE_WAV_BYTES: usize = 16 * 1024 * 1024; // 16 MB
pub const MIN_REFERENCE_WAV_SECS: f32 = 2.0;
pub const MAX_REFERENCE_WAV_SECS: f32 = 30.0;
pub const SILENCE_RMS_THRESHOLD: f32 = 0.005;
pub const SILENCE_PEAK_THRESHOLD: f32 = 0.02;
pub const CLIPPING_WARN_RATIO: f32 = 0.005; // 0.5% 超で警告
pub const CLIPPING_REJECT_RATIO: f32 = 0.05; // 5.0% 超で拒否

pub const RESTART_REQUIRED_ADD_NOTICE: &str =
    "参照音声を登録しました。新しい声を反映するには irodori-cpu serve を再起動し、「接続テスト」で読み込みを確認してください。";
pub const RESTART_REQUIRED_DELETE_NOTICE: &str =
    "舞台からは外し、.voice.gguf ファイルを削除しました。メモリ上の声も完全に消すには irodori-cpu serve を再起動してください。";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ManagedReferenceVoice {
    /// 不透明な声 ID（例: `stage_a1b2c3d4e5f6.voice.gguf`）
    pub voice_id: String,
    /// UI 表示用ラベル（例: 登録時の参加者名など）
    pub label: String,
    /// 紐付け先参加者の voice_pref_key
    pub participant_key: String,
    /// 対象 WSL ディストリビューション（空文字は既定ディストリビューション）
    #[serde(default)]
    pub wsl_distro: String,
    /// WSL 内の絶対パス（例: `/home/user/.local/share/irodori-cpu/voices/stage_xxxx.voice.gguf`）
    pub wsl_voice_path: String,
    /// 既定 false（退室・終了時に自動削除）。true は「このPCに保持して次回も使う」明示オプトイン。
    #[serde(default)]
    pub retain_on_pc: bool,
    /// 登録日時（UNIX ミリ秒）
    pub registered_at_ms: i64,
    /// 「自分の声、または権利者の許諾がある音声のみ」同意確認済みフラグ
    pub rights_confirmed: bool,
    /// 同意確認日時（UNIX ミリ秒）
    pub rights_confirmed_at_ms: i64,
    /// 変換元 WAV の長さ（秒）
    #[serde(default)]
    pub duration_secs: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WavInspectionResult {
    pub duration_secs: f32,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub peak: f32,
    pub rms: f32,
    pub clipped_ratio: f32,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WslIrodoriEnvInfo {
    pub available: bool,
    pub distro: String,
    pub home_dir: String,
    pub binary_path: String,
    pub voices_dir: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisterReferenceVoiceResult {
    pub voice: ManagedReferenceVoice,
    pub inspection: WavInspectionResult,
    pub restart_notice: String,
    pub manual_serve_restart_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteReferenceVoiceResult {
    pub voice_id: String,
    pub file_deleted: bool,
    pub notice: String,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EphemeralCleanupSummary {
    pub removed_voice_ids: Vec<String>,
    pub failed_voice_ids: Vec<String>,
    pub notice: Option<String>,
}

/// 一時 WAV ファイルを成功・失敗・パニック問わず確実に削除する RAII ガード。
pub struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    pub fn create_with_bytes(dir: &Path, filename: &str, bytes: &[u8]) -> Result<Self, String> {
        fs::create_dir_all(dir)
            .map_err(|e| format!("一時ディレクトリの作成に失敗しました: {}", e))?;
        let path = dir.join(filename);
        fs::write(&path, bytes)
            .map_err(|e| format!("一時 WAV ファイルの書き出しに失敗しました: {}", e))?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// 起動時にクラッシュ等で残留した一時 WAV（`aionstage_ref_*.wav`）を掃除する。
pub fn cleanup_stale_temp_wavs(temp_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("aionstage_ref_") && name.ends_with(".wav") && path.is_file() {
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// 参照音声 WAV の形式・サイズ・長さ・無音・クリッピングを検証する。
pub fn inspect_reference_wav(bytes: &[u8]) -> Result<WavInspectionResult, String> {
    if bytes.is_empty() {
        return Err("音声ファイルが空です".to_string());
    }
    if bytes.len() > MAX_REFERENCE_WAV_BYTES {
        return Err(format!(
            "WAV ファイルサイズが上限（{} MB）を超えています（現在 {:.1} MB）",
            MAX_REFERENCE_WAV_BYTES / (1024 * 1024),
            bytes.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("WAV（RIFF/WAVE）形式のファイルを選択してください".to_string());
    }

    let mut offset = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let data_start = offset + 8;
        if data_start > bytes.len() {
            break;
        }
        let data_end = data_start.saturating_add(chunk_size).min(bytes.len());
        let chunk_data = &bytes[data_start..data_end];

        if chunk_id == b"fmt " {
            if chunk_data.len() < 16 {
                return Err("WAV の fmt チャンクが破損しています".to_string());
            }
            audio_format = Some(u16::from_le_bytes([chunk_data[0], chunk_data[1]]));
            channels = Some(u16::from_le_bytes([chunk_data[2], chunk_data[3]]));
            sample_rate = Some(u32::from_le_bytes([
                chunk_data[4],
                chunk_data[5],
                chunk_data[6],
                chunk_data[7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([chunk_data[14], chunk_data[15]]));
        } else if chunk_id == b"data" {
            data_slice = Some(chunk_data);
            if audio_format.is_some() {
                break;
            }
        }

        // RIFF チャンクは偶数バイト境界にパディングされる
        let padded = chunk_size.saturating_add(chunk_size % 2);
        offset = data_start.saturating_add(padded);
    }

    let fmt = audio_format.ok_or_else(|| "WAV の fmt チャンクが見つかりません".to_string())?;
    let ch = channels.ok_or_else(|| "WAV のチャンネル数が取得できません".to_string())?;
    let sr = sample_rate.ok_or_else(|| "WAV のサンプルレートが取得できません".to_string())?;
    let bps = bits_per_sample.ok_or_else(|| "WAV のビット深度が取得できません".to_string())?;
    let pcm = data_slice.ok_or_else(|| "WAV の音声データ（data チャンク）が見つかりません".to_string())?;

    if ch == 0 || ch > 2 {
        return Err(format!(
            "チャンネル数が非対応です（{}ch）。モノラルまたはステレオ WAV を使用してください",
            ch
        ));
    }
    if !(8_000..=96_000).contains(&sr) {
        return Err(format!(
            "サンプルレートが範囲外です（{} Hz）。8kHz〜96kHz の WAV を使用してください",
            sr
        ));
    }
    let bytes_per_sample = match (fmt, bps) {
        (1, 8) => 1usize,
        (1, 16) => 2usize,
        (1, 24) => 3usize,
        (1, 32) => 4usize,
        (3, 32) => 4usize,
        _ => {
            return Err(format!(
                "非対応の WAV エンコーディングです（format={}, {}bit）。非圧縮 PCM（16/24/32bit）または 32bit Float WAV を使用してください",
                fmt, bps
            ));
        }
    };

    let frame_size = bytes_per_sample * (ch as usize);
    if frame_size == 0 || pcm.len() < frame_size {
        return Err("WAV に有効な音声サンプルが含まれていません".to_string());
    }
    let total_frames = pcm.len() / frame_size;
    let duration_secs = total_frames as f32 / sr as f32;
    if duration_secs < MIN_REFERENCE_WAV_SECS {
        return Err(format!(
            "音声が短すぎます（{:.1} 秒）。最低 {:.0} 秒以上（推奨 3〜15 秒）の WAV を選択してください",
            duration_secs, MIN_REFERENCE_WAV_SECS
        ));
    }
    if duration_secs > MAX_REFERENCE_WAV_SECS {
        return Err(format!(
            "音声が長すぎます（{:.1} 秒）。最大 {:.0} 秒以内（推奨 3〜15 秒）にトリミングしてください",
            duration_secs, MAX_REFERENCE_WAV_SECS
        ));
    }

    let total_samples = total_frames * (ch as usize);
    let mut sum_sq: f64 = 0.0;
    let mut peak: f32 = 0.0;
    let mut clipped_count: usize = 0;

    for idx in 0..total_samples {
        let pos = idx * bytes_per_sample;
        let sample = match (fmt, bps) {
            (1, 8) => (pcm[pos] as f32 - 128.0) / 128.0,
            (1, 16) => i16::from_le_bytes([pcm[pos], pcm[pos + 1]]) as f32 / 32768.0,
            (1, 24) => {
                let b0 = pcm[pos] as i32;
                let b1 = (pcm[pos + 1] as i32) << 8;
                let b2 = ((pcm[pos + 2] as i8) as i32) << 16;
                (b0 | b1 | b2) as f32 / 8_388_608.0
            }
            (1, 32) => {
                i32::from_le_bytes([pcm[pos], pcm[pos + 1], pcm[pos + 2], pcm[pos + 3]]) as f32
                    / 2_147_483_648.0
            }
            (3, 32) => {
                let v = f32::from_le_bytes([pcm[pos], pcm[pos + 1], pcm[pos + 2], pcm[pos + 3]]);
                if v.is_finite() { v } else { 0.0 }
            }
            _ => 0.0,
        };
        let abs_v = sample.abs();
        if abs_v > peak {
            peak = abs_v;
        }
        if abs_v >= 0.995 {
            clipped_count += 1;
        }
        sum_sq += (sample as f64) * (sample as f64);
    }

    let rms = (sum_sq / (total_samples as f64)).sqrt() as f32;
    let clipped_ratio = clipped_count as f32 / (total_samples as f32);

    if rms < SILENCE_RMS_THRESHOLD || peak < SILENCE_PEAK_THRESHOLD {
        return Err(format!(
            "無音または音量が極端に小さいため登録できません（RMS={:.4}, Peak={:.3}）。はっきりと声が入った WAV を選択してください",
            rms, peak
        ));
    }

    if clipped_ratio > CLIPPING_REJECT_RATIO {
        return Err(format!(
            "音割れ（クリッピング）が激しいため登録できません（クリップ率 {:.1}%）。録音音量を下げた WAV を選択してください",
            clipped_ratio * 100.0
        ));
    }

    let mut warnings = Vec::new();
    if clipped_ratio > CLIPPING_WARN_RATIO {
        warnings.push(format!(
            "軽度の音割れ（クリップ率 {:.2}%）が検出されました。声質が粗くなる場合は音量を下げた WAV をお試しください。",
            clipped_ratio * 100.0
        ));
    }
    if duration_secs > 18.0 {
        warnings.push(format!(
            "音声がやや長め（{:.1} 秒）です。3〜15 秒程度のクリアな発話だと変換・再現が安定します。",
            duration_secs
        ));
    }

    Ok(WavInspectionResult {
        duration_secs,
        sample_rate: sr,
        channels: ch,
        bits_per_sample: bps,
        peak,
        rms,
        clipped_ratio,
        warnings,
    })
}

/// 新しい不透明声 ID（`stage_<12hex>.voice.gguf`）を生成する。
pub fn generate_opaque_voice_id() -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("stage_{}.voice.gguf", &hex[..12])
}

/// 舞台が管理する `.voice.gguf` パスとして安全か検証する（誤削除・トラバーサル防止）。
pub fn validate_managed_wsl_voice_path(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if !trimmed.starts_with('/') {
        return Err("WSL パスは絶対パスである必要があります".to_string());
    }
    if trimmed.contains("..") || trimmed.contains('\0') || trimmed.contains('\n') || trimmed.contains('\r') {
        return Err("不正な文字を含むパスは処理できません".to_string());
    }
    let file_name = trimmed
        .rsplit('/')
        .next()
        .ok_or_else(|| "ファイル名が取得できません".to_string())?;
    if !file_name.starts_with("stage_") || !file_name.ends_with(".voice.gguf") {
        return Err("舞台管理外のファイルは削除できません".to_string());
    }
    let stem_ok = file_name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
    if !stem_ok {
        return Err("許可されていないファイル名文字が含まれています".to_string());
    }
    Ok(())
}

/// Windows パス（例: `C:\Users\foo\a.wav`）を WSL マウントパス（`/mnt/c/Users/foo/a.wav`）へ変換する。
pub fn windows_path_to_wsl_path(path: &Path) -> Result<String, String> {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = stripped.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = stripped[3..].replace('\\', "/");
        return Ok(format!("/mnt/{}/{}", drive, rest));
    }
    if stripped.starts_with('/') {
        return Ok(stripped.to_string());
    }
    Err(format!(
        "Windows パスを WSL パスへ変換できませんでした: {}",
        stripped
    ))
}

/// 手動実行フォールバック用コマンド文字列（表示・コピー専用。実行には使わない）。
pub fn build_manual_voice_command_hint(
    binary_path: &str,
    voices_dir: &str,
    voice_id: &str,
) -> String {
    let bin = if binary_path.trim().is_empty() {
        "~/.local/bin/irodori-cpu"
    } else {
        binary_path.trim()
    };
    let dir = if voices_dir.trim().is_empty() {
        "~/.local/share/irodori-cpu/voices"
    } else {
        voices_dir.trim()
    };
    format!(
        "mkdir -p \"{}\" && \"{}\" voice /path/to/your_ref.wav \"{}/{}\"",
        dir, bin, dir, voice_id
    )
}

/// WSL2 実行の抽象化トレイト（本番は引数配列実行、テストはフェイク実装を注入）。
pub trait WslVoiceExecutor: Send + Sync {
    fn detect_env(&self) -> WslIrodoriEnvInfo;
    fn convert_wav_to_voice(
        &self,
        env: &WslIrodoriEnvInfo,
        host_wav_path: &Path,
        wsl_out_path: &str,
    ) -> Result<(), String>;
    fn delete_voice_file(&self, distro: &str, wsl_voice_path: &str) -> Result<(), String>;
}

/// Windows 上の `wsl.exe` を引数配列（`--exec`）で安全に呼び出す本番実装。
#[derive(Debug, Default, Clone)]
pub struct SystemWslVoiceExecutor;

impl SystemWslVoiceExecutor {
    fn base_wsl_cmd(distro: &str) -> Command {
        let mut cmd = Command::new("wsl.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let d = distro.trim();
        if !d.is_empty() {
            cmd.arg("-d").arg(d);
        }
        cmd
    }

    fn detect_default_distro() -> Option<String> {
        let mut cmd = Command::new("wsl.exe");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.arg("-l").arg("-q").output().ok()?;
        if !out.status.success() {
            return None;
        }
        let decoded = decode_wsl_output(&out.stdout);
        decoded
            .lines()
            .map(|l| l.trim().trim_start_matches('\u{feff}'))
            .find(|l| !l.is_empty())
            .map(|s| s.to_string())
    }
}

fn decode_wsl_output(raw: &[u8]) -> String {
    // wsl.exe -l -q は UTF-16LE で出力することが多い
    if raw.len() >= 2 && raw.len() % 2 == 0 && raw.iter().skip(1).step_by(2).take(8).any(|&b| b == 0) {
        let u16s: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    String::from_utf8_lossy(raw).to_string()
}

impl WslVoiceExecutor for SystemWslVoiceExecutor {
    fn detect_env(&self) -> WslIrodoriEnvInfo {
        let distro = Self::detect_default_distro().unwrap_or_default();
        // 固定リテラルスクリプト（ユーザー入力を一切補間しない）で $HOME と irodori-cpu パスを確認
        let mut cmd = Self::base_wsl_cmd(&distro);
        cmd.arg("--exec")
            .arg("/bin/sh")
            .arg("-c")
            .arg("printf '%s\\n' \"$HOME\"; if [ -x \"$HOME/.local/bin/irodori-cpu\" ]; then printf '%s\\n' \"$HOME/.local/bin/irodori-cpu\"; elif command -v irodori-cpu >/dev/null 2>&1; then command -v irodori-cpu; else printf '\\n'; fi");

        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) => {
                return WslIrodoriEnvInfo {
                    available: false,
                    distro,
                    home_dir: String::new(),
                    binary_path: String::new(),
                    voices_dir: String::new(),
                    error: Some(format!("WSL2 の呼び出しに失敗しました: {}", e)),
                };
            }
        };

        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return WslIrodoriEnvInfo {
                available: false,
                distro,
                home_dir: String::new(),
                binary_path: String::new(),
                voices_dir: String::new(),
                error: Some(if err.is_empty() {
                    "WSL2 環境を検出できませんでした".to_string()
                } else {
                    err
                }),
            };
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        let home_dir = lines.next().unwrap_or("").trim().to_string();
        let binary_path = lines.next().unwrap_or("").trim().to_string();
        if home_dir.is_empty() || !home_dir.starts_with('/') {
            return WslIrodoriEnvInfo {
                available: false,
                distro,
                home_dir: String::new(),
                binary_path: String::new(),
                voices_dir: String::new(),
                error: Some("WSL2 のホームディレクトリを取得できませんでした".to_string()),
            };
        }
        let voices_dir = format!("{}/.local/share/irodori-cpu/voices", home_dir.trim_end_matches('/'));
        if binary_path.is_empty() {
            return WslIrodoriEnvInfo {
                available: false,
                distro,
                home_dir,
                binary_path: String::new(),
                voices_dir,
                error: Some("WSL2 内に irodori-cpu バイナリが見つかりません（セットアップ手順を参照してください）".to_string()),
            };
        }

        WslIrodoriEnvInfo {
            available: true,
            distro,
            home_dir,
            binary_path,
            voices_dir,
            error: None,
        }
    }

    fn convert_wav_to_voice(
        &self,
        env: &WslIrodoriEnvInfo,
        host_wav_path: &Path,
        wsl_out_path: &str,
    ) -> Result<(), String> {
        validate_managed_wsl_voice_path(wsl_out_path)?;
        let wsl_wav_path = windows_path_to_wsl_path(host_wav_path)?;

        // 1. voices ディレクトリを引数配列で作成し、シンボリックリンクおよび既存ファイル上書きを拒否
        let mkdir_out = Self::base_wsl_cmd(&env.distro)
            .arg("--exec")
            .arg("mkdir")
            .arg("-p")
            .arg(&env.voices_dir)
            .output()
            .map_err(|e| format!("WSL2 mkdir 実行エラー: {}", e))?;
        if !mkdir_out.status.success() {
            let stderr = String::from_utf8_lossy(&mkdir_out.stderr).trim().to_string();
            return Err(format!("voices ディレクトリ作成に失敗しました: {}", stderr));
        }

        // 引数配列＋位置パラメータ（$1, $2）でシンボリックリンクと既存ファイルを安全検査
        let safety_out = Self::base_wsl_cmd(&env.distro)
            .arg("--exec")
            .arg("/bin/sh")
            .arg("-c")
            .arg("if [ -L \"$1\" ]; then echo 'SYMLINK_DIR' >&2; exit 2; fi; if [ -e \"$2\" ] || [ -L \"$2\" ]; then echo 'TARGET_EXISTS' >&2; exit 3; fi")
            .arg("_")
            .arg(&env.voices_dir)
            .arg(wsl_out_path)
            .output()
            .map_err(|e| format!("WSL2 保存先安全確認エラー: {}", e))?;
        if !safety_out.status.success() {
            let stderr = String::from_utf8_lossy(&safety_out.stderr);
            if stderr.contains("SYMLINK_DIR") {
                return Err("登録先 voices ディレクトリがシンボリックリンクのため登録を中止しました".to_string());
            }
            if stderr.contains("TARGET_EXISTS") {
                return Err("同名の出力先ファイルまたはリンクが既に存在するため上書きを中止しました".to_string());
            }
            return Err(format!("保存先の安全確認に失敗しました: {}", stderr.trim()));
        }

        // 2. irodori-cpu voice をシェル非経由の引数配列で直接実行
        let conv_out = Self::base_wsl_cmd(&env.distro)
            .arg("--exec")
            .arg(&env.binary_path)
            .arg("voice")
            .arg(&wsl_wav_path)
            .arg(wsl_out_path)
            .output()
            .map_err(|e| format!("WSL2 irodori-cpu voice 実行エラー: {}", e))?;
        if !conv_out.status.success() {
            let stderr = String::from_utf8_lossy(&conv_out.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&conv_out.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            return Err(format!(
                "irodori-cpu voice 変換に失敗しました: {}",
                detail.chars().take(240).collect::<String>()
            ));
        }
        Ok(())
    }

    fn delete_voice_file(&self, distro: &str, wsl_voice_path: &str) -> Result<(), String> {
        validate_managed_wsl_voice_path(wsl_voice_path)?;
        let out = Self::base_wsl_cmd(distro)
            .arg("--exec")
            .arg("rm")
            .arg("-f")
            .arg("--")
            .arg(wsl_voice_path)
            .output()
            .map_err(|e| format!("WSL2 削除コマンド実行エラー: {}", e))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("参照音声ファイルの削除に失敗しました: {}", stderr));
        }
        Ok(())
    }
}

/// WAV 検証 → 一時 WAV 書出（RAII ガード） → WSL 変換 → `ManagedReferenceVoice` 生成。
pub fn convert_and_prepare_reference_voice(
    executor: &dyn WslVoiceExecutor,
    temp_dir: &Path,
    wav_bytes: &[u8],
    participant_key: &str,
    label: &str,
    retain_on_pc: bool,
    rights_confirmed: bool,
) -> Result<(ManagedReferenceVoice, WavInspectionResult, WslIrodoriEnvInfo), String> {
    if !rights_confirmed {
        return Err("「自分の声、または権利者の許諾がある音声のみ」の同意確認チェックが必要です".to_string());
    }
    let inspection = inspect_reference_wav(wav_bytes)?;
    let env = executor.detect_env();
    if !env.available {
        return Err(env
            .error
            .unwrap_or_else(|| "WSL2 の irodori-cpu 環境を利用できません".to_string()));
    }

    let voice_id = generate_opaque_voice_id();
    let wsl_voice_path = format!("{}/{}", env.voices_dir.trim_end_matches('/'), voice_id);
    validate_managed_wsl_voice_path(&wsl_voice_path)?;

    let temp_filename = format!("aionstage_ref_{}.wav", Uuid::new_v4().simple());
    let temp_guard = TempFileGuard::create_with_bytes(temp_dir, &temp_filename, wav_bytes)?;

    if let Err(err) = executor.convert_wav_to_voice(&env, temp_guard.path(), &wsl_voice_path) {
        let hint = build_manual_voice_command_hint(&env.binary_path, &env.voices_dir, &voice_id);
        return Err(format!("{}\n手動実行コマンド例: {}", err, hint));
    }
    // temp_guard はここで Drop され、一時 WAV が即時削除される

    let now_ms = Utc::now().timestamp_millis();
    let clean_label: String = label.trim().chars().take(48).collect();
    let entry = ManagedReferenceVoice {
        voice_id,
        label: if clean_label.is_empty() {
            "参照音声".to_string()
        } else {
            clean_label
        },
        participant_key: participant_key.to_string(),
        wsl_distro: env.distro.clone(),
        wsl_voice_path,
        retain_on_pc,
        registered_at_ms: now_ms,
        rights_confirmed: true,
        rights_confirmed_at_ms: now_ms,
        duration_secs: inspection.duration_secs,
    };

    Ok((entry, inspection, env))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irodori_cpu::{ParticipantVoicePref, VoicePrefsStore};
    use std::sync::Mutex;

    fn make_sine_wav(sample_rate: u32, duration_secs: f32, amplitude: f32) -> Vec<u8> {
        let num_samples = (sample_rate as f32 * duration_secs) as usize;
        let data_size = (num_samples * 2) as u32;
        let riff_size = 36 + data_size;
        let mut buf = Vec::with_capacity(44 + data_size as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_size.to_le_bytes());
        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let raw = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * amplitude;
            let clamped = raw.clamp(-1.0, 1.0);
            let s = (clamped * 32767.0) as i16;
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    struct FakeWslExecutor {
        env: WslIrodoriEnvInfo,
        fail_convert: bool,
        seen_wav_paths: Mutex<Vec<PathBuf>>,
        created_voices: Mutex<Vec<String>>,
        deleted_voices: Mutex<Vec<String>>,
    }

    impl FakeWslExecutor {
        fn new(fail_convert: bool) -> Self {
            Self {
                env: WslIrodoriEnvInfo {
                    available: true,
                    distro: "Ubuntu".to_string(),
                    home_dir: "/home/tester".to_string(),
                    binary_path: "/home/tester/.local/bin/irodori-cpu".to_string(),
                    voices_dir: "/home/tester/.local/share/irodori-cpu/voices".to_string(),
                    error: None,
                },
                fail_convert,
                seen_wav_paths: Mutex::new(Vec::new()),
                created_voices: Mutex::new(Vec::new()),
                deleted_voices: Mutex::new(Vec::new()),
            }
        }
    }

    impl WslVoiceExecutor for FakeWslExecutor {
        fn detect_env(&self) -> WslIrodoriEnvInfo {
            self.env.clone()
        }

        fn convert_wav_to_voice(
            &self,
            _env: &WslIrodoriEnvInfo,
            host_wav_path: &Path,
            wsl_out_path: &str,
        ) -> Result<(), String> {
            assert!(host_wav_path.exists(), "変換実行中は一時 WAV が存在すること");
            self.seen_wav_paths
                .lock()
                .unwrap()
                .push(host_wav_path.to_path_buf());
            if self.fail_convert {
                return Err("simulated irodori-cpu voice failure".to_string());
            }
            self.created_voices
                .lock()
                .unwrap()
                .push(wsl_out_path.to_string());
            Ok(())
        }

        fn delete_voice_file(&self, _distro: &str, wsl_voice_path: &str) -> Result<(), String> {
            validate_managed_wsl_voice_path(wsl_voice_path)?;
            self.deleted_voices
                .lock()
                .unwrap()
                .push(wsl_voice_path.to_string());
            Ok(())
        }
    }

    #[test]
    fn validates_wav_duration_silence_and_clipping() {
        // 正常 4秒
        let ok_wav = make_sine_wav(16000, 4.0, 0.4);
        let res = inspect_reference_wav(&ok_wav).unwrap();
        assert!((res.duration_secs - 4.0).abs() < 0.05);
        assert!(res.warnings.is_empty());

        // 短すぎ (1秒)
        let short_wav = make_sine_wav(16000, 1.0, 0.4);
        assert!(inspect_reference_wav(&short_wav).unwrap_err().contains("短すぎ"));

        // 無音
        let silent_wav = make_sine_wav(16000, 3.0, 0.001);
        assert!(inspect_reference_wav(&silent_wav).unwrap_err().contains("無音"));

        // 激しいクリッピング
        let clipped_wav = make_sine_wav(16000, 3.0, 2.5);
        assert!(inspect_reference_wav(&clipped_wav).unwrap_err().contains("クリッピング"));
    }

    #[test]
    fn fake_wsl_registration_failure_cleans_up_temp_wav_and_returns_fallback_command() {
        let temp_dir = std::env::temp_dir().join(format!("aionstage_ref_fail_{}", Uuid::new_v4().simple()));
        let fake = FakeWslExecutor::new(true);
        let wav = make_sine_wav(16000, 3.0, 0.4);

        let err = convert_and_prepare_reference_voice(
            &fake,
            &temp_dir,
            &wav,
            "agent_codex",
            "Codex",
            false,
            true,
        )
        .unwrap_err();
        assert!(err.contains("simulated irodori-cpu voice failure"));
        assert!(err.contains("手動実行コマンド例:"));

        // 一時 WAV は失敗時も必ず削除されていること
        let seen = fake.seen_wav_paths.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert!(!seen[0].exists());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn fake_wsl_register_delete_and_crash_startup_cleanup() {
        let dir = std::env::temp_dir().join(format!("aionstage_ref_ok_{}", Uuid::new_v4().simple()));
        let temp_dir = dir.join("tmp");
        let prefs_path = dir.join("voice_prefs.json");
        let fake = FakeWslExecutor::new(false);
        let wav = make_sine_wav(16000, 3.5, 0.4);

        let mut store = VoicePrefsStore::load_or_default(prefs_path.clone());

        // 1. 一時利用（retain_on_pc = false）を登録
        let (ephemeral, _, _) = convert_and_prepare_reference_voice(
            &fake,
            &temp_dir,
            &wav,
            "agent_temp",
            "TempAI",
            false,
            true,
        )
        .unwrap();
        assert!(ephemeral.voice_id.starts_with("stage_"));
        assert!(!ephemeral.voice_id.contains("TempAI"));
        store.upsert_managed_voice(ephemeral.clone()).unwrap();
        store
            .set_participant_pref(
                "agent_temp",
                ParticipantVoicePref {
                    engine: "irodori_cpu".to_string(),
                    mode: "reference_voice".to_string(),
                    voice_name: ephemeral.voice_id.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        // 2. 永続保持（retain_on_pc = true）を登録
        let (retained, _, _) = convert_and_prepare_reference_voice(
            &fake,
            &temp_dir,
            &wav,
            "human_p_human",
            "自分",
            true,
            true,
        )
        .unwrap();
        store.upsert_managed_voice(retained.clone()).unwrap();
        store
            .set_participant_pref(
                "human_p_human",
                ParticipantVoicePref {
                    engine: "irodori_cpu".to_string(),
                    mode: "reference_voice".to_string(),
                    voice_name: retained.voice_id.clone(),
                    ..Default::default()
                },
            )
            .unwrap();

        // 一時 WAV はすべて削除されていること
        for p in fake.seen_wav_paths.lock().unwrap().iter() {
            assert!(!p.exists());
        }

        // 3. クラッシュ後再起動をシミュレート（永続ファイルから再ロードし、一時利用のみ自動掃除）
        let mut reloaded = VoicePrefsStore::load_or_default(prefs_path.clone());
        let summary = reloaded.cleanup_all_ephemeral_voices(&fake);
        assert_eq!(summary.removed_voice_ids, vec![ephemeral.voice_id.clone()]);
        assert!(summary.failed_voice_ids.is_empty());
        assert!(summary.notice.as_deref().unwrap_or("").contains("一時的な声"));

        // 一時利用の紐付けは外れ、永続保持は残っていること
        assert!(reloaded.get_participant_pref("agent_temp").is_none());
        assert_eq!(
            reloaded.get_participant_pref("human_p_human").unwrap().voice_name,
            retained.voice_id
        );
        assert_eq!(reloaded.list_managed_voices().len(), 1);
        assert_eq!(reloaded.list_managed_voices()[0].voice_id, retained.voice_id);

        // 4. 永続保持の声を手動削除
        let del_res = reloaded.delete_managed_voice(&retained.voice_id, &fake).unwrap();
        assert!(del_res.file_deleted);
        assert!(del_res.notice.contains("再起動"));
        assert!(reloaded.list_managed_voices().is_empty());
        assert!(reloaded.get_participant_pref("human_p_human").is_none());

        let deleted = fake.deleted_voices.lock().unwrap();
        assert_eq!(deleted.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_path_traversal_and_unmanaged_voice_paths() {
        assert!(validate_managed_wsl_voice_path("/home/u/.local/share/irodori-cpu/voices/stage_0123456789ab.voice.gguf").is_ok());
        assert!(validate_managed_wsl_voice_path("/home/u/.local/share/irodori-cpu/voices/my_manual.voice.gguf").is_err());
        assert!(validate_managed_wsl_voice_path("/home/u/../etc/stage_0123456789ab.voice.gguf").is_err());
        assert!(validate_managed_wsl_voice_path("relative/stage_0123456789ab.voice.gguf").is_err());
    }

    #[test]
    fn cleans_up_stale_temp_wavs_after_crash() {
        let dir = std::env::temp_dir().join(format!("aionstage_stale_wav_{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("aionstage_ref_deadbeef.wav");
        let other = dir.join("unrelated.wav");
        fs::write(&stale, b"dummy").unwrap();
        fs::write(&other, b"keep").unwrap();

        let removed = cleanup_stale_temp_wavs(&dir);
        assert_eq!(removed, 1);
        assert!(!stale.exists());
        assert!(other.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    /// 実機 WSL2 + 実 `irodori-cpu` バイナリによる E2E 検証（`cargo test real_wsl_e2e -- --ignored --nocapture`）。
    /// WAV 登録 → serve 起動＆読み込み確認 → 固定フレーズ試聴合成 → 削除 → serve 再起動後の消失確認を一気通貫で検証する。
    #[test]
    #[ignore]
    fn real_wsl_e2e_register_serve_preview_delete_and_reload() {
        use crate::irodori_cpu::{probe_irodori_cpu, render_irodori_speech};
        use std::time::{Duration, Instant};

        let rt = tokio::runtime::Runtime::new().unwrap();
        let executor = SystemWslVoiceExecutor;
        let env = executor.detect_env();
        assert!(env.available, "WSL2 irodori-cpu が利用可能である必要があります: {:?}", env.error);

        let dir = std::env::temp_dir().join(format!("aionstage_real_e2e_{}", Uuid::new_v4().simple()));
        let temp_dir = dir.join("tmp");
        let prefs_path = dir.join("voice_prefs.json");
        let mut store = VoicePrefsStore::load_or_default(prefs_path);

        // 1. 実 WSL2 へ 4 秒 WAV を変換登録（一時 WAV は Drop で即時削除されること）
        let wav = make_sine_wav(24000, 4.0, 0.35);
        let (entry, insp, _) = convert_and_prepare_reference_voice(
            &executor,
            &temp_dir,
            &wav,
            "agent_e2e_test",
            "E2Eテスト",
            false,
            true,
        )
        .expect("実 WSL2 での irodori-cpu voice 変換に失敗");
        assert!((insp.duration_secs - 4.0).abs() < 0.1);
        assert_eq!(cleanup_stale_temp_wavs(&temp_dir), 0, "一時 WAV が残留していないこと");
        store.upsert_managed_voice(entry.clone()).unwrap();
        let pref = ParticipantVoicePref {
            engine: "irodori_cpu".to_string(),
            mode: "reference_voice".to_string(),
            voice_name: entry.voice_id.clone(),
            ..Default::default()
        };
        store.set_participant_pref("agent_e2e_test", pref.clone()).unwrap();
        println!("[E2E] 1. Registered: {} -> {}", entry.voice_id, entry.wsl_voice_path);

        let port = 18089u16;
        let endpoint = format!("http://127.0.0.1:{}", port);
        let spawn_serve = |distro: &str, bin: &str| {
            let mut cmd = SystemWslVoiceExecutor::base_wsl_cmd(distro);
            cmd.arg("--exec")
                .arg(bin)
                .arg("serve")
                .arg("irodori-tts-v5-mf")
                .arg("--host")
                .arg("127.0.0.1")
                .arg("--port")
                .arg(port.to_string())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            cmd.spawn().expect("irodori-cpu serve 起動に失敗")
        };

        let wait_probe = |ep: &str| {
            let start = Instant::now();
            loop {
                if let Ok(res) = rt.block_on(probe_irodori_cpu(ep)) {
                    if res.reachable {
                        return res;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(45), "serve 起動待ちタイムアウト");
                std::thread::sleep(Duration::from_millis(500));
            }
        };

        // 2. serve 起動 → probe で登録した声が「利用可能」になることを確認
        let mut child1 = spawn_serve(&env.distro, &env.binary_path);
        let probe1 = wait_probe(&endpoint);
        let stem = entry.voice_id.trim_end_matches(".voice.gguf");
        let found1 = probe1
            .voices
            .iter()
            .any(|v| v == &entry.voice_id || v == stem || format!("{}.voice.gguf", v) == entry.voice_id);
        println!("[E2E] 2. Probe1 voices: {:?}", probe1.voices);
        assert!(found1, "serve 起動後に登録した声が一覧に現れること");

        // 3. 登録した声を明示指定して固定フレーズ試聴合成（フォールバックなし）
        let speech = rt
            .block_on(render_irodori_speech(
                &endpoint,
                "irodori-tts-v5-mf",
                &pref,
                "こんにちは、テストです。声のテストをしています。",
                "gentle",
                60,
            ))
            .expect("登録済み声での試聴合成に失敗");
        assert_eq!(speech.mime, "audio/wav");
        assert!(speech.audio_base64.len() > 10_000, "有効な WAV が生成されること");
        println!("[E2E] 3. Preview synthesized: base64_len={}", speech.audio_base64.len());

        let _ = child1.kill();
        let _ = child1.wait();
        // WSL 側の残存プロセスを念のため停止
        let _ = SystemWslVoiceExecutor::base_wsl_cmd(&env.distro)
            .arg("--exec")
            .arg("pkill")
            .arg("-f")
            .arg(format!("--port {}", port))
            .output();
        std::thread::sleep(Duration::from_millis(800));

        // 4. 削除 → 紐付け解除＆WSL ファイル削除を確認
        let del = store
            .delete_managed_voice(&entry.voice_id, &executor)
            .expect("削除に失敗");
        assert!(del.file_deleted, "WSL 上の .voice.gguf が削除されること");
        assert!(store.get_participant_pref("agent_e2e_test").is_none());
        println!("[E2E] 4. Deleted: {}", del.notice);

        // 5. serve 再起動 → 声一覧から完全に消えていることを確認
        let mut child2 = spawn_serve(&env.distro, &env.binary_path);
        let probe2 = wait_probe(&endpoint);
        let found2 = probe2
            .voices
            .iter()
            .any(|v| v == &entry.voice_id || v == stem || format!("{}.voice.gguf", v) == entry.voice_id);
        println!("[E2E] 5. Probe2 voices after restart: {:?}", probe2.voices);
        assert!(!found2, "serve 再起動後に削除した声が一覧から消えていること");

        let _ = child2.kill();
        let _ = child2.wait();
        let _ = SystemWslVoiceExecutor::base_wsl_cmd(&env.distro)
            .arg("--exec")
            .arg("pkill")
            .arg("-f")
            .arg(format!("--port {}", port))
            .output();
        let _ = fs::remove_dir_all(&dir);
    }
}
