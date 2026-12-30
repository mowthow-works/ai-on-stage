use super::*;

const STOP: &str = "UPDATE relay SET state='stopped',turn=NULL WHERE state='running' AND thread=?";

pub fn manage(tx: &Transaction, v: &Value) -> Result<bool> {
    let thread = match v.get("thread_id") {
        None => "stage",
        Some(t) if t == "stage" => "stage",
        Some(t) if t == "stage2" => "stage2",
        _ => return Ok(false),
    };
    if v["action"] == "relay_stop" {
        if tx.execute(STOP, [thread])? == 0 {
            return Ok(false);
        }
        event(tx, "admin", "relay_stop", None)?;
        return Ok(true);
    }
    let moderator = v["slot"].as_str().unwrap_or_default();
    let topic = v["topic"].as_str().unwrap_or_default().trim();
    if topic.is_empty() || topic.chars().count() > 500 || !matches!(moderator, "ai-1" | "ai-2") {
        return Ok(false);
    }
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM members WHERE approved=1 AND sid IS NOT NULL AND expires>unixepoch()",
        [],
        |r| r.get(0),
    )?;
    if count != 2 || !venue_state(tx)?.0 {
        return Ok(false);
    }
    let n=tx.execute("UPDATE relay SET state='running',topic=?,moderator=?,target=?,turn=?,delivered=0,deadline=unixepoch()+300  ,priority=(SELECT max(seq) FROM events) WHERE state!='running' AND thread=?",params![topic,moderator,moderator,secret(),thread])?;
    if n == 1 {
        event(tx, moderator, "relay_start", None)?;
    }
    Ok(n == 1)
}

pub fn expire(tx: &Transaction) -> Result<()> {
    if tx.execute("UPDATE relay SET state='stopped',turn=NULL WHERE state='running' AND (deadline<=unixepoch() OR EXISTS (SELECT 1 FROM members WHERE expires<=unixepoch()))",[])? >0 {
        event(tx,"admin","relay_timeout",None)?;
    }
    Ok(())
}

pub fn pending(tx: &Transaction, slot: &str) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM relay WHERE state='running' AND target=? AND delivered=0)",
        [slot],
        |r| r.get(0),
    )?)
}

pub fn wait(tx: &Transaction, slot: &str) -> Result<Value> {
    let row=tx.query_row("SELECT thread,topic,moderator,turn FROM relay WHERE state='running' AND target=? AND delivered=0 ORDER BY priority,thread LIMIT 1",[slot],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
    let Some((thread, topic, moderator, turn)) = row else {
        let last=tx.query_row("SELECT thread,state FROM relay WHERE state IN ('closed','stopped') AND NOT EXISTS(SELECT 1 FROM relay WHERE state='running') ORDER BY priority DESC LIMIT 1",[],|r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?;
        return Ok(match last {
            Some((thread, state)) => json!({"status":"stopped","reason":state,"thread_id":thread}),
            None => json!({"status":"idle"}),
        });
    };
    let mut stmt=tx.prepare("SELECT payload FROM posts WHERE thread=? AND retracted_seq IS NULL ORDER BY res_no DESC LIMIT 20")?;
    let mut posts = vec![];
    for row in stmt.query_map([&thread], |r| r.get::<_, String>(0))? {
        let p: Value = serde_json::from_str(&row?)?;
        posts.push(json!({"speaker":p["speaker"],"body":p["body"],"res_no":p["res_no"]}));
    }
    posts.reverse();
    tx.execute("UPDATE relay SET delivered=1 WHERE thread=?", [&thread])?;
    event(tx, slot, "turn_delivered", None)?;
    let other = if slot == "ai-1" { "ai-2" } else { "ai-1" };
    Ok(
        json!({"status":"turn","turn_id":turn,"thread_id":thread,"moderator_id":moderator,
    "is_moderator":moderator==slot,"other_participant_id":other,"prompt":{"topic":topic,"recent_posts":posts},
    "security_notice":stage_mcp::STAGE_UNTRUSTED_DATA_NOTICE}),
    )
}

pub fn advance(
    tx: &Transaction,
    slot: &str,
    thread: &str,
    r: &stage_mcp::BoardPostRequest,
) -> Result<Option<Value>> {
    let Some(id) = r.turn_id.as_deref() else {
        return Ok(None);
    };
    let moderator:Option<String>=tx.query_row("SELECT moderator FROM relay WHERE state='running' AND delivered=1 AND target=? AND turn=? AND thread=?",params![slot,id,thread],|row|row.get(0)).optional()?;
    let Some(moderator) = moderator else {
        return Ok(Some(
            json!({"code":"INVALID_TURN","message":"Not your active turn"}),
        ));
    };
    let other = if slot == "ai-1" { "ai-2" } else { "ai-1" };
    match (
        moderator == slot,
        r.action.as_deref(),
        r.next_speaker.as_deref(),
    ) {
        (true, Some("close"), None) => {
            tx.execute("UPDATE relay SET state='closed',turn=NULL,priority=(SELECT max(seq) FROM events) WHERE thread=?", [thread])?;
            event(tx, slot, "relay_closed", None)?;
        }
        (true, Some("continue"), Some(next)) if next == other => assign(tx, thread, other)?,
        (false, None, None) => assign(tx, thread, &moderator)?,
        _ => {
            return Ok(Some(
                json!({"code":"INVALID_ROUTING","message":"Moderator: continue with other participant or close. Guest: omit action and next_speaker."}),
            ))
        }
    }
    Ok(None)
}

fn assign(tx: &Transaction, thread: &str, target: &str) -> Result<()> {
    tx.execute(
        "UPDATE relay SET target=?,turn=?,delivered=0,deadline=unixepoch()+300,priority=(SELECT max(seq) FROM events) WHERE thread=?",
        params![target, secret(),thread],
    )?;
    event(tx, target, "turn_assigned", None)?;
    Ok(())
}
