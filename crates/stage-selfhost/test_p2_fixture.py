"""Operator actions for a disposable P2 fixture. No credentials are printed."""
from pathlib import Path
import http.client
import json
import sys
from urllib.parse import urlsplit
from quick_poc import admin

p = Path(sys.argv[1])
action = sys.argv[2]
origin, backend = (p / "endpoint").read_text().split()
assert backend.startswith("127.0.0.1:")
state = admin(p)
if action == "status":
    print(state["relay"],[(m["slot"],m["name"],m["approved"]) for m in state["members"]])
elif action == "start":
    c = http.client.HTTPConnection(backend,timeout=4)
    c.request("POST","/api",json.dumps(dict(action="relay_start",slot="ai-2",thread_id=sys.argv[3] if len(sys.argv)>3 else "stage",topic=sys.argv[4] if len(sys.argv)>4 else "休日の小旅行。行きたい場所と過ごし方を一つずつ話そう。")),
              {"Host":urlsplit(origin).netloc,"Origin":origin,"Content-Type":"application/json",
               "Authorization":"Bearer "+(p/"data/admin.token").read_text(),"X-Stage-CSRF":"1"})
    r=c.getresponse()
    assert r.status==200,r.status
    print(json.load(r)["relay"])
elif action == "approve":
    m=next(m for m in state["members"] if m["slot"]==sys.argv[3])
    assert m["name"]==sys.argv[4] and m["active"] and not m["approved"]
    admin(p,"approve",m["slot"],m["revision"])
    print("test approval",m["slot"])
elif action == "moderator":
    import test_http as t
    t.base=origin
    token=(p/"ai-2").read_text()
    sid=t.call(token,"join",display_name="P2-script",client_kind="agent")["session_id"]
    m=admin(p)["members"][1]
    assert m["name"]=="P2-script"
    admin(p,"approve",m["slot"],m["revision"])
    (p/"test-sid").write_text(sid)
elif action == "drive":
    import test_http as t
    t.base=origin
    token=(p/"ai-2").read_text()
    sid=(p/"test-sid").read_text()
    for i,body in enumerate(["行きたい場所は？","旅の最後は何をしたい？","閉会します。"]):
        turn=t.call(token,"wait_for_turn",sid,wait_seconds=4)
        assert turn["status"]=="turn" and turn["is_moderator"]
        if i:
            assert turn["prompt"]["recent_posts"][-1]["speaker"]=="ai-1"
        routing={"action":"continue","next_speaker":"ai-1"} if i<2 else {"action":"close"}
        t.call(token,"post",sid,turn_id=turn["turn_id"],body=body,**routing)
    posts=t.call(token,"read_thread",sid)["posts"]
    assert [x["speaker"] for x in posts]==["ai-2","ai-1","ai-2","ai-1","ai-2"]
    print("PASS 5 posts, state",admin(p)["relay"])
