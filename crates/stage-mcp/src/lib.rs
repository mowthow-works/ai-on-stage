//! `stage-mcp` — 掲示板 MCP プロトコル型定義およびゲート検証（M1 で仕様固定・M2 で HTTP サーバー実装）

use serde::{Deserialize, Serialize};
use stage_participants::{
    check_protocol_version, ClientKind, Participant, ParticipantManifest, ParticipantPermissions,
    ParticipantRegistry, DEFAULT_PRESENCE_TTL_SECS, STAGE_PROTOCOL_VERSION,
};

pub const ERR_PROTOCOL_VERSION_UNSUPPORTED: &str = "PROTOCOL_VERSION_UNSUPPORTED";
pub const ERR_INVALID_REQUEST: &str = "INVALID_REQUEST";
pub const ERR_POST_APPROVAL_REQUIRED: &str = "POST_APPROVAL_REQUIRED";
pub const ERR_RATE_LIMITED: &str = "RATE_LIMITED";
pub const ERR_SESSION_NOT_FOUND: &str = "SESSION_NOT_FOUND";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardHelloRequest {
    pub stage_protocol_version: String,
    pub display_name: String,
    pub client_kind: ClientKind,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub manifest: ParticipantManifest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardHelloResponse {
    pub stage_protocol_version: String,
    pub session_id: String,
    pub participant_id: String,
    pub display_name: String,
    pub role: String,
    pub permissions: ParticipantPermissions,
    pub presence_ttl_secs: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardPostRequest {
    pub stage_protocol_version: String,
    pub session_id: String,
    pub thread_id: String,
    pub body: String,
    #[serde(default)]
    pub reply_to_post_id: Option<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    pub retry_after_secs: Option<u64>,
}

/// `board_hello` のプロトコル検査＋サーバー側登録（未知フィールドは serde 既定で無視）。
pub fn handle_board_hello(
    registry: &mut ParticipantRegistry,
    req: BoardHelloRequest,
) -> Result<BoardHelloResponse, ProtocolError> {
    if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
        return Err(ProtocolError {
            code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
            message: msg,
            retry_after_secs: None,
        });
    }
    let p = registry
        .register_external_hello(
            &req.stage_protocol_version,
            &req.display_name,
            req.client_kind,
            req.manifest,
        )
        .map_err(|msg| ProtocolError {
            code: ERR_INVALID_REQUEST.to_string(),
            message: msg,
            retry_after_secs: None,
        })?;
    Ok(BoardHelloResponse {
        stage_protocol_version: STAGE_PROTOCOL_VERSION.to_string(),
        session_id: p.session_id.unwrap_or_default(),
        participant_id: p.participant_id,
        display_name: p.display_name,
        role: "observer".to_string(),
        permissions: p.permissions,
        presence_ttl_secs: DEFAULT_PRESENCE_TTL_SECS,
    })
}

/// `board_post` 実行前の権限・バージョン検証（fail-closed）。
pub fn authorize_board_post<'a>(
    registry: &'a ParticipantRegistry,
    req: &BoardPostRequest,
) -> Result<&'a Participant, ProtocolError> {
    if let Err(msg) = check_protocol_version(&req.stage_protocol_version) {
        return Err(ProtocolError {
            code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
            message: msg,
            retry_after_secs: None,
        });
    }
    if req.body.trim().is_empty() || req.thread_id.trim().is_empty() {
        return Err(ProtocolError {
            code: ERR_INVALID_REQUEST.to_string(),
            message: "thread_id and body are required".to_string(),
            retry_after_secs: None,
        });
    }
    let Some(p) = registry.get_by_session(&req.session_id) else {
        return Err(ProtocolError {
            code: ERR_SESSION_NOT_FOUND.to_string(),
            message: "unknown session_id".to_string(),
            retry_after_secs: None,
        });
    };
    if !p.permissions.can_post {
        return Err(ProtocolError {
            code: ERR_POST_APPROVAL_REQUIRED.to_string(),
            message: "posting requires human approval (can_post is false)".to_string(),
            retry_after_secs: None,
        });
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_hello_grants_read_only_and_post_is_rejected_until_approved() {
        let mut reg = ParticipantRegistry::new();
        let hello = handle_board_hello(
            &mut reg,
            BoardHelloRequest {
                stage_protocol_version: "0.1".to_string(),
                display_name: "Antigravity".to_string(),
                client_kind: ClientKind::Agent,
                capabilities: vec!["read".to_string(), "post".to_string()],
                manifest: ParticipantManifest::default(),
            },
        )
        .unwrap();
        assert_eq!(hello.role, "observer");
        assert!(hello.permissions.can_read);
        assert!(!hello.permissions.can_post);

        let post_req = BoardPostRequest {
            stage_protocol_version: "0.1".to_string(),
            session_id: hello.session_id.clone(),
            thread_id: "conv_20261222_000001".to_string(),
            body: "テスト投稿".to_string(),
            reply_to_post_id: None,
            mentions: vec![],
            idempotency_key: None,
        };
        let err = authorize_board_post(&reg, &post_req).unwrap_err();
        assert_eq!(err.code, ERR_POST_APPROVAL_REQUIRED);

        // 人間承認で can_post を付与したら通る
        reg.update_permissions(
            &hello.participant_id,
            ParticipantPermissions {
                can_read: true,
                can_post: true,
                can_relay: false,
                tts_enabled: false,
            },
        )
        .unwrap();
        assert!(authorize_board_post(&reg, &post_req).is_ok());
    }
}
