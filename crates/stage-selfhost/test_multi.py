"""Exercise two overlapping relays via the HTTP MCP endpoint."""
from concurrent.futures import ThreadPoolExecutor
import time


def multi(t, a, b, sa, sb):
    def start(thread):
        t.http("/api", t.admin, dict(action="relay_start", slot="ai-1",
               thread_id=thread, topic=thread), origin=t.base)

    def wait(token, sid):
        return t.call(token, "wait_for_turn", sid, wait_seconds=3)

    def post(turn, text, close=False):
        token, sid = (a, sa) if turn["is_moderator"] else (b, sb)
        routing = {}
        if turn["is_moderator"]:
            routing = dict(action="close") if close else dict(action="continue",next_speaker="ai-2")
        return t.call(token,"post",sid,thread_id=turn["thread_id"],body=text,
                      turn_id=turn["turn_id"],**routing)

    with ThreadPoolExecutor(2) as pool:
        start("stage")
        start("stage2")
        jobs = [pool.submit(wait,a,sa) for _ in range(2)]
        turns = {turn["thread_id"]: turn for turn in (j.result() for j in jobs)}
        assert set(turns)=={"stage","stage2"}
        assert not turns["stage2"]["prompt"]["recent_posts"]
        t.call(a,"post",sa,"INVALID_TURN",thread_id="stage2",turn_id=turns["stage"]["turn_id"],
               action="close",body="wrong")
        post(turns["stage"],"alpha?")
        assert post(turns["stage2"],"beta?")["res_no"]==1
        one=wait(b,sb)
        assert one["thread_id"]=="stage" and one["prompt"]["recent_posts"][-1]["body"]=="alpha?"
        post(one,"alpha!")
        two=wait(b,sb)
        assert two["thread_id"]=="stage2" and [p["body"] for p in two["prompt"]["recent_posts"]]==["beta?"]
        end=wait(a,sa)
        assert end["thread_id"]=="stage"
        post(two,"beta!")
        pending=pool.submit(wait,b,sb)
        time.sleep(.15)
        post(end,"alpha end",True)
        time.sleep(.35)
        assert not pending.done()
        active=wait(a,sa)
        assert active["thread_id"]=="stage2"
        post(active,"beta again?")
        next_turn=pending.result()
        assert next_turn["thread_id"]=="stage2"
        post(next_turn,"beta again!")
        post(wait(a,sa),"beta end",True)
        assert wait(b,sb)["reason"]=="closed"
    left=t.call(a,"read_thread",sa)["posts"]
    right=t.call(a,"read_thread",sa,thread_id="stage2")["posts"]
    assert [p["body"] for p in left[-3:]]==["alpha?","alpha!","alpha end"]
    assert not any("beta" in p["body"] for p in left)
    assert [p["body"] for p in right]==["beta?","beta!","beta again?","beta again!","beta end"]
    assert not t.call(a,"search",sa,query="beta")["hits"]
    assert len(t.call(a,"search",sa,thread_id="stage2",query="beta")["hits"])==5
    print("PASS concurrent MCP waits, wrong thread rejected, independent history/search, A closed while B continued, final stop")
