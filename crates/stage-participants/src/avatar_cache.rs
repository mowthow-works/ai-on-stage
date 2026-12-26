//! 安全な表示用アバター・口パク画像キャッシュ管理（Milestone 5）。
//!
//! - マスコット側の原ファイルは一切直読みせず、公開プロトコル経由で受け取った画像のみを表示用キャッシュとして保存する。
//! - マジックバイト検証（PNG / WebP / JPEG のみ）、1枚2MB上限、32枚上限、幅/高さ2048px・総ピクセル4MP上限（展開爆弾対策）を fail-closed で強制する。
//! - `profile_revision` と全画像の SHA-256 結合ハッシュによりキャッシュ更新・無効化を行う。

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

pub const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024; // 2 MB
pub const MAX_AVATAR_FRAMES_PER_PARTICIPANT: usize = 32;
pub const MAX_AVATAR_WIDTH: u32 = 2048;
pub const MAX_AVATAR_HEIGHT: u32 = 2048;
pub const MAX_AVATAR_PIXELS: u64 = 4_194_304; // 2048 * 2048 (4 MP)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarSpriteInput {
    pub emotion: String,
    pub mouth: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedAvatarSprite {
    pub emotion: String,
    pub mouth: String,
    pub mime: String,
    pub file_name: String,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarCacheManifest {
    pub participant_id: String,
    pub revision: String,
    pub sprites: Vec<CachedAvatarSprite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvatarSpriteDataUrl {
    pub emotion: String,
    pub mouth: String,
    pub data_url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedImageMeta {
    pub mime: &'static str,
    pub ext: &'static str,
    pub width: u32,
    pub height: u32,
}

pub fn is_safe_cache_key(id: &str) -> bool {
    let len = id.len();
    (1..=64).contains(&len)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn normalize_emotion_key(raw: &str) -> Result<String, String> {
    let cleaned = raw.trim().to_ascii_lowercase();
    if cleaned.is_empty()
        || cleaned.len() > 24
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'-')
    {
        return Err(format!("不正な emotion 名です: '{}'", raw));
    }
    Ok(cleaned)
}

pub fn normalize_mouth_key(raw: &str) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "closed" => Ok("closed"),
        "half" => Ok("half"),
        "open" => Ok("open"),
        other => Err(format!(
            "不正な mouth 値です（closed / half / open のみ許可）: '{}'",
            other
        )),
    }
}

/// Base64 文字列をサイズ上限付きで安全にデコードする（任意で `data:...;base64,` プレフィックスも許容）。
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
                    "デコード後サイズが上限（{} bytes）を超過しました",
                    max_decoded_bytes
                ));
            }
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }

    if out.is_empty() {
        return Err("Base64 データが空です".to_string());
    }
    Ok(out)
}

pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(((bytes.len() + 2) / 3) * 4);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push('=');
    }
    out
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

/// PNG / JPEG / WebP のマジックバイトと幅・高さ・総ピクセル数上限を検証する（fail-closed）。
pub fn inspect_image_header(bytes: &[u8]) -> Result<ValidatedImageMeta, String> {
    inspect_image_header_with_limit(bytes, MAX_AVATAR_BYTES)
}

/// バイト上限を指定して PNG / JPEG / WebP のヘッダーと展開爆弾対策を検証する（fail-closed）。
pub fn inspect_image_header_with_limit(
    bytes: &[u8],
    max_bytes: usize,
) -> Result<ValidatedImageMeta, String> {
    if bytes.is_empty() {
        return Err("画像データが空です".to_string());
    }
    if bytes.len() > max_bytes {
        return Err(format!(
            "画像サイズが上限（{} bytes）を超過しました",
            max_bytes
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
        return Err("未対応の画像形式です（PNG / WebP / JPEG のみ許可）".to_string());
    };

    if width == 0 || height == 0 {
        return Err("画像寸法が 0 です".to_string());
    }
    if width > MAX_AVATAR_WIDTH || height > MAX_AVATAR_HEIGHT {
        return Err(format!(
            "画像寸法（{}x{}）が上限（{}x{}）を超過しています",
            width, height, MAX_AVATAR_WIDTH, MAX_AVATAR_HEIGHT
        ));
    }
    let total_pixels = (width as u64).saturating_mul(height as u64);
    if total_pixels > MAX_AVATAR_PIXELS {
        return Err(format!(
            "画像総ピクセル数（{}）が上限（{}）を超過しています",
            total_pixels, MAX_AVATAR_PIXELS
        ));
    }

    Ok(ValidatedImageMeta {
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
    if chunk == b"VP8 " && bytes.len() >= 30 && bytes[23] == 0x9d && bytes[24] == 0x01 && bytes[25] == 0x2a {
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

#[derive(Clone, Debug)]
pub struct AvatarCacheStore {
    root_dir: PathBuf,
}

impl AvatarCacheStore {
    pub fn new(root_dir: PathBuf) -> Self {
        Self { root_dir }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn participant_dir(&self, participant_id: &str) -> Result<PathBuf, String> {
        if !is_safe_cache_key(participant_id) {
            return Err(format!("不正な participant_id です: '{}'", participant_id));
        }
        Ok(self.root_dir.join(participant_id))
    }

    /// 検証済みのアバター画像群を参加者専用キャッシュへ原子保存し、更新リビジョン付きマニフェストを返す。
    pub fn store_sprites(
        &self,
        participant_id: &str,
        requested_revision: Option<&str>,
        inputs: &[AvatarSpriteInput],
    ) -> Result<AvatarCacheManifest, String> {
        let target_dir = self.participant_dir(participant_id)?;
        if inputs.is_empty() {
            return Err("アバター画像が 1 枚も含まれていません".to_string());
        }
        if inputs.len() > MAX_AVATAR_FRAMES_PER_PARTICIPANT {
            return Err(format!(
                "アバター画像枚数（{}）が上限（{}）を超過しています",
                inputs.len(),
                MAX_AVATAR_FRAMES_PER_PARTICIPANT
            ));
        }

        // 先に全フレームをメモリ上で厳密検証（1枚でも不正ならディスクを汚さず fail-closed）
        let mut prepared: Vec<(CachedAvatarSprite, Vec<u8>)> = Vec::with_capacity(inputs.len());
        let mut combined_hash_input = String::new();
        for inp in inputs {
            let emotion = normalize_emotion_key(&inp.emotion)?;
            let mouth = normalize_mouth_key(&inp.mouth)?;
            let bytes = decode_base64_bounded(&inp.data_base64, MAX_AVATAR_BYTES)?;
            let meta = inspect_image_header(&bytes)?;
            let hash = sha256_hex(&bytes);
            let file_name = format!("{}_{}.{}", emotion, mouth, meta.ext);
            combined_hash_input.push_str(&format!("{}:{}:{};", emotion, mouth, hash));
            prepared.push((
                CachedAvatarSprite {
                    emotion,
                    mouth: mouth.to_string(),
                    mime: meta.mime.to_string(),
                    file_name,
                    width: meta.width,
                    height: meta.height,
                    sha256: hash,
                },
                bytes,
            ));
        }

        let content_sig = &sha256_hex(combined_hash_input.as_bytes())[..12];
        let rev_prefix = requested_revision
            .map(|r| {
                r.trim()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == '.')
                    .take(32)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        let revision = match rev_prefix {
            Some(p) => format!("{}#{}", p, content_sig),
            None => format!("sha256#{}", content_sig),
        };

        fs::create_dir_all(&self.root_dir)
            .map_err(|e| format!("アバターキャッシュルート作成エラー: {}", e))?;

        let suffix = &Uuid::new_v4().simple().to_string()[..8];
        let staging_dir = self.root_dir.join(format!("{}.tmp.{}", participant_id, suffix));
        fs::create_dir_all(&staging_dir)
            .map_err(|e| format!("ステージングディレクトリ作成エラー: {}", e))?;

        let mut sprites = Vec::with_capacity(prepared.len());
        for (meta, bytes) in prepared {
            let file_path = staging_dir.join(&meta.file_name);
            if let Err(e) = fs::write(&file_path, &bytes) {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(format!("アバター画像書き込みエラー: {}", e));
            }
            sprites.push(meta);
        }

        let manifest = AvatarCacheManifest {
            participant_id: participant_id.to_string(),
            revision,
            sprites,
        };
        let manifest_json = serde_json::to_string_pretty(&manifest)
            .map_err(|e| format!("マニフェストシリアライズエラー: {}", e))?;
        if let Err(e) = fs::write(staging_dir.join("manifest.json"), manifest_json) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(format!("マニフェスト書き込みエラー: {}", e));
        }

        // Windows でも安全に旧キャッシュを置換できるよう退避→リネーム→旧削除の順で切替
        let backup_dir = self.root_dir.join(format!("{}.old.{}", participant_id, suffix));
        let had_old = target_dir.exists();
        if had_old {
            fs::rename(&target_dir, &backup_dir).map_err(|e| {
                let _ = fs::remove_dir_all(&staging_dir);
                format!("旧アバターキャッシュ退避エラー: {}", e)
            })?;
        }
        if let Err(e) = fs::rename(&staging_dir, &target_dir) {
            if had_old {
                let _ = fs::rename(&backup_dir, &target_dir);
            }
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(format!("アバターキャッシュ切替エラー: {}", e));
        }
        if had_old {
            let _ = fs::remove_dir_all(&backup_dir);
        }

        Ok(manifest)
    }

    pub fn load_manifest(&self, participant_id: &str) -> Result<Option<AvatarCacheManifest>, String> {
        let dir = self.participant_dir(participant_id)?;
        let manifest_path = dir.join("manifest.json");
        if !manifest_path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("キャッシュマニフェスト読込エラー: {}", e))?;
        let manifest: AvatarCacheManifest = serde_json::from_str(&raw)
            .map_err(|e| format!("キャッシュマニフェスト解析エラー: {}", e))?;
        Ok(Some(manifest))
    }

    /// キャッシュ済み画像を UI 表示用の `data:<mime>;base64,...` 配列として返す（生ファイルパスは UI へ出さない）。
    pub fn load_sprite_data_urls(
        &self,
        participant_id: &str,
    ) -> Result<Vec<AvatarSpriteDataUrl>, String> {
        let dir = self.participant_dir(participant_id)?;
        let Some(manifest) = self.load_manifest(participant_id)? else {
            return Ok(Vec::new());
        };
        let mut out = Vec::with_capacity(manifest.sprites.len());
        for sp in manifest.sprites {
            if sp.file_name.contains('/') || sp.file_name.contains('\\') || sp.file_name.contains("..") {
                continue;
            }
            let path = dir.join(&sp.file_name);
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if inspect_image_header(&bytes).is_err() {
                continue;
            }
            let data_url = format!("data:{};base64,{}", sp.mime, encode_base64(&bytes));
            out.push(AvatarSpriteDataUrl {
                emotion: sp.emotion,
                mouth: sp.mouth,
                data_url,
                width: sp.width,
                height: sp.height,
            });
        }
        Ok(out)
    }

    pub fn remove_participant_cache(&self, participant_id: &str) {
        if let Ok(dir) = self.participant_dir(participant_id) {
            let _ = fs::remove_dir_all(dir);
        }
    }

    fn custom_dir(&self) -> PathBuf {
        self.root_dir.join("custom")
    }

    pub fn store_custom_avatar(
        &self,
        key: &str,
        data_base64: &str,
    ) -> Result<CustomAvatarInfo, String> {
        if !is_safe_cache_key(key) {
            return Err("不正なカスタムアバターキーです".to_string());
        }
        let bytes = decode_base64_bounded(data_base64, MAX_CUSTOM_AVATAR_BYTES)?;
        let meta = inspect_image_header_with_limit(&bytes, MAX_CUSTOM_AVATAR_BYTES)?;

        let dir = self.custom_dir();
        fs::create_dir_all(&dir)
            .map_err(|e| format!("カスタムアバター保存先の作成に失敗しました: {}", e))?;

        // 既存ファイルがあれば拡張子違いを含めて掃除
        for old_ext in ["png", "webp", "jpg"] {
            let old_path = dir.join(format!("{}.{}", key, old_ext));
            let _ = fs::remove_file(old_path);
        }

        let media_path = dir.join(format!("{}.{}", key, meta.ext));
        let tmp_media = dir.join(format!(".tmp_{}_{}.{}", key, Uuid::new_v4().simple(), meta.ext));
        fs::write(&tmp_media, &bytes)
            .map_err(|e| format!("カスタムアバターの保存に失敗しました: {}", e))?;
        if let Err(e) = fs::rename(&tmp_media, &media_path) {
            let _ = fs::remove_file(&tmp_media);
            return Err(format!("カスタムアバターの原子配置に失敗しました: {}", e));
        }

        let stored = StoredCustomAvatarMeta {
            key: key.to_string(),
            mime: meta.mime.to_string(),
            ext: meta.ext.to_string(),
            width: meta.width,
            height: meta.height,
            size_bytes: bytes.len(),
        };
        let meta_path = dir.join(format!("{}.json", key));
        let meta_json = serde_json::to_string_pretty(&stored)
            .map_err(|e| format!("カスタムアバターメタの生成に失敗しました: {}", e))?;
        fs::write(&meta_path, meta_json)
            .map_err(|e| format!("カスタムアバターメタの保存に失敗しました: {}", e))?;

        Ok(CustomAvatarInfo {
            key: stored.key,
            mime: stored.mime.clone(),
            data_url: format!("data:{};base64,{}", stored.mime, encode_base64(&bytes)),
            width: stored.width,
            height: stored.height,
            size_bytes: stored.size_bytes,
        })
    }

    pub fn load_custom_avatar(&self, key: &str) -> Result<Option<CustomAvatarInfo>, String> {
        if !is_safe_cache_key(key) {
            return Err("不正なカスタムアバターキーです".to_string());
        }
        let dir = self.custom_dir();
        let meta_path = dir.join(format!("{}.json", key));
        if !meta_path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&meta_path)
            .map_err(|e| format!("カスタムアバターメタの読込に失敗しました: {}", e))?;
        let stored: StoredCustomAvatarMeta = serde_json::from_str(&raw)
            .map_err(|e| format!("カスタムアバターメタの解析に失敗しました: {}", e))?;
        if !matches!(stored.ext.as_str(), "png" | "webp" | "jpg") {
            return Ok(None);
        }
        let media_path = dir.join(format!("{}.{}", key, stored.ext));
        let Ok(bytes) = fs::read(&media_path) else {
            return Ok(None);
        };
        if inspect_image_header_with_limit(&bytes, MAX_CUSTOM_AVATAR_BYTES).is_err() {
            return Ok(None);
        }
        Ok(Some(CustomAvatarInfo {
            key: stored.key,
            mime: stored.mime.clone(),
            data_url: format!("data:{};base64,{}", stored.mime, encode_base64(&bytes)),
            width: stored.width,
            height: stored.height,
            size_bytes: bytes.len(),
        }))
    }

    pub fn remove_custom_avatar(&self, key: &str) -> Result<bool, String> {
        if !is_safe_cache_key(key) {
            return Err("不正なカスタムアバターキーです".to_string());
        }
        let dir = self.custom_dir();
        let meta_path = dir.join(format!("{}.json", key));
        let existed = meta_path.is_file();
        let _ = fs::remove_file(&meta_path);
        for ext in ["png", "webp", "jpg"] {
            let _ = fs::remove_file(dir.join(format!("{}.{}", key, ext)));
        }
        Ok(existed)
    }
}

pub const MAX_CUSTOM_AVATAR_BYTES: usize = 4 * 1024 * 1024;

/// ユーザーが UI から設定したカスタムアバターの公開情報。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomAvatarInfo {
    pub key: String,
    pub mime: String,
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredCustomAvatarMeta {
    pub key: String,
    pub mime: String,
    pub ext: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: usize,
}

/// 種別（human / mascot / agent 等）と識別子から、衝突せず安全なカスタムアバター永続化キーを生成する。
pub fn build_custom_avatar_key(
    client_kind: &str,
    participant_id: &str,
    display_name: &str,
) -> String {
    let kind = client_kind.trim().to_ascii_lowercase();
    if kind == "human" || participant_id.trim() == "p_human" {
        return "human_p_human".to_string();
    }
    if kind == "mascot" {
        let h = &sha256_hex(participant_id.trim().as_bytes())[..16];
        return format!("mascot_{}", h);
    }
    let norm_name = display_name.trim().to_lowercase();
    let h = &sha256_hex(norm_name.as_bytes())[..16];
    let safe_kind: String = kind
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(16)
        .collect();
    let prefix = if safe_kind.is_empty() {
        "agent".to_string()
    } else {
        safe_kind
    };
    format!("{}_{}", prefix, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 指定寸法を持つ最小の PNG ヘッダーバイト列を生成（テスト用）。
    pub fn make_test_png(width: u32, height: u32, salt: u8) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0]);
        out.extend_from_slice(&[salt, 0, 0, 0]);
        out
    }

    #[test]
    fn sha256_and_base64_match_standard_vectors() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let b64 = encode_base64(b"hello stage");
        assert_eq!(decode_base64_bounded(&b64, 1024).unwrap(), b"hello stage");
    }

    #[test]
    fn rejects_decompression_bombs_invalid_formats_and_path_traversal() {
        let dir = std::env::temp_dir().join(format!("aionstage_av_{}", Uuid::new_v4().simple()));
        let store = AvatarCacheStore::new(dir.clone());

        // 寸法上限（2049px）超過は fail-closed 拒否
        let huge_png = make_test_png(2049, 100, 1);
        assert!(inspect_image_header(&huge_png).is_err());

        // SVG/HTML 偽装は拒否
        assert!(inspect_image_header(b"<svg onload=alert(1)></svg>").is_err());

        // パストラバーサル participant_id は拒否
        let ok_png = encode_base64(&make_test_png(128, 128, 2));
        let valid_input = vec![AvatarSpriteInput {
            emotion: "neutral".to_string(),
            mouth: "closed".to_string(),
            data_base64: ok_png.clone(),
        }];
        assert!(store.store_sprites("../evil", None, &valid_input).is_err());

        // 33枚超過は拒否
        let too_many: Vec<AvatarSpriteInput> = (0..33)
            .map(|i| AvatarSpriteInput {
                emotion: format!("emo_{}", i),
                mouth: "closed".to_string(),
                data_base64: ok_png.clone(),
            })
            .collect();
        assert!(store.store_sprites("m_test", None, &too_many).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stores_invalidates_replaces_and_removes_avatar_cache() {
        let dir = std::env::temp_dir().join(format!("aionstage_av2_{}", Uuid::new_v4().simple()));
        let store = AvatarCacheStore::new(dir.clone());

        let v1 = vec![
            AvatarSpriteInput {
                emotion: "neutral".to_string(),
                mouth: "closed".to_string(),
                data_base64: encode_base64(&make_test_png(256, 256, 1)),
            },
            AvatarSpriteInput {
                emotion: "neutral".to_string(),
                mouth: "open".to_string(),
                data_base64: encode_base64(&make_test_png(256, 256, 2)),
            },
        ];
        let m1 = store.store_sprites("m_lucky", Some("v1"), &v1).unwrap();
        assert!(m1.revision.starts_with("v1#"));
        assert_eq!(m1.sprites.len(), 2);

        let urls = store.load_sprite_data_urls("m_lucky").unwrap();
        assert_eq!(urls.len(), 2);
        assert!(urls[0].data_url.starts_with("data:image/png;base64,"));

        // 画像内容が変わると revision ハッシュも変わり古いファイルが置換される
        let v2 = vec![AvatarSpriteInput {
            emotion: "happy".to_string(),
            mouth: "open".to_string(),
            data_base64: encode_base64(&make_test_png(256, 256, 99)),
        }];
        let m2 = store.store_sprites("m_lucky", Some("v1"), &v2).unwrap();
        assert_ne!(m1.revision, m2.revision);
        assert_eq!(store.load_sprite_data_urls("m_lucky").unwrap().len(), 1);

        // 参加者解除でキャッシュ削除
        store.remove_participant_cache("m_lucky");
        assert!(store.load_manifest("m_lucky").unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_avatar_store_load_remove_and_key_isolation() {
        let dir = std::env::temp_dir().join(format!("aionstage_custom_{}", Uuid::new_v4().simple()));
        let store = AvatarCacheStore::new(dir.clone());

        // キーの種別分離と衝突回避
        let k_human = build_custom_avatar_key("human", "p_human", "あなた");
        let k_mascot = build_custom_avatar_key("mascot", "m_lucky_1", "Lucky");
        let k_agent_a = build_custom_avatar_key("agent", "ext_1", "Codex");
        let k_agent_b = build_custom_avatar_key("agent", "ext_2", "codex");
        assert_eq!(k_human, "human_p_human");
        assert!(k_mascot.starts_with("mascot_"));
        assert!(k_agent_a.starts_with("agent_"));
        assert_eq!(k_agent_a, k_agent_b, "同名外部AIは再接続後も同じキーで復元される");
        assert_ne!(k_human, k_mascot);
        assert_ne!(k_mascot, k_agent_a);

        // 正常保存→読込→削除
        let png = make_test_png(512, 512, 7);
        let b64 = encode_base64(&png);
        let saved = store.store_custom_avatar(&k_agent_a, &b64).unwrap();
        assert_eq!(saved.mime, "image/png");
        assert_eq!(saved.width, 512);
        assert_eq!(saved.height, 512);
        assert!(saved.data_url.starts_with("data:image/png;base64,"));

        let loaded = store.load_custom_avatar(&k_agent_a).unwrap().unwrap();
        assert_eq!(loaded.data_url, saved.data_url);

        // 2MB超〜4MB以下のカスタムアバターも許可される
        let mut large_png = make_test_png(512, 512, 8);
        large_png.resize(2 * 1024 * 1024 + 1024, 0);
        let saved_large = store
            .store_custom_avatar(&k_human, &encode_base64(&large_png))
            .unwrap();
        assert_eq!(saved_large.size_bytes, large_png.len());

        // SVG偽装・パストラバーサルキーは fail-closed 拒否
        let svg_b64 = encode_base64(b"<svg onload=alert(1)></svg>");
        assert!(store.store_custom_avatar(&k_agent_a, &svg_b64).is_err());
        assert!(store.store_custom_avatar("../evil", &b64).is_err());

        // 削除で既定へ戻せる
        assert!(store.remove_custom_avatar(&k_agent_a).unwrap());
        assert!(store.load_custom_avatar(&k_agent_a).unwrap().is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
