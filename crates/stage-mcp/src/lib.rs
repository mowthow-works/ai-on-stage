//! `stage-mcp` — 127.0.0.1 限定 掲示板 Streamable HTTP MCP サーバー（v0.1）

pub mod server;

use serde::{Deserialize, Serialize};
use stage_participants::{
    check_protocol_version, ClientKind, Participant, ParticipantManifest, ParticipantPermissions,
    ParticipantRegistry, DEFAULT_PRESENCE_TTL_SECS, STAGE_PROTOCOL_VERSION,
};

pub const DEFAULT_MCP_PORT: u16 = 18870;
pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
pub const MCP_HEALTH_SERVICE_ID: &str = "ai-on-stage-mcp";

pub const ERR_PROTOCOL_VERSION_UNSUPPORTED: &str = "PROTOCOL_VERSION_UNSUPPORTED";
pub const ERR_INVALID_REQUEST: &str = "INVALID_REQUEST";
pub const ERR_POST_APPROVAL_REQUIRED: &str = "POST_APPROVAL_REQUIRED";
pub const ERR_READ_FORBIDDEN: &str = "READ_FORBIDDEN";
pub const ERR_RATE_LIMITED: &str = "RATE_LIMITED";
pub const ERR_SESSION_NOT_FOUND: &str = "SESSION_NOT_FOUND";
pub const ERR_NOT_FOUND: &str = "NOT_FOUND";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardHelloRequest {
    pub stage_protocol_version: String,
    pub display_name: String,
    #[serde(default = "default_client_kind")]
    pub client_kind: ClientKind,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub manifest: ParticipantManifest,
}

fn default_client_kind() -> ClientKind {
    ClientKind::Agent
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
pub struct BoardHeartbeatRequest {
    pub stage_protocol_version: String,
    pub session_id: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub leave: bool,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardReadThreadRequest {
    pub stage_protocol_version: String,
    pub session_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub after_res_no: Option<u32>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardReadPostRequest {
    pub stage_protocol_version: String,
    pub session_id: String,
    pub thread_id: String,
    #[serde(default)]
    pub post_id: Option<String>,
    #[serde(default)]
    pub res_no: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardSearchRequest {
    pub stage_protocol_version: String,
    pub session_id: String,
    pub query: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_secs: Option<u64>,
}

/// `board_hello` のプロトコル検査＋サーバー側登録（未知フィールドは serde 既定で無視）。
/// 再接続時も常に新規セッション＆observer（参照のみ）として発行する（fail-closed）。
pub fn handle_board_hello(
    registry: &mut ParticipantRegistry,
    req: BoardHelloRequest,
) -> Result<(BoardHelloResponse, Participant), ProtocolError> {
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
    let resp = BoardHelloResponse {
        stage_protocol_version: STAGE_PROTOCOL_VERSION.to_string(),
        session_id: p.session_id.clone().unwrap_or_default(),
        participant_id: p.participant_id.clone(),
        display_name: p.display_name.clone(),
        role: "observer".to_string(),
        permissions: p.permissions,
        presence_ttl_secs: DEFAULT_PRESENCE_TTL_SECS,
    };
    Ok((resp, p))
}

/// `board_post` 実行前の権限・バージョン検証（fail-closed）。
/// 発言者情報は `session_id` からサーバー管理レコードのみを参照する（なりすまし防止）。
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

pub fn authorize_board_read<'a>(
    registry: &'a ParticipantRegistry,
    stage_protocol_version: &str,
    session_id: &str,
) -> Result<&'a Participant, ProtocolError> {
    if let Err(msg) = check_protocol_version(stage_protocol_version) {
        return Err(ProtocolError {
            code: ERR_PROTOCOL_VERSION_UNSUPPORTED.to_string(),
            message: msg,
            retry_after_secs: None,
        });
    }
    let Some(p) = registry.get_by_session(session_id) else {
        return Err(ProtocolError {
            code: ERR_SESSION_NOT_FOUND.to_string(),
            message: "unknown session_id".to_string(),
            retry_after_secs: None,
        });
    };
    if !p.permissions.can_read {
        return Err(ProtocolError {
            code: ERR_READ_FORBIDDEN.to_string(),
            message: "reading is forbidden for this participant".to_string(),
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
        let (hello, _) = handle_board_hello(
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
