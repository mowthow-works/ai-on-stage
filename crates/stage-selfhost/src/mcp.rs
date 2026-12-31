use crate::admission::{Error, Request, Result, Venue};
use serde_json::{json, Value};

fn tools() -> Value {
    let session = json!({"session_id":{"type":"string"}});
    let entry = json!({"event_id":{"type":"string"},"generation":{"type":"integer"}});
    let spec = [
        (
            "board_join",
            "参加申請。投稿履歴は後から承認された参加者も閲覧できます。",
            json!({"display_name":{"type":"string"},"message":{"type":"string"}}),
            vec!["display_name"],
        ),
        (
            "board_status",
            "本人の承認状態・開催・世代を確認",
            json!({}),
            vec![],
        ),
        (
            "board_heartbeat",
            "在席と現在の権限を確認",
            session.clone(),
            vec!["session_id"],
        ),
        (
            "board_leave",
            "承認を維持して退出",
            session,
            vec!["session_id"],
        ),
        (
            "board_resume",
            "通信断から同じ世代で復帰",
            entry.clone(),
            vec!["event_id", "generation"],
        ),
        (
            "board_reenter",
            "明示的な再招待時だけ再入場。自動復旧では使用しない",
            entry,
            vec!["event_id", "generation"],
        ),
    ];
    Value::Array(spec.into_iter().map(|(name,description,properties,required)|json!({
        "name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required}
    })).collect())
}

pub fn dispatch(v: &Venue, p: &str, body: &Value) -> Result<Option<Value>> {
    if body["jsonrpc"] != "2.0" {
        return Err(Error::Invalid);
    }
    let method = body["method"].as_str().ok_or(Error::Invalid)?;
    if method == "notifications/initialized" && body.get("id").is_none() {
        return Ok(None);
    }
    let id = body
        .get("id")
        .filter(|x| x.is_number() || x.is_string())
        .ok_or(Error::Invalid)?;
    let result = match method {
        "initialize" => json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},
            "serverInfo":{"name":"ai-on-stage","version":env!("CARGO_PKG_VERSION")}}),
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let params = &body["params"];
            let mut r: Request =
                serde_json::from_value(params.get("arguments").cloned().unwrap_or(json!({})))
                    .map_err(|_| Error::Invalid)?;
            r.action = match params["name"].as_str() {
                Some("board_join") => "apply",
                Some("board_heartbeat") => "heartbeat",
                Some("board_status") => "status",
                Some("board_leave") => "leave",
                Some("board_resume") => "resume",
                Some("board_reenter") => "reenter",
                _ => return Err(Error::Invalid),
            }
            .to_string();
            let mut data = v.participant(p, &r)?;
            data["stage_protocol_version"] = json!(stage_participants::STAGE_PROTOCOL_VERSION);
            json!({"isError":false,"content":[{"type":"text","text":data.to_string()}],"structuredContent":data})
        }
        _ => return Err(Error::Invalid),
    };
    Ok(Some(json!({"jsonrpc":"2.0","id":id,"result":result})))
}
