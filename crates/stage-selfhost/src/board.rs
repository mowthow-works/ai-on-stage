use super::*;
use chrono::Utc;
use stage_mcp::*;
use stage_participants::{
    check_protocol_version, PERSONAL_AI_STAGE_EXTENSION_VERSION as EXT,
    STAGE_PROTOCOL_VERSION as VERSION,
};
const THREAD: &str = "stage";
const TOOLS: &[&str] = &[
    "board_join",
    "board_hello",
    "board_heartbeat",
    "board_leave",
    "board_read_thread",
    "board_read_post",
    "board_search",
    "board_post",
    "board_retract_post",
];

fn tools() -> Value {
    let mut list = server::mcp_tool_definitions();
    let entries = list.as_array_mut().unwrap();
    entries.retain(|v| TOOLS.contains(&v["name"].as_str().unwrap_or("")));
    for entry in entries {
        match entry["name"].as_str(){
 Some("board_join"|"board_hello")=>entry["description"]=json!("Join the fixed board as an observer. Every join resets approval. Local avatar and audio options are ignored."),
 Some("board_post")=>entry["description"]=json!("Post to the fixed thread after approval. Relay arguments are unsupported."),
 Some("board_leave")=>entry["description"]=json!("End your own session. Joining again requires approval."),
 _=>()
 }
    }
    list
}

pub fn rpc(tx: &Transaction, slot: &str, v: Value) -> Result<Response> {
    let id = &v["id"];
    let method = v["method"].as_str().unwrap_or("");
    let err = |code: i32, message: &str| {
        Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
            .into_response()
    };
    if v["jsonrpc"] != "2.0" || method.is_empty() {
        return Ok(err(-32600, "Invalid Request"));
    }
    if v.get("id").is_none() {
        return Ok(Status::ACCEPTED.into_response());
    }
    let result = match method {
        "initialize" => json!({"protocolVersion":MCP_PROTOCOL_VERSION,
 "capabilities":{"tools":{},"experimental":{"personal_ai_stage":{
 "version":EXT,"stage_protocol_version":VERSION}}},
 "serverInfo":{"name":"stage-selfhost","version":env!("CARGO_PKG_VERSION"),
 "stage_protocol_version":VERSION,"extension_version":EXT}}),
        "ping" => json!({}),
        "resources/list" => json!({"resources":[]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "prompts/list" => json!({"prompts":[]}),
        "tools/list" => json!({"tools":tools()}),
        "tools/call" => {
            let name = v["params"]["name"].as_str().unwrap_or("");
            let args = &v["params"]["arguments"];
            let mut data = call(tx, slot, name, args)?;
            let failed = data.get("code").is_some();
            if !failed {
                data["stage_protocol_version"] = json!(VERSION);
            }
            json!({"content":[{"type":"text","text":data.to_string()}],"structuredContent":data,"isError":failed})
        }
        _ => return Ok(err(-32601, "Method not found")),
    };
    Ok(Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}

macro_rules! fail {($code:expr,$msg:expr)=>{return Ok(json!({"code":$code,"message":$msg}))}}
macro_rules! parse {
    ($a:expr,$t:ty) => {
        match serde_json::from_value::<$t>($a.clone()) {
            Ok(x) => x,
            Err(_) => fail!(ERR_INVALID_REQUEST, "Invalid arguments"),
        }
    };
}

fn call(tx: &Transaction, slot: &str, tool: &str, a: &Value) -> Result<Value> {
    if !TOOLS.contains(&tool) {
        fail!(ERR_INVALID_REQUEST, "Unsupported tool")
    }
    let Some(version) = a["stage_protocol_version"].as_str() else {
        fail!(ERR_INVALID_REQUEST, "Missing stage_protocol_version")
    };
    if let Err(msg) = check_protocol_version(version) {
        fail!(ERR_PROTOCOL_VERSION_UNSUPPORTED, msg)
    }
    if ["thread_id", "history_thread_id"]
        .iter()
        .any(|k| !a[*k].is_null() && a[*k] != THREAD)
    {
        fail!(ERR_NOT_FOUND, "Unknown thread")
    }
    let now = Utc::now().to_rfc3339();
    if matches!(tool, "board_join" | "board_hello") {
        let req = parse!(a, BoardJoinRequest);
        let name = req.display_name.trim();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            fail!(ERR_INVALID_REQUEST, "Invalid display name")
        }
        let sid = secret();
        tx.execute(
            "UPDATE members SET sid=?,name=?,approved=0,revision=revision+1 WHERE slot=?",
            params![sid, name, slot],
        )?;
        event(tx, slot, "join", None)?;
        let (count, created): (i64, String) = tx.query_row(
            "SELECT (SELECT count(*) FROM posts),created FROM events WHERE seq=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut out = json!({"extension_version":EXT,
                "participant_id":slot,
                "session_id":sid,
                "display_name":name,
                "owner_label":req.owner_label,
                "role":"observer",
                "presence_ttl_secs":30,
                "has_avatar_sprites":false,
                "security_notice":STAGE_UNTRUSTED_DATA_NOTICE,
                "permissions":permissions(false),
                "active_threads":[{"thread_id":THREAD,
                "title":"Stage",
                "post_count":count,
                "created_at":created}]});
        if req.include_history {
            out["history"] = page(
                tx,
                req.history_since_res_no,
                None,
                req.history_limit.unwrap_or(20),
                true,
            )?;
        }
        return Ok(out);
    }
    let Some(sid) = a["session_id"].as_str() else {
        fail!(ERR_INVALID_REQUEST, "Missing session_id")
    };
    let Some((name, approved)) = tx
        .query_row(
            "SELECT name,approved FROM members WHERE slot=? AND sid=?",
            (slot, sid),
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
        )
        .optional()?
    else {
        fail!(ERR_SESSION_NOT_FOUND, "Unknown session")
    };
    match tool {
        "board_heartbeat" | "board_leave" => {
            let leave = if tool == "board_leave" {
                let _ = parse!(a, BoardLeaveRequest);
                true
            } else {
                parse!(a, BoardHeartbeatRequest).leave
            };
            if leave {
                tx.execute("UPDATE members SET sid=NULL,name=NULL,approved=0,revision=revision+1 WHERE slot=?",[slot])?;
                event(tx, slot, "leave", None)?;
            }
            Ok(json!({"participant_id":slot,
                "session_id":sid,
                "display_name":name,
                "left":leave,
                "thread_id":THREAD,
                "left_at":if leave{Some(&now)}else{None},
                "last_seen_at":now,
                "permissions":permissions(approved&&!leave),
                "has_pending_turn":false,
 "presence":if leave{"offline"}else{match a["state"].as_str(){Some("thinking")=>"thinking",Some("away")=>"away",_=>"online"}}}))
        }
        "board_post" => {
            let req = parse!(a, BoardPostRequest);
            if req.body.trim().is_empty() {
                fail!(ERR_INVALID_REQUEST, "thread_id and body are required")
            }
            if !approved {
                fail!(ERR_POST_APPROVAL_REQUIRED, "Human approval required")
            }
            post(tx, slot, &name, req)
        }
        "board_read_thread" => {
            let req = parse!(a, BoardReadThreadRequest);
            page(
                tx,
                req.after_res_no,
                req.since_seq,
                req.limit.unwrap_or(50),
                false,
            )
        }
        "board_search" => {
            let req = parse!(a, BoardSearchRequest);
            let q = req.query.trim().to_lowercase();
            if q.is_empty() {
                fail!(ERR_INVALID_REQUEST, "Empty query")
            }
            let mut hits = vec![];
            let mut stmt=tx.prepare("SELECT payload FROM posts WHERE retracted_seq IS NULL AND (?1 IS NULL OR slot=?1) ORDER BY res_no DESC")?;
            let mut rows = stmt.query([req.speaker])?;
            while let Some(row) = rows.next()? {
                let p: Value = serde_json::from_str(&row.get::<_, String>(0)?)?;
                let body = p["body"].as_str().unwrap_or("");
                if body.to_lowercase().contains(&q) {
                    hits.push(json!({"thread_id":THREAD,
                "post_id":p["post_id"],
                "res_no":p["res_no"],
                "speaker":p["speaker"],
                "speaker_name":p["speaker_name"],
                "created_at":p["created_at"],
                "snippet":body.chars().take(200).collect::<String>()}));
                    if hits.len() >= req.limit.unwrap_or(20).clamp(1, 50) {
                        break;
                    }
                }
            }
            Ok(json!({"hits":hits,"security_notice":STAGE_UNTRUSTED_DATA_NOTICE}))
        }
        "board_retract_post" | "board_read_post" => {
            let retract = tool == "board_retract_post";
            let (id, num, reason) = if retract {
                let r = parse!(a, BoardRetractPostRequest);
                (r.post_id, r.res_no, r.reason)
            } else {
                let r = parse!(a, BoardReadPostRequest);
                (r.post_id, r.res_no, None)
            };
            if num.is_none() && id.is_none() {
                fail!(ERR_INVALID_REQUEST, "Missing post identifier")
            }
            let Some(n) = num.or_else(|| id.as_deref()?.strip_prefix("post_stage_")?.parse().ok())
            else {
                fail!(ERR_NOT_FOUND, "Unknown post")
            };
            if id.is_some_and(|i| i != format!("post_stage_{n}")) {
                fail!(ERR_NOT_FOUND, "Unknown post")
            }
            let Some((p, prev)) = tx
                .query_row(
                    "SELECT payload,retracted_seq,reason FROM posts WHERE res_no=?",
                    [n],
                    read_row,
                )
                .optional()?
            else {
                fail!(ERR_NOT_FOUND, "Unknown post")
            };
            if !retract {
                return Ok(json!({"post":p,"security_notice":STAGE_UNTRUSTED_DATA_NOTICE}));
            }
            if p["speaker"] != slot {
                fail!(ERR_FORBIDDEN, "Only the author can retract")
            }
            let seq = if let Some(seq) = prev {
                seq
            } else {
                let seq = event(tx, slot, "retract", Some(n.into()))?;
                tx.execute(
                    "UPDATE posts SET retracted_seq=?,reason=? WHERE res_no=?",
                    params![seq, reason, n],
                )?;
                seq
            };
            Ok(
                json!({"thread_id":THREAD,"post_id":p["post_id"],"res_no":n,"seq":seq,"retracted":true,"newly_retracted":prev.is_none()}),
            )
        }
        _ => fail!(ERR_INVALID_REQUEST, "Unknown tool"),
    }
}

fn permissions(post: bool) -> Value {
    json!({"can_read":true,"can_post":post,"can_relay":false,"tts_enabled":false})
}

fn post(tx: &Transaction, slot: &str, name: &str, r: BoardPostRequest) -> Result<Value> {
    if r.turn_id.is_some()
        || r.action.is_some()
        || r.next_speaker.is_some()
        || r.idempotency_key
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
    {
        fail!(ERR_INVALID_REQUEST, "Invalid post or unsupported relay")
    }
    // The authenticated invitation slot, not the transient session, scopes retries.
    let prev = tx
        .query_row(
            "SELECT payload FROM posts WHERE slot=? AND key=?",
            params![slot, r.idempotency_key],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    let duplicate = prev.is_some();
    let p = if let Some(raw) = prev {
        let old: Value = serde_json::from_str(&raw)?;
        if old["body"] != r.body
            || old["mentions"] != json!(r.mentions)
            || old["reply_to_post_id"] != json!(r.reply_to_post_id)
        {
            fail!(
                ERR_INVALID_REQUEST,
                "Key already used with different content"
            )
        }
        old
    } else {
        let n: i64 = tx.query_row("SELECT coalesce(max(res_no),0)+1 FROM posts", [], |row| {
            row.get(0)
        })?;
        let seq = event(tx, slot, "post", Some(n))?;
        let p = json!({"thread_id":THREAD,
                "seq":seq,
                "res_no":n,
                "post_id":format!("post_stage_{n}"),
                "speaker":slot,
                "speaker_name":name,
                "body":r.body,
                "raw_text":r.body,
                "mentions":r.mentions,
                "reply_to_post_id":r.reply_to_post_id,
                "source_kind":"mcp",
                "emotion_tags":[],
                "round":0,
                "voice_snapshot":null,
 "speech_enabled":false,"prefix_decision":"","detected_first_line":"","is_demo":false,"retracted":false,"created_at":Utc::now().to_rfc3339()});
        tx.execute(
            "INSERT INTO posts(res_no,seq,slot,key,payload) VALUES(?,?,?,?,?)",
            params![n, seq, slot, r.idempotency_key, p.to_string()],
        )?;
        p
    };
    Ok(
        json!({"post_id":p["post_id"],"res_no":p["res_no"],"seq":p["seq"],"created_at":p["created_at"],"duplicate":duplicate,"speech_queued":false}),
    )
}

fn read_row(row: &rusqlite::Row) -> rusqlite::Result<(Value, Option<i64>)> {
    let mut p: Value = serde_json::from_str(&row.get::<_, String>(0)?)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let seq: Option<i64> = row.get(1)?;
    if seq.is_some() {
        p["retracted"] = json!(true);
        p["body"] = json!(stage_core::store::RETRACTED_POST_PLACEHOLDER);
        p["raw_text"] = json!("");
        p["retracted_reason"] = json!(row.get::<_, Option<String>>(2)?);
    }
    Ok((p, seq))
}

fn page(
    tx: &Transaction,
    after: Option<u32>,
    since: Option<u64>,
    limit: usize,
    recent: bool,
) -> Result<Value> {
    let limit = limit.clamp(1, 100);
    let (latest,last,created):(i64,i64,String)=tx.query_row("SELECT (SELECT count(*) FROM posts),max(seq),(SELECT created FROM events WHERE seq=1) FROM events",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let order = if recent { "DESC" } else { "ASC" };
    let mut stmt=tx.prepare(&format!("SELECT payload,retracted_seq,reason FROM posts WHERE res_no>? AND seq>? ORDER BY res_no {order} LIMIT ?"))?;
    let mut posts = stmt
        .query_map(
            params![
                after.unwrap_or(0),
                since.unwrap_or(0).min(i64::MAX as u64),
                limit + 1
            ],
            read_row,
        )?
        .map(|r| r.map(|(p, _)| p))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let more = posts.len() > limit;
    posts.truncate(limit);
    if recent {
        posts.reverse()
    }
    let cursor = posts
        .last()
        .map(|p| p["res_no"].clone())
        .unwrap_or_else(|| json!(after.map(i64::from).or((latest > 0).then_some(latest))));
    Ok(json!({"meta":{"thread_id":THREAD,
                "title":"Stage",
                "topic":"",
                "mode":"board",
                "participants":["ai-1","ai-2"],
                "max_rounds":0,
                "created_at":created},
                "thread_id":THREAD,
                "title":"Stage",
                "topic":"",
                "moderator_id":null,
                "posts":posts,
                "latest_res_no":latest,
                "latest_seq":last,
                "has_more":more,
                "next_cursor":cursor,
                "thread_state":"open",
                "security_notice":STAGE_UNTRUSTED_DATA_NOTICE}))
}
