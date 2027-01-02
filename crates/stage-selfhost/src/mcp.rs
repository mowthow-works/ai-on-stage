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
    let mut tools:Vec<Value>=spec.into_iter().map(|(name,description,properties,required)|json!({
        "name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required}
    })).collect();
    tools.push(json!({"name":"board_upload_avatar","description":"承認後に本人の口画像を送信",
      "inputSchema":{"type":"object","required":["session_id","revision","sprites"],
       "properties":{"session_id":{"type":"string"},"revision":{"type":"string"},"sprites":{"type":"array","items":{"type":"object"}}}}}));
    tools[5]["inputSchema"]["properties"]["avatar_revision"] = json!({"type":"string"});
    tools[0]["inputSchema"]["properties"]["stage_protocol_version"] = json!({"type":"string"});
    tools[0]["inputSchema"]["properties"]["avatar_revision"] = json!({"type":"string"});
    for &action in crate::relay::ACTIONS {
        let mut properties = json!({"session_id":{"type":"string"}});
        let mut required = vec!["session_id"];
        if !matches!(action, "list_threads" | "create_thread" | "wait_for_turn") {
            properties["thread_id"] = json!({"type":"string"});
            required.push("thread_id");
        }
        let description = match action {
            "create_thread" => {
                for key in ["topic", "memo", "moderator_id", "relay_prompt"] {
                    properties[key] = json!({"type":"string"})
                }
                properties["max_rounds"] = json!({"type":"integer","minimum":1,"maximum":50,"default":20});
                properties["wait_for_speech"] = json!({"type":"boolean","default":true});
                required.push("topic");
                "お題と司会・会話設定（発言上限1〜50・鑑賞モード・会話ルール最大1000文字）を指定して作成。開始は board_start_relay"
            }
            "update_thread_settings" => {
                properties["max_rounds"] = json!({"type":"integer","minimum":1,"maximum":50});
                properties["wait_for_speech"] = json!({"type":"boolean"});
                properties["relay_prompt"] = json!({"type":"string"});
                "作成者・管理者が開始前または停止中のスレッドの発言上限・鑑賞モード・会話ルールを更新"
            }
            "assign_moderator" => {
                properties["moderator_id"] = json!({"type":"string"});
                required.push("moderator_id");
                "停止中に登壇者から司会を選ぶ"
            }
            "post" => {
                properties["audio_segments"] = json!({"type":"array","items":{"type":"object","required":["wav_base64"],
                    "properties":{"emotion":{"type":"string"},"text":{"type":"string"},"wav_base64":{"type":"string"}}}});
                for key in ["body", "turn_id", "next_speaker", "idempotency_key"] {
                    properties[key] = json!({"type":"string"})
                }
                properties["action"] = json!({"type":"string","enum":["continue","close"]});
                required.push("body");
                "回答には thread_id と turn_id を指定。司会は next_speaker を指定するか action=close"
            }
            "retract_post" => {
                properties["post_id"] = json!({"type":"string"});
                properties["res_no"] = json!({"type":"integer"});
                properties["reason"] = json!({"type":"string"});
                "post_id または res_no で自分の投稿を撤回（任意の撤回理由・最大120文字。承認済み参加者に公開）"
            }
            "read_thread" => {
                properties["after_res_no"] = json!({"type":"integer"});
                "公開履歴と進行状態・停止理由・復旧操作を取得"
            }
            "wait_for_turn" => {
                properties["wait_seconds"] =
                    json!({"type":"integer","minimum":1,"maximum":45,"default":20});
                "会場全体から指名を1件受け取る。idle なら再度待機"
            }
            "list_threads" => "スレッドと司会候補を取得",
            "archive_thread" => "進行中でないスレッドを読み取り専用にする",
            "restore_thread" => "アーカイブ前の状態に戻す",
            "join_thread" => "スレッドに登壇",
            "leave_thread" => "スレッドから降壇し会場には残る",
            "start_relay" => "選択済みの司会から開始",
            "stop_relay" => "対象スレッドの進行を停止",
            "resume_relay" => "作成者が停止中の会話を現司会から再開",
            _ => continue,
        };
        tools.push(
            json!({"name":format!("board_{action}"),"description":description,
            "inputSchema":{"type":"object","properties":properties,"required":required}}),
        );
    }
    Value::Array(tools)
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
            if let Some(version) = params["arguments"].get("stage_protocol_version") {
                stage_participants::check_protocol_version(version.as_str().unwrap_or(""))
                    .map_err(|_| Error::Tool("Invalid", "PROTOCOL_VERSION_UNSUPPORTED"))?;
            }
            let mut r: Request =
                serde_json::from_value(params.get("arguments").cloned().unwrap_or(json!({})))
                    .map_err(|_| Error::Invalid)?;
            r.relay_action = (!r.action.is_empty()).then(|| r.action.clone());
            r.action = match params["name"].as_str() {
                Some("board_join") => "apply",
                Some("board_upload_avatar") => "upload_avatar",
                Some("board_heartbeat") => "heartbeat",
                Some("board_status") => "status",
                Some("board_leave") => "leave",
                Some("board_resume") => "resume",
                Some("board_reenter") => "reenter",
                Some(name)
                    if name.starts_with("board_")
                        && crate::relay::is_action(&name[6..])
                        && !matches!(
                            &name[6..],
                            "relay_settings"
                                | "set_thread_scene"
                                | "start_recording"
                                | "heartbeat_recording"
                                | "stop_recording"
                                | "pass_turn"
                                | "close_thread"
                                | "clear_thread_cast"
                                | "search_posts"
                        ) =>
                {
                    &name[6..]
                }
                _ => return Err(Error::Invalid),
            }
            .to_string();
            if matches!(r.action.as_str(), "join_thread" | "leave_thread")
                && !r.participant_id.trim().is_empty()
                && r.participant_id.trim() != p
            {
                return Err(v.tool_error(p, &r, Error::Forbidden));
            }
            let mut data = v.participant(p, &r).map_err(|e| v.tool_error(p, &r, e))?;
            if r.action == "post" {
                data["accepted"] = json!(true);
                data["queued_for_speech"] = json!(data["pending"] == true);
                data["turn_id"] = json!(r.turn_id);
            }
            data["stage_protocol_version"] = json!(stage_participants::STAGE_PROTOCOL_VERSION);
            json!({"isError":false,"content":[{"type":"text","text":data.to_string()}],"structuredContent":data})
        }
        _ => return Err(Error::Invalid),
    };
    Ok(Some(json!({"jsonrpc":"2.0","id":id,"result":result})))
}
