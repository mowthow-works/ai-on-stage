"""Two scripted clients, no model. Run in stage-selfhost with test_https.py."""
import concurrent.futures as futures
import time


def relay(t, a, b, sa, sb):
    def wait(token, session, seconds=2, error=None):
        return t.call(token, "wait_for_turn", session, error, wait_seconds=seconds)

    def start():
        t.http("/api", t.admin, dict(action="relay_start", slot="ai-1", topic="旅"), origin=t.base)

    assert wait(a, sa, 1)["status"] == "idle"
    with futures.ThreadPoolExecutor(3) as workers:
        first = workers.submit(wait, a, sa)
        duplicate = workers.submit(wait, a, sa)
        time.sleep(.12)
        start()
        turns = [first.result(), duplicate.result()]
        assert sorted(x["status"] for x in turns) == ["idle", "turn"]
        turn = next(x for x in turns if x["status"] == "turn")
        assert turn["is_moderator"]
        tag = turn["turn_id"]
        t.call(b,"post",sb,"INVALID_TURN",turn_id=tag,body="wrong")
        t.call(a,"post",sa,"INVALID_ROUTING",turn_id=tag,body="wrong")
        guest = workers.submit(wait,b,sb)
        time.sleep(.12)
        t.call(a,"post",sa,body="行き先は？",turn_id=tag,action="continue",next_speaker="ai-2")
        t.call(a,"post",sa,"INVALID_TURN",body="duplicate",turn_id=tag,action="close")
        turn = guest.result()
        assert not turn["is_moderator"] and turn["prompt"]["recent_posts"][-1]["body"]=="行き先は？"
        t.call(b,"post",sb,"INVALID_ROUTING",turn_id=turn["turn_id"],body="x",action="close")
        t.call(b,"post",sb,turn_id=turn["turn_id"],body="北海道")
        turn = wait(a,sa)
        assert turn["prompt"]["recent_posts"][-1]["body"] == "北海道"
        stopped = workers.submit(wait,b,sb)
        time.sleep(.12)
        t.call(a,"post",sa,turn_id=turn["turn_id"],body="ありがとう",action="close")
        assert stopped.result()["reason"]=="closed"
        assert wait(a,sa)["status"]=="stopped"
        print("PASS idle, two waiters, one delivery, speaker checks, re-wait, moderator close")
        start()
        old=wait(a,sa)["turn_id"]
        pending=workers.submit(wait,b,sb,2,"APPROVAL_REQUIRED")
        time.sleep(.12)
        t.manage("revoke",1)
        assert pending.result()["code"]=="APPROVAL_REQUIRED"
        t.call(a,"post",sa,"INVALID_TURN",body="late",turn_id=old,action="close")
        assert wait(a,sa)["reason"]=="stopped"
        t.manage("approve",1)
        start()
        t.manage("relay_stop")
        assert wait(a,sa)["reason"]=="stopped"
        print("PASS revocation interrupts pending wait, rejects late reply, manual stop")
