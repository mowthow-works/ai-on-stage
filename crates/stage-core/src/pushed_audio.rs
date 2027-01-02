//! Push 型プロトコル（`personal_ai_stage/0.2`・Issue #55）向けの持ち込み音声 WAV 厳格検証モジュール。
//!
//! Muse レビュー要件：
//! - WAV ヘッダだけでなくサンプルレート・チャンネル数・再生時間上限を検証する。
//! - Base64 は約 1.33 倍に膨らむため、サイズ上限は「デコード後 WAV 合計サイズ（10 MiB）」で厳格に定義する。

use crate::emotion::is_known_emotion_tag;
use serde::{Deserialize, Serialize};

pub const MAX_PUSHED_AUDIO_SEGMENTS: usize = 16;
/// デコード後 WAV 合計上限（10 MiB）。Base64 膨張後でも約 13.4 MiB に収まる。
pub const MAX_PUSHED_WAV_TOTAL_BYTES: usize = 10 * 1024 * 1024;
/// 1 発言あたりの音声合計長さ上限（60 秒）。
pub const MAX_PUSHED_WAV_TOTAL_DURATION_MS: u64 = 60_000;
/// 1 セグメントの最小有効長さ（50 ミリ秒）。
pub const MIN_PUSHED_WAV_DURATION_MS: u64 = 50;
pub const MIN_WAV_SAMPLE_RATE: u32 = 8_000;
pub const MAX_WAV_SAMPLE_RATE: u32 = 96_000;
pub const MAX_SEGMENT_TEXT_CHARS: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushedAudioSegment {
    #[serde(default = "default_neutral_emotion")]
    pub emotion: String,
    #[serde(default)]
    pub text: String,
    pub wav_base64: String,
}

fn default_neutral_emotion() -> String {
    "neutral".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedWavMeta {
    pub audio_format: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bits_per_sample: u16,
    pub data_bytes: u32,
    pub duration_ms: u64,
}

/// 依存クレートなしで安全に上限付き Base64 デコードを行う（デコード前に上限超過を拒否）。
pub fn decode_base64_bounded_wav(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    let payload = if let Some(idx) = trimmed.find("base64,") {
        &trimmed[idx + 7..]
    } else {
        trimmed
    };
    let clean: Vec<u8> = payload
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.is_empty() || clean.len() % 4 != 0 {
        return Err("wav_base64 の形式が不正です（長さは4の倍数である必要があります）".to_string());
    }
    let padding = if clean.ends_with(b"==") {
        2
    } else if clean.ends_with(b"=") {
        1
    } else {
        0
    };
    let estimated_len = (clean.len() / 4) * 3 - padding;
    if estimated_len > max_decoded_bytes {
        return Err(format!(
            "WAV サイズが上限を超えています（{} bytes > 上限 {} bytes）",
            estimated_len, max_decoded_bytes
        ));
    }

    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let mut out = Vec::with_capacity(estimated_len);
    for chunk in clean.chunks_exact(4) {
        let a = val(chunk[0]).ok_or_else(|| "wav_base64 に不正文字が含まれています".to_string())?;
        let b = val(chunk[1]).ok_or_else(|| "wav_base64 に不正文字が含まれています".to_string())?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])
                .ok_or_else(|| "wav_base64 に不正文字が含まれています".to_string())?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])
                    .ok_or_else(|| "wav_base64 に不正文字が含まれています".to_string())?;
                out.push((c << 6) | d);
            }
        }
        if out.len() > max_decoded_bytes {
            return Err("WAV サイズが上限を超えています".to_string());
        }
    }
    Ok(out)
}

/// RIFF/WAVE ヘッダ・フォーマット・チャンネル数・サンプルレート・再生長さを厳格検証する。
pub fn inspect_wav_bytes(bytes: &[u8]) -> Result<ValidatedWavMeta, String> {
    if bytes.len() < 44 {
        return Err("WAV ファイルが短すぎます（44 bytes 未満）".to_string());
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("RIFF/WAVE ヘッダではありません".to_string());
    }

    let mut pos = 12usize;
    let mut fmt_info = None;
    let mut data_size: Option<u32> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(chunk_size);
        if payload_end > bytes.len() {
            return Err("WAV チャンク長がファイルサイズを超過しています".to_string());
        }

        if chunk_id == b"fmt " {
            if fmt_info.is_some() {
                return Err("WAV の fmt チャンクが重複しています".into());
            }
            if chunk_size < 16 {
                return Err("WAV fmt チャンクが不正です".to_string());
            }
            let audio_format =
                u16::from_le_bytes([bytes[payload_start], bytes[payload_start + 1]]);
            let channels =
                u16::from_le_bytes([bytes[payload_start + 2], bytes[payload_start + 3]]);
            let sample_rate = u32::from_le_bytes([
                bytes[payload_start + 4],
                bytes[payload_start + 5],
                bytes[payload_start + 6],
                bytes[payload_start + 7],
            ]);
            let byte_rate = u32::from_le_bytes([
                bytes[payload_start + 8],
                bytes[payload_start + 9],
                bytes[payload_start + 10],
                bytes[payload_start + 11],
            ]);
            let bits_per_sample =
                u16::from_le_bytes([bytes[payload_start + 14], bytes[payload_start + 15]]);
            let align = u16::from_le_bytes([bytes[payload_start + 12], bytes[payload_start + 13]]);
            fmt_info = Some((audio_format, channels, sample_rate, byte_rate, bits_per_sample, align));
        } else if chunk_id == b"data" {
            if data_size.replace(chunk_size as u32).is_some() {
                return Err("WAV の data チャンクが重複しています".into());
            }
        }

        // RIFF チャンクは奇数長の場合 1 バイトパディング
        let padded = chunk_size + (chunk_size & 1);
        pos = payload_start.saturating_add(padded);
    }

    let Some((audio_format, channels, sample_rate, byte_rate, bits_per_sample, align)) = fmt_info else {
        return Err("WAV に fmt チャンクが見つかりません".to_string());
    };
    let Some(data_bytes) = data_size else {
        return Err("WAV に data チャンクが見つかりません".to_string());
    };

    if audio_format != 1 && audio_format != 3 {
        return Err(format!(
            "非対応の WAV フォーマットです（format={}、PCM=1 または IEEE Float=3 のみ対応）",
            audio_format
        ));
    }
    if channels == 0 || channels > 2 {
        return Err(format!(
            "非対応のチャンネル数です（{}ch、モノラルまたはステレオのみ対応）",
            channels
        ));
    }
    if !(MIN_WAV_SAMPLE_RATE..=MAX_WAV_SAMPLE_RATE).contains(&sample_rate) {
        return Err(format!(
            "非対応のサンプルレートです（{} Hz、{}〜{} Hz のみ対応）",
            sample_rate, MIN_WAV_SAMPLE_RATE, MAX_WAV_SAMPLE_RATE
        ));
    }
    if !matches!(bits_per_sample, 8 | 16 | 24 | 32) {
        return Err(format!("非対応のビット深度です（{} bit）", bits_per_sample));
    }
    let frame_bytes = channels * (bits_per_sample / 8);
    let rate = sample_rate * u32::from(frame_bytes);
    if align != frame_bytes || byte_rate != rate || (audio_format == 3 && bits_per_sample != 32) {
        return Err("WAV の形式とフレーム幅・転送レートが一致しません".into());
    }
    if data_bytes == 0 || !data_bytes.is_multiple_of(u32::from(frame_bytes)) {
        return Err("WAV の音声データが空または不完全です".into());
    }
    let duration_ms = (u64::from(data_bytes) * 1000).div_ceil(u64::from(rate));
    if duration_ms < MIN_PUSHED_WAV_DURATION_MS {
        return Err(format!(
            "WAV が短すぎます（{} ms < 最小 {} ms）",
            duration_ms, MIN_PUSHED_WAV_DURATION_MS
        ));
    }

    Ok(ValidatedWavMeta {
        audio_format,
        channels,
        sample_rate,
        bits_per_sample,
        data_bytes,
        duration_ms,
    })
}

/// `board_post` に添付された `audio_segments` 全体を厳格検証・正規化する。
pub fn validate_pushed_audio_segments(
    inputs: &[PushedAudioSegment],
) -> Result<Vec<PushedAudioSegment>, String> {
    if inputs.is_empty() {
        return Err("audio_segments が空です".to_string());
    }
    if inputs.len() > MAX_PUSHED_AUDIO_SEGMENTS {
        return Err(format!(
            "audio_segments の件数が上限を超えています（{} > {}）",
            inputs.len(),
            MAX_PUSHED_AUDIO_SEGMENTS
        ));
    }

    let mut total_decoded_bytes: usize = 0;
    let mut total_duration_ms: u64 = 0;
    let mut normalized = Vec::with_capacity(inputs.len());

    for (idx, seg) in inputs.iter().enumerate() {
        let remaining_bytes = MAX_PUSHED_WAV_TOTAL_BYTES.saturating_sub(total_decoded_bytes);
        if remaining_bytes < 44 {
            return Err(format!(
                "audio_segments 合計サイズが上限（{} bytes）を超過しました",
                MAX_PUSHED_WAV_TOTAL_BYTES
            ));
        }
        let decoded = decode_base64_bounded_wav(&seg.wav_base64, remaining_bytes)
            .map_err(|e| format!("audio_segments[{}]: {}", idx, e))?;
        let meta =
            inspect_wav_bytes(&decoded).map_err(|e| format!("audio_segments[{}]: {}", idx, e))?;

        total_decoded_bytes = total_decoded_bytes.saturating_add(decoded.len());
        total_duration_ms = total_duration_ms.saturating_add(meta.duration_ms);
        if total_duration_ms > MAX_PUSHED_WAV_TOTAL_DURATION_MS {
            return Err(format!(
                "audio_segments 合計再生時間が上限（{} 秒）を超過しました（{} ms）",
                MAX_PUSHED_WAV_TOTAL_DURATION_MS / 1000,
                total_duration_ms
            ));
        }

        let emo_raw = seg.emotion.trim().to_ascii_lowercase();
        let emotion = if is_known_emotion_tag(&emo_raw) {
            emo_raw
        } else {
            "neutral".to_string()
        };
        let text: String = seg.text.trim().chars().take(MAX_SEGMENT_TEXT_CHARS).collect();
        let clean_b64: String = {
            let trimmed = seg.wav_base64.trim();
            let payload = if let Some(i) = trimmed.find("base64,") {
                &trimmed[i + 7..]
            } else {
                trimmed
            };
            payload.chars().filter(|c| !c.is_ascii_whitespace()).collect()
        };

        normalized.push(PushedAudioSegment {
            emotion,
            text,
            wav_base64: clean_b64,
        });
    }

    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_pcm_wav(sample_rate: u32, channels: u16, bits_per_sample: u16, duration_ms: u64) -> Vec<u8> {
        let byte_rate = sample_rate * channels as u32 * (bits_per_sample as u32 / 8);
        let block_align = channels * (bits_per_sample / 8);
        let data_bytes = ((byte_rate as u128 * duration_ms as u128) / 1000) as u32;
        let aligned_data = (data_bytes / block_align as u32) * block_align as u32;
        let riff_size = 36 + aligned_data;

        let mut buf = Vec::with_capacity(44 + aligned_data as usize);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&riff_size.to_le_bytes());
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&channels.to_le_bytes());
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&byte_rate.to_le_bytes());
        buf.extend_from_slice(&block_align.to_le_bytes());
        buf.extend_from_slice(&bits_per_sample.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&aligned_data.to_le_bytes());
        buf.resize(44 + aligned_data as usize, 0);
        buf
    }

    fn encode_b64(bytes: &[u8]) -> String {
        const TBL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(TBL[(b0 >> 2) as usize] as char);
            out.push(TBL[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TBL[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TBL[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn duration_requires_consistent_complete_frames() {
        let mut wav = make_pcm_wav(8000, 2, 16, 60_000);
        assert_eq!(inspect_wav_bytes(&wav).unwrap().duration_ms, 60_000);
        for offset in [28, 32, 40] {
            let mut bad = wav.clone();
            bad[offset] ^= 1;
            assert!(inspect_wav_bytes(&bad).is_err());
        }
        wav.extend_from_slice(&[0; 4]);
        let len = wav.len() as u32;
        wav[4..8].copy_from_slice(&(len - 8).to_le_bytes());
        wav[40..44].copy_from_slice(&(len - 44).to_le_bytes());
        assert_eq!(inspect_wav_bytes(&wav).unwrap().duration_ms, 60_001);
        assert!(validate_pushed_audio_segments(&[PushedAudioSegment {
            emotion: "neutral".into(), text: "x".into(), wav_base64: encode_b64(&wav),
        }]).is_err());
    }

    #[test]
    fn validates_valid_pcm_wav_and_rejects_invalid_headers_and_limits() {
        let wav = make_pcm_wav(24_000, 1, 16, 500);
        let meta = inspect_wav_bytes(&wav).unwrap();
        assert_eq!(meta.sample_rate, 24_000);
        assert_eq!(meta.channels, 1);
        assert_eq!(meta.duration_ms, 500);

        let segs = validate_pushed_audio_segments(&[PushedAudioSegment {
            emotion: "HAPPY".to_string(),
            text: "こんにちは！".to_string(),
            wav_base64: encode_b64(&wav),
        }])
        .unwrap();
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].emotion, "happy");

        // 非 WAV ヘッダは拒否
        assert!(inspect_wav_bytes(b"NOT_A_WAV_FILE_HEADER_123456789012345678901234").is_err());

        // サンプルレート範囲外は拒否
        let bad_sr = make_pcm_wav(4_000, 1, 16, 500);
        assert!(inspect_wav_bytes(&bad_sr).is_err());

        // 3ch 以上は拒否
        let bad_ch = make_pcm_wav(24_000, 3, 16, 500);
        assert!(inspect_wav_bytes(&bad_ch).is_err());

        // 合計 60 秒超は拒否
        let long_wav = make_pcm_wav(8_000, 1, 8, 35_000);
        let long_b64 = encode_b64(&long_wav);
        assert!(validate_pushed_audio_segments(&[
            PushedAudioSegment {
                emotion: "neutral".to_string(),
                text: "a".to_string(),
                wav_base64: long_b64.clone(),
            },
            PushedAudioSegment {
                emotion: "neutral".to_string(),
                text: "b".to_string(),
                wav_base64: long_b64,
            },
        ])
        .is_err());
    }
}
