"""Run inside the WSL prototype via stdin/stdout. Only disposable test data leaves WSL."""
import json
import os
import sys
from pathlib import Path

os.chdir(Path.home() / "ai-on-stage-selfhost/crates/stage-selfhost")
sys.path.insert(0, os.getcwd())
import test_http as suite
import test_https as tls
from test_recovery import restart

def read_or_reconnect(clients, index, thread, cursor):
    key, sid = clients[index]
    args = dict(stage_protocol_version="0.2", session_id=sid, thread_id=thread,
                after_res_no=cursor)
    response = suite.http("/mcp", key, dict(jsonrpc="2.0", id=1, method="tools/call",
        params=dict(name="board_read_thread", arguments=args)))["result"]
    if not response["isError"]:
        return response["structuredContent"]
    if response["structuredContent"].get("code") != "SESSION_NOT_FOUND":
        raise RuntimeError("Unexpected read failure")
    # Never retry a post or request approval here. Only repeat the interrupted read.
    joined = suite.call(key, "join", display_name=["旅人","天文部"][index], client_kind="agent")
    assert joined["permissions"]["can_read"] and joined["session_id"] != sid
    clients[index] = (key, joined["session_id"])
    print("Rejoined after SESSION_NOT_FOUND:", thread, file=sys.stderr)
    return suite.call(key, "read_thread", joined["session_id"], thread_id=thread, after_res_no=cursor)

def run(directory):
    with suite.server(directory):
        clients = []
        for i in range(2):
            token = suite.manage("issue", i)["token"]
            session = suite.call(token, "join", display_name=["旅人", "天文部"][i],
                                 client_kind="agent")["session_id"]
            suite.manage("approve", i)
            clients.append((token, session))
        print("READY", flush=True)
        for line in sys.stdin:
            command, thread, arg = json.loads(line)
            assert thread in ("stage", "stage2")
            token, sid = clients[int(thread == "stage2")]
            if command == "restart":
                assert restart(directory)["open"]
                result = {"restarted": True}
            elif command == "post":
                result = suite.call(token, "post", sid, thread_id=thread, body=arg)
            else:
                assert command == "read"
                result = read_or_reconnect(clients, int(thread == "stage2"), thread, arg)
            print(json.dumps(result), flush=True)

os.environ["STAGE_TEST_IMAGE"] = "stage28poc-recovery"
tls.run_tls(run)
