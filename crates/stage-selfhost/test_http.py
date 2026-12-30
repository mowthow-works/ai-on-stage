"""Run from crates/stage-selfhost after cargo build. No external services."""
import concurrent.futures
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import urllib.request
import urllib.error
from contextlib import contextmanager


@contextmanager
def server(directory):
    global base, admin
    process = subprocess.Popen(
        ["../../target/debug/stage-selfhost"], stdout=subprocess.PIPE, text=True,
        env=dict(os.environ, STAGE_DATA=directory, STAGE_PORT="0"))
    try:
        base = process.stdout.readline().strip().rstrip("/")
        assert base.startswith("http://127.0.0.1:")
        admin = (Path(directory) / "admin.token").read_text()
        yield
    finally:
        process.kill()
        process.wait()


def http(path, key, value, expected=200, origin=None, csrf=True):
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Authorization"] = "Bearer " + key
    if origin:
        headers["Origin"] = origin
    if csrf:
        headers["X-Stage-CSRF"] = "1"
    req = urllib.request.Request(base + path, json.dumps(value).encode(), headers)
    try:
        with urllib.request.urlopen(req, timeout=6) as res:
            assert res.status == expected
            return json.load(res) if expected == 200 else None
    except urllib.error.HTTPError as e:
        assert e.code == expected, (path, expected, e.code)


def manage(action="list", i=0, revision=None, expected=200):
    if action != "list" and revision is None:
        revision = manage()["members"][i]["revision"]
    return http("/api", admin, dict(action=action, slot=f"ai-{i+1}", revision=revision),
                expected, base)


def call(token, name, sid=None, error=None, **args):
    args.update(stage_protocol_version="0.2")
    if sid:
        args.update(session_id=sid)
        if name != "wait_for_turn":
            args.setdefault("thread_id","stage")
    result = http("/mcp", token, dict(jsonrpc="2.0", id=1, method="tools/call",
                  params=dict(name="board_" + name, arguments=args)))["result"]
    data = result["structuredContent"]
    assert json.loads(result["content"][0]["text"]) == data
    assert result["isError"] == bool(error) and data.get("code") == error, (name, data.get("code"))
    return data


def join(token, approved=False):
    result = call(token, "join", display_name="Same", identity_key="same",
                include_history=True)
    assert "history" not in result and result["permissions"]["can_read"] == approved
    assert not result["active_threads"]
    return result["session_id"]


def run(directory):
    with server(directory):
        assert "参加管理" in urllib.request.urlopen(base).read().decode()
        assert b"X-Stage-CSRF" in urllib.request.urlopen(base + "/admin.js").read()
        a, b = [manage("issue", i)["token"] for i in range(2)]
        for key in (None, "invalid", admin):
            http("/mcp", key, {"method":"tools/call"}, 401)
        http("/mcp?token=fake", a, {}, 403)
        http("/api", a, {}, 401, base)
        http("/api", admin, {}, 403, base, False)
        http("/api", admin, {}, 403, "https://other.invalid")
        http("/api", admin, {}, 403)
        http("/mcp", a, {}, 403, "https://other.invalid")
        init = http("/mcp", a, dict(jsonrpc="2.0", id=1, method="initialize"))
        assert init["result"]["protocolVersion"] == "2025-03-26"
        http("/mcp", a, dict(jsonrpc="2.0", method="notifications/initialized"), 202)
        tools = http("/mcp", a, dict(jsonrpc="2.0", id=2, method="tools/list"))
        names = {t["name"] for t in tools["result"]["tools"]}
        assert {"board_join","board_post","board_read_thread"} <= names
        assert "board_wait_for_turn" in names
        print("PASS authentication, UI assets, Origin, CSRF, MCP handshake")
        sa, sb = join(a), join(b)
        denied = "POST_APPROVAL_REQUIRED"
        call(a, "post", sa, denied, body="no")
        call(b, "read_thread", sa, "SESSION_NOT_FOUND")
        manage("approve")
        call(b, "post", sa, "SESSION_NOT_FOUND", body="no")
        manage("revoke")
        call(a, "read_thread", sa, "APPROVAL_REQUIRED")
        call(a, "post", sa, denied, body="no")
        stale = manage()["members"][0]["revision"]
        old, sa = sa, join(a)
        manage("approve", revision=stale, expected=409)
        call(a, "read_thread", old, "SESSION_NOT_FOUND")
        call(a, "post", sa, denied, body="no")
        manage("approve")
        manage("approve", 1)
        print("PASS approval, cancellation, cross-session denial, stale approval")
        def send(i):
            # Four simultaneous retries for each of 12 logical posts.
            n = i % 12
            token, sid = (a, sa) if n % 2 == 0 else (b, sb)
            return call(token, "post", sid, body=f"msg-{n}", idempotency_key=str(n))
        with concurrent.futures.ThreadPoolExecutor(12) as pool:
            results = list(pool.map(send, range(48)))
        assert sum(r["duplicate"] for r in results) == 36
        assert all(results[i]["seq"] == results[i % 12]["seq"] for i in range(48))
        posts = call(a, "read_thread", sa)["posts"]
        assert [p["res_no"] for p in posts] == list(range(1,13))
        assert all(x["seq"] < y["seq"] for x,y in zip(posts,posts[1:]))
        call(a, "post", sa, "INVALID_REQUEST", body="conflict", idempotency_key="0")
        print("PASS concurrent writes and retries (48 requests, 12 posts)")
        num = results[0]["res_no"]
        call(b, "retract_post", sb, "FORBIDDEN", res_no=num)
        retract = call(a, "retract_post", sa, res_no=num)
        assert not call(a, "retract_post", sa, res_no=num)["newly_retracted"]
        p = call(a, "read_post", sa, res_no=num)["post"]
        assert p["retracted"] and "msg-0" not in json.dumps(p)
        assert not call(b, "search", sb, query="msg-0")["hits"]
        last = call(b, "post", sb, body="last")
        assert last["res_no"] == 13 and last["seq"] > retract["seq"]
        history = call(a, "read_thread", sa)["posts"]
        from test_relay import relay
        import sys
        relay(sys.modules[__name__], a, b, sa, sb)
        from test_multi import multi
        multi(sys.modules[__name__],a,b,sa,sb)
        history = call(a, "read_thread", sa)["posts"]
        rev = manage()["venue_revision"]
        closed = manage("close", revision=rev)
        assert not closed["open"] and all(not m["approved"] for m in closed["members"])
        http("/mcp", a, {}, 403)
        manage("open", revision=rev, expected=409)
        assert manage("open", revision=closed["venue_revision"])["open"]
        for token, old in ((a,sa),(b,sb)):
            call(token, "read_thread", old, "SESSION_NOT_FOUND")
            new = join(token)
            call(token, "read_thread", new, "APPROVAL_REQUIRED")
            call(token, "post", new, denied, body="no")
        sa = join(a)
        manage("approve")
        print("PASS close/reopen: both approvals reset, sessions invalid, tokens reusable")
        manage("stop", 1)
        http("/mcp", b, {}, 401)
        assert call(a, "read_thread", sa)["posts"] == history
        print("PASS retraction, seq vs res_no, independent revocation")
    with server(directory):
        http("/mcp", b, {}, 401)
        call(a, "read_thread", sa, "SESSION_NOT_FOUND")
        sa = join(a, approved=True)
        assert call(a, "read_thread", sa)["posts"] == history
        assert send(0)["duplicate"]
        manage("revoke")
        sa = join(a)
        call(a, "post", sa, denied, body="no")
        with sqlite3.connect(Path(directory) / "stage.sqlite3") as db:
            assert db.execute("PRAGMA integrity_check").fetchone() == ("ok",)
            kinds = {r[0] for r in db.execute("SELECT kind FROM events")}
            assert {"approve","revoke","stop","post","retract","restart_reset"} <= kinds
            db.execute("UPDATE members SET expires=unixepoch()-1 WHERE slot='ai-1'")
        http("/mcp", a, {}, 401)
        print("PASS process restart, persisted history and audit, approval retention, simulated expiry")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(tmp)
