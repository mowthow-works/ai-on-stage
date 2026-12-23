//! 安全なユーザー背景画像キャッシュ管理（Issue #4: 場面の軽い縦切り）。
//!
//! - ユーザー選択画像は PNG / WebP / JPEG のみ許可（SVG / HTML / GIF 等は fail-closed で拒否）。
//! - 画像全体をメモリ展開せず、ヘッダバイトのみ先行パースして寸法・総ピクセル数（8MP 展開爆弾対策）を検証する。
//! - ファイル名は内容 SHA-256 ハッシュ由来の `usr_<24hex>.<ext>` とし、同一内容の重複保存を自動防止する。
//! - 静的 HTML 書き出しへは自動混入しない。

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_BACKGROUND_BYTES: usize = 5 * 1024 * 1024; // 5 MB
pub const MAX_BACKGROUND_WIDTH: u32 = 4096;
pub const MAX_BACKGROUND_HEIGHT: u32 = 4096;
pub const MAX_BACKGROUND_PIXELS: u64 = 8_388_608; // 8 MP
pub const MAX_CACHED_BACKGROUNDS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedBackgroundItem {
    pub background_id: String,
    pub background_kind: String, // "preset" | "user"
    pub label: String,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBackgroundHeader {
    pub mime: &'static str,
    pub ext: &'static str,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredBgMeta {
    background_id: String,
    label: String,
    mime: String,
    ext: String,
    width: u32,
    height: u32,
    size_bytes: u64,
    sha256: String,
}

pub fn is_safe_background_id(id: &str) -> bool {
    let len = id.len();
    (4..=48).contains(&len)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// 同梱プリセット背景の定義一覧（外部通信ゼロ・スクリプト非含有の自作 SVG）。
pub fn builtin_preset_backgrounds() -> Vec<CachedBackgroundItem> {
    vec![
        CachedBackgroundItem {
            background_id: "preset_stage_dark".to_string(),
            background_kind: "preset".to_string(),
            label: "夜のステージ（既定）".to_string(),
            mime: "image/svg+xml".to_string(),
            width: Some(1280),
            height: Some(720),
            size_bytes: None,
            preset_url: Some("/backgrounds/preset_stage_dark.svg".to_string()),
        },
        CachedBackgroundItem {
            background_id: "preset_warm_lounge".to_string(),
            background_kind: "preset".to_string(),
            label: "夕暮れの広場".to_string(),
            mime: "image/svg+xml".to_string(),
            width: Some(1280),
            height: Some(720),
            size_bytes: None,
            preset_url: Some("/backgrounds/preset_warm_lounge.svg".to_string()),
        },
        CachedBackgroundItem {
            background_id: "preset_daylight_sky".to_string(),
            background_kind: "preset".to_string(),
            label: "明るい青空テラス".to_string(),
            mime: "image/svg+xml".to_string(),
            width: Some(1280),
            height: Some(720),
            size_bytes: None,
            preset_url: Some("/backgrounds/preset_daylight_sky.svg".to_string()),
        },
        CachedBackgroundItem {
            background_id: "preset_board_minimal".to_string(),
            background_kind: "preset".to_string(),
            label: "明るいスタジオ".to_string(),
            mime: "image/svg+xml".to_string(),
            width: Some(1280),
            height: Some(720),
            size_bytes: None,
            preset_url: Some("/backgrounds/preset_board_minimal.svg".to_string()),
        },
    ]
}

pub fn is_known_preset_id(id: &str) -> bool {
    builtin_preset_backgrounds()
        .iter()
        .any(|p| p.background_id == id)
}

/// Base64 文字列をサイズ上限付きで安全にデコードする（`data:...;base64,` プレフィックスも許容）。
pub fn decode_base64_bounded(input: &str, max_decoded_bytes: usize) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    let payload = if let Some(rest) = trimmed.strip_prefix("data:") {
        let Some((_meta, b64)) = rest.split_once(";base64,") else {
            return Err("data URI の base64 形式が不正です".to_string());
        };
        b64
    } else {
        trimmed
    };

    let mut out = Vec::with_capacity((payload.len() / 4).saturating_mul(3).min(max_decoded_bytes));
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut padding_seen = false;

    for b in payload.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            padding_seen = true;
            continue;
        }
        if padding_seen {
            return Err("Base64 パディング後に不正な文字があります".to_string());
        }
        let val: u32 = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err("Base64 に不正な文字が含まれています".to_string()),
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if out.len() >= max_decoded_bytes {
                return Err(format!(
                    "画像サイズが上限（{} bytes）を超過しました",
                    max_decoded_bytes
                ));
            }
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }

    if out.is_empty() {
        return Err("画像データが空です".to_string());
    }
    Ok(out)
}

/// 依存クレートなしの標準 RFC 6234 SHA-256（16進小文字64文字）。
pub fn sha256_hex(data: &[u8]) -> String {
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

    let bit_len = (data.len() as u64).wrapping_mul(8);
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
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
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

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:08x}", word);
    }
    hex
}

/// PNG / JPEG / WebP のマジックバイトとヘッダ寸法・総ピクセル上限（8MP）を画像展開なしで検証する。
pub fn inspect_background_header(bytes: &[u8]) -> Result<ValidatedBackgroundHeader, String> {
    if bytes.is_empty() {
        return Err("画像データが空です".to_string());
    }
    if bytes.len() > MAX_BACKGROUND_BYTES {
        return Err(format!(
            "背景画像サイズが上限（{} bytes）を超過しました",
            MAX_BACKGROUND_BYTES
        ));
    }

    let (mime, ext, width, height) = if bytes.len() >= 24
        && &bytes[0..8] == b"\x89PNG\r\n\x1a\n"
        && &bytes[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        ("image/png", "png", w, h)
    } else if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let (w, h) = parse_webp_dimensions(bytes)?;
        ("image/webp", "webp", w, h)
    } else if bytes.len() >= 4 && bytes[0] == 0xff && bytes[1] == 0xd8 {
        let (w, h) = parse_jpeg_dimensions(bytes)?;
        ("image/jpeg", "jpg", w, h)
    } else {
        return Err(
            "未対応の画像形式です（ユーザー背景は PNG / WebP / JPEG のみ許可・SVG は不可）"
                .to_string(),
        );
    };

    if width == 0 || height == 0 {
        return Err("画像寸法が 0 です".to_string());
    }
    if width > MAX_BACKGROUND_WIDTH || height > MAX_BACKGROUND_HEIGHT {
        return Err(format!(
            "背景画像寸法（{}x{}）が上限（{}x{}）を超過しています",
            width, height, MAX_BACKGROUND_WIDTH, MAX_BACKGROUND_HEIGHT
        ));
    }
    let total_pixels = (width as u64).saturating_mul(height as u64);
    if total_pixels > MAX_BACKGROUND_PIXELS {
        return Err(format!(
            "背景画像の総ピクセル数（{}）が上限（{} = 8MP）を超過しています",
            total_pixels, MAX_BACKGROUND_PIXELS
        ));
    }

    Ok(ValidatedBackgroundHeader {
        mime,
        ext,
        width,
        height,
    })
}

fn parse_webp_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let chunk = &bytes[12..16];
    if chunk == b"VP8X" && bytes.len() >= 30 {
        let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
        let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
        return Ok((w, h));
    }
    if chunk == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2f {
        let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
        let w = (bits & 0x3fff) + 1;
        let h = ((bits >> 14) & 0x3fff) + 1;
        return Ok((w, h));
    }
    if chunk == b"VP8 "
        && bytes.len() >= 30
        && bytes[23] == 0x9d
        && bytes[24] == 0x01
        && bytes[25] == 0x2a
    {
        let w = u16::from_le_bytes([bytes[26], bytes[27]]) as u32 & 0x3fff;
        let h = u16::from_le_bytes([bytes[28], bytes[29]]) as u32 & 0x3fff;
        return Ok((w, h));
    }
    Err("WebP ヘッダーから画像寸法を読み取れませんでした".to_string())
}

fn parse_jpeg_dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    let mut i = 2usize;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xff {
            return Err("JPEG マーカー構造が不正です".to_string());
        }
        while i < bytes.len() && bytes[i] == 0xff {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0xd9 || marker == 0xda {
            break;
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if i + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return Err("JPEG セグメント長が不正です".to_string());
        }
        if matches!(marker, 0xc0 | 0xc1 | 0xc2 | 0xc3) {
            if seg_len < 7 {
                return Err("JPEG SOF ヘッダーが短すぎます".to_string());
            }
            let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            return Ok((w, h));
        }
        i += seg_len;
    }
    Err("JPEG から画像寸法（SOF）を検出できませんでした".to_string())
}

fn sanitize_label(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control() && *c != '/' && *c != '\\')
        .take(40)
        .collect();
    if cleaned.is_empty() {
        "ユーザー背景".to_string()
    } else {
        cleaned
    }
}

#[derive(Clone, Debug)]
pub struct BackgroundCacheStore {
    root_dir: PathBuf,
}

impl BackgroundCacheStore {
    pub fn new(root_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&root_dir);
        Self { root_dir }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// 画像バイナリをヘッダ検証したうえで内容 SHA-256 由来の `usr_<24hex>` として原子保存する。
    /// 同一内容のファイルが既にキャッシュ済みなら重複保存せず既存アイテムを返す。
    pub fn store_user_image(
        &self,
        bytes: &[u8],
        label_hint: &str,
    ) -> Result<CachedBackgroundItem, String> {
        let header = inspect_background_header(bytes)?;
        let hash = sha256_hex(bytes);
        let bg_id = format!("usr_{}", &hash[..24]);
        let label = sanitize_label(label_hint);

        fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("背景キャッシュディレクトリの作成に失敗しました: {}", e))?;

        let img_path = self.root_dir.join(format!("{}.{}", bg_id, header.ext));
        let meta_path = self.root_dir.join(format!("{}.json", bg_id));

        // 既に同一内容がキャッシュ済みなら重複書き込みせず既存メタを返す
        if img_path.is_file() && meta_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&meta_path) {
                if let Ok(meta) = serde_json::from_str::<StoredBgMeta>(&raw) {
                    return Ok(CachedBackgroundItem {
                        background_id: meta.background_id,
                        background_kind: "user".to_string(),
                        label: meta.label,
                        mime: meta.mime,
                        width: Some(meta.width),
                        height: Some(meta.height),
                        size_bytes: Some(meta.size_bytes),
                        preset_url: None,
                    });
                }
            }
        }

        // 上限超過チェック（新規保存時のみ）
        let existing_count = self.list_user_backgrounds().len();
        if existing_count >= MAX_CACHED_BACKGROUNDS {
            return Err(format!(
                "ユーザー背景キャッシュの上限（{} 枚）に達しています",
                MAX_CACHED_BACKGROUNDS
            ));
        }

        // 原子書き込み（画像 → メタ）
        let tmp_img = self
            .root_dir
            .join(format!(".tmp_{}_{}.{}", bg_id, Uuid::new_v4().simple(), header.ext));
        fs::write(&tmp_img, bytes).map_err(|e| format!("背景画像の保存に失敗しました: {}", e))?;
        if let Err(e) = fs::rename(&tmp_img, &img_path) {
            let _ = fs::remove_file(&tmp_img);
            return Err(format!("背景画像の原子配置に失敗しました: {}", e));
        }

        let meta = StoredBgMeta {
            background_id: bg_id.clone(),
            label: label.clone(),
            mime: header.mime.to_string(),
            ext: header.ext.to_string(),
            width: header.width,
            height: header.height,
            size_bytes: bytes.len() as u64,
            sha256: hash,
        };
        let meta_json = serde_json::to_string_pretty(&meta)
            .map_err(|e| format!("背景メタのシリアライズ失敗: {}", e))?;
        let tmp_meta = self
            .root_dir
            .join(format!(".tmp_{}_{}.json", bg_id, Uuid::new_v4().simple()));
        fs::write(&tmp_meta, meta_json.as_bytes())
            .map_err(|e| format!("背景メタの保存に失敗しました: {}", e))?;
        if let Err(e) = fs::rename(&tmp_meta, &meta_path) {
            let _ = fs::remove_file(&tmp_meta);
            return Err(format!("背景メタの原子配置に失敗しました: {}", e));
        }

        Ok(CachedBackgroundItem {
            background_id: bg_id,
            background_kind: "user".to_string(),
            label,
            mime: header.mime.to_string(),
            width: Some(header.width),
            height: Some(header.height),
            size_bytes: Some(bytes.len() as u64),
            preset_url: None,
        })
    }

    pub fn store_user_image_base64(
        &self,
        data_base64: &str,
        label_hint: &str,
    ) -> Result<CachedBackgroundItem, String> {
        let bytes = decode_base64_bounded(data_base64, MAX_BACKGROUND_BYTES)?;
        self.store_user_image(&bytes, label_hint)
    }

    pub fn list_user_backgrounds(&self) -> Vec<CachedBackgroundItem> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&self.root_dir) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_safe_background_id(stem) || !stem.starts_with("usr_") {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(meta) = serde_json::from_str::<StoredBgMeta>(&raw) {
                    let img_path = self.root_dir.join(format!("{}.{}", meta.background_id, meta.ext));
                    if img_path.is_file() {
                        out.push(CachedBackgroundItem {
                            background_id: meta.background_id,
                            background_kind: "user".to_string(),
                            label: meta.label,
                            mime: meta.mime,
                            width: Some(meta.width),
                            height: Some(meta.height),
                            size_bytes: Some(meta.size_bytes),
                            preset_url: None,
                        });
                    }
                }
            }
        }
        out.sort_by(|a, b| a.background_id.cmp(&b.background_id));
        out
    }

    pub fn list_all_backgrounds(&self) -> Vec<CachedBackgroundItem> {
        let mut items = builtin_preset_backgrounds();
        items.extend(self.list_user_backgrounds());
        items
    }

    /// キャッシュ済みユーザー背景のバイナリと MIME を返す（パストラバーサル拒否）。
    pub fn load_user_image(&self, background_id: &str) -> Result<(Vec<u8>, String), String> {
        if !is_safe_background_id(background_id) || !background_id.starts_with("usr_") {
            return Err("不正な background_id です".to_string());
        }
        let meta_path = self.root_dir.join(format!("{}.json", background_id));
        let raw = fs::read_to_string(&meta_path)
            .map_err(|_| "背景画像が見つかりません".to_string())?;
        let meta: StoredBgMeta = serde_json::from_str(&raw)
            .map_err(|_| "背景メタデータの読み込みに失敗しました".to_string())?;
        if !matches!(meta.ext.as_str(), "png" | "webp" | "jpg") {
            return Err("不正な背景拡張子です".to_string());
        }
        let img_path = self.root_dir.join(format!("{}.{}", background_id, meta.ext));
        let bytes =
            fs::read(&img_path).map_err(|_| "背景画像ファイルが見つかりません".to_string())?;
        Ok((bytes, meta.mime))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_dummy_png_header(width: u32, height: u32, salt: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0, salt, 0, 0, 0]);
        out
    }

    #[test]
    fn rejects_svg_fake_png_path_traversal_and_decompression_bombs() {
        let dir = std::env::temp_dir().join(format!("aionstage_bg_{}", Uuid::new_v4().simple()));
        let store = BackgroundCacheStore::new(dir.clone());

        // 1. 拡張子 .png 偽装の SVG / テキストは拒否
        let fake_svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
        assert!(store.store_user_image(fake_svg, "evil.png").is_err());
        assert!(store.store_user_image(b"plain text", "fake.png").is_err());

        // 2. 4097px 幅超過をヘッダ先行で拒否
        let too_wide = make_dummy_png_header(4097, 100, 1);
        assert!(store.store_user_image(&too_wide, "wide.png").is_err());

        // 3. 4096x4096 = 16MP（8MP 上限超過の展開爆弾）をヘッダ先行で拒否
        let bomb_16mp = make_dummy_png_header(4096, 4096, 2);
        assert!(store.store_user_image(&bomb_16mp, "bomb.png").is_err());

        // 4. パストラバーサル ID での読み込みを拒否
        assert!(store.load_user_image("../secret").is_err());
        assert!(store.load_user_image("usr_../../etc").is_err());
        assert!(store.load_user_image("preset_stage_dark").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deduplicates_identical_image_by_sha256_and_loads_back() {
        let dir = std::env::temp_dir().join(format!("aionstage_bg_{}", Uuid::new_v4().simple()));
        let store = BackgroundCacheStore::new(dir.clone());

        // 1920x1080 = 約 2.07MP（8MP 以内）
        let valid_png = make_dummy_png_header(1920, 1080, 7);
        let first = store.store_user_image(&valid_png, "夕焼け.png").unwrap();
        assert!(first.background_id.starts_with("usr_"));
        assert_eq!(first.width, Some(1920));
        assert_eq!(first.height, Some(1080));

        // 同一内容の再アップロードは同じ background_id となり重複保存されない
        let second = store.store_user_image(&valid_png, "別名.png").unwrap();
        assert_eq!(first.background_id, second.background_id);
        assert_eq!(store.list_user_backgrounds().len(), 1);

        let (loaded, mime) = store.load_user_image(&first.background_id).unwrap();
        assert_eq!(loaded, valid_png);
        assert_eq!(mime, "image/png");

        let _ = fs::remove_dir_all(&dir);
    }
}
