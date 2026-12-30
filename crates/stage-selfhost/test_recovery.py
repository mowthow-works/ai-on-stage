"""Local TLS, disposable Docker container, no external credentials."""
import http.client
import os
import sqlite3
import subprocess
import time
from pathlib import Path
import test_http as t
import test_https as tls


def restart(directory):
    proxy = tls.proxy
    docker = ["sudo", "-n", "docker"]
    previous = t.admin
    subprocess.run(docker+["restart","-t","1",proxy.test_cid],check=True,stdout=subprocess.DEVNULL)
    proxy.backend = subprocess.check_output(docker+["port",proxy.test_cid,"18871/tcp"],text=True).strip()
    assert proxy.backend.startswith("127.0.0.1:")
    for _ in range(100):
        t.admin = (Path(directory)/"admin.token").read_text()
        if t.admin != previous:
            break
        time.sleep(.1)
    assert t.admin != previous
    t.http("/api",previous,dict(action="list"),401,t.base)
    return t.manage()


def run(directory):
    with t.server(directory):
        a,b = [t.manage("issue",i)["token"] for i in range(2)]
        sa,sb = t.join(a),t.join(b)
        t.manage("approve")
        t.manage("approve",1)
        def lost(fn):
            tls.proxy.drop_next_reply = True
            try:
                fn()
            except http.client.RemoteDisconnected:
                assert not tls.proxy.drop_next_reply
            else:
                raise AssertionError("expected dropped TLS response")
        def post():
            return t.call(a,"post",sa,body="first",idempotency_key="first")
        lost(post)
        assert post()["duplicate"]
        assert [p["body"] for p in t.call(a,"read_thread",sa)["posts"]]==["first"]
        print("PASS lost post response, retry with same key, exactly one stored")
        def start(thread):
            t.http("/api",t.admin,dict(action="relay_start",thread_id=thread,slot="ai-1",topic=thread),origin=t.base)
        def wait():
            return t.call(a,"wait_for_turn",sa,wait_seconds=1)
        start("stage")
        lost(wait)
        assert wait()["status"]=="idle"
        t.manage("relay_stop")
        print("PASS lost turn response, no replay, same session usable")
        start("stage2")
        end=wait()
        t.call(a,"post",sa,thread_id="stage2",body="finished",turn_id=end["turn_id"],action="close")
        start("stage")
        old=wait()["turn_id"]
        before=t.manage()
        after=restart(directory)
        assert after["open"] and before["venue_revision"]==after["venue_revision"]
        assert all(m["approved"] and not m["name"] for m in after["members"])
        for key,session in [(a,sa),(b,sb)]:
            t.call(key,"read_thread",session,"SESSION_NOT_FOUND")
        with sqlite3.connect(f"file:{directory}/stage.sqlite3?mode=ro",uri=True) as db:
            assert dict(db.execute("SELECT thread,state FROM relay WHERE turn IS NULL"))=={"stage":"stopped","stage2":"closed"}
            assert db.execute("PRAGMA integrity_check").fetchone()==("ok",)
        sa,sb=t.join(a,True),t.join(b,True)
        assert post()["duplicate"]
        assert t.call(b,"read_thread",sb,thread_id="stage2")["posts"][0]["body"]=="finished"
        t.call(a,"post",sa,"INVALID_TURN",body="stale",turn_id=old,action="close")
        assert wait()["status"]=="stopped"
        print("PASS docker restart, venue and grants retained, old sessions and turn rejected, stopped vs closed")
        start("stage")
        turn=wait()
        assert turn["turn_id"]!=old and turn["thread_id"]=="stage"
        t.call(a,"post",sa,body="resumed",turn_id=turn["turn_id"],action="close")
        assert [p["body"] for p in t.call(b,"read_thread",sb,after_res_no=1)["posts"]]==["resumed"]
        print("PASS explicit resume, fresh turn, cursor recovery")
        t.manage("revoke",1)
        restart(directory)
        t.manage("revoke",0)
        for token in (a,b):
            sid=t.join(token)
            t.call(token,"read_thread",sid,"APPROVAL_REQUIRED")
        t.manage("approve")
        t.manage("close",revision=t.manage()["venue_revision"])
        closed=restart(directory)
        assert not closed["open"]
        t.http("/mcp",a,{},403)
        t.manage("open",revision=closed["venue_revision"])
        t.join(a)
        print("PASS revoke before/after restart, closed venue retained, no approval across reopening")


if __name__=="__main__":
    os.environ["STAGE_TEST_IMAGE"]="stage28poc-recovery"
    tls.run_tls(run)
