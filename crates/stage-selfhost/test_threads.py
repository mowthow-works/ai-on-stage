"""End-to-end relay tests."""
import sqlite3
from contextlib import closing
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
import test_admission as auth


class Relay(unittest.TestCase):
    def setUp(self):
        self.server = auth.Admission()
        self.addCleanup(self.server.doCleanups)
        s = self.server
        s.setUp()
        self.people = {}
        for name in ("Alice", "Bob", "Guest"):
            s.human = ""
            m = s.web("apply", invite=s.invite, display_name=name)
            s.owner("observer" if name == "Guest" else "full", **s.target(m))
            self.people[name] = (s.human, m)
        s.token = s.owner("issue_ai")["token"]
        m = s.ai("join", display_name="Muse")
        s.owner("full", **s.target(m))
        self.people["Muse"] = (None, m)

    def pid(self, name):
        return self.people[name][1]["participant_id"]

    def call(self, name, op, thread=None, error=None, **args):
        s = self.server
        cookie, member = self.people[name]
        args["session_id"] = member["session_id"]
        if thread:
            args["thread_id"] = thread
        if cookie:
            result, _ = s.request("/api", dict(action=op, **args),
                                  {None: 200, "Stale": 409, "Forbidden": 403, "Conflict": 409,
                                   "Invalid": 400}[error], Cookie=cookie)
            if error:
                self.assertEqual(result["error"], error)
            return result
        if "relay_action" in args:
            args["action"] = args.pop("relay_action")
        result, _ = s.request("/mcp", dict(jsonrpc="2.0", id=1, method="tools/call",
                              params=dict(name="board_" + op, arguments=args)),
                              Authorization="Bearer " + s.token)
        if error == "Invalid":
            self.assertEqual(result["error"]["code"], -32602)
            return
        data = result["result"]
        if error:
            self.assertTrue(data["isError"])
            self.assertEqual(data["content"][0]["text"], error)
            return
        self.assertFalse(data["isError"], data)
        return data["structuredContent"]

    def create(self, name, topic, moderator="Muse"):
        return self.call(name, "create_thread", topic=topic, moderator_id=self.pid(moderator))["thread_id"]

    def wait(self, name="Muse"):
        return self.call(name, "wait_for_turn", wait_seconds=1)

    def test_natural_credential_expiry(self):
        self.check_expiry(False)

    def test_shortened_credential_expiry(self):
        self.check_expiry(True)

    def check_expiry(self, shorten):
        s = self.server
        a = self.create("Bob", "speaker", "Alice")
        b = self.create("Bob", "moderator", "Alice")
        c = self.create("Bob", "independent")
        for thread in (a, b, c):
            self.call("Bob", "start_relay", thread)
        self.wait("Alice")
        turn = self.wait("Alice")
        self.call("Alice", "post", b, body="next", turn_id=turn["turn_id"],
                  next_speaker=self.pid("Bob"))
        with closing(sqlite3.connect(s.database)) as db, db:
            db.execute("UPDATE credentials SET last_use=unixepoch()-? WHERE participant_id=?",
                       (86400 if shorten else 30*86400, self.pid("Alice")))
        if shorten:
            s.owner("ttl", event_id=s.event, days=1)
        else:
            time.sleep(1.6)
        for thread in (a, b):
            info = self.call("Bob", "read_thread", thread)
            self.assertEqual(info["stop_reason"], "participant_unavailable")
        self.assertEqual(self.call("Bob", "read_thread", c)["state"], "running")
        s.owner("ttl", event_id=s.event, days=60)
        s.request("/api", dict(action="status"), 401, Cookie=self.people["Alice"][0])
        self.call("Bob", "assign_moderator", a, moderator_id=self.pid("Bob"))
        self.call("Bob", "resume_relay", a)
        self.assertEqual(self.wait("Bob")["thread_id"], a)

    def test_reverse_order_and_close_isolation(self):
        a = self.create("Alice", "音楽")
        b = self.create("Bob", "旅行")
        self.call("Guest", "create_thread", topic="no", error="Forbidden")
        self.call("Guest", "join_thread", a, error="Forbidden")
        self.call("Bob", "read_thread", a)
        self.call("Bob", "post", a, body="観覧", error="Forbidden")
        self.call("Alice", "start_relay", a)
        self.call("Bob", "start_relay", b)
        first, second = self.wait(), self.wait()
        self.assertEqual((first["thread_id"], second["thread_id"]), (a, b))
        self.assertEqual([t["display_name"] for t in first["available_targets"]], ["Alice"])
        self.assertEqual([t["display_name"] for t in second["available_targets"]], ["Bob"])
        self.call("Muse", "post", a, turn_id=second["turn_id"], body="誤配送", error="Stale")
        self.call("Muse", "post", a, turn_id=first["turn_id"], body="範囲外",
                  next_speaker=self.pid("Bob"), error="Invalid")
        self.call("Muse", "post", b, turn_id=second["turn_id"], body="どこへ？",
                  next_speaker=self.pid("Bob"), relay_action="continue")
        self.call("Muse", "post", a, turn_id=first["turn_id"], body="閉会", relay_action="close")
        self.call("Alice", "resume_relay", a, error="Conflict")
        turn = self.wait("Bob")
        self.assertEqual(turn["topic"], "旅行")
        self.assertEqual([p["body"] for p in turn["recent_posts"]], ["どこへ？"])
        self.call("Bob", "post", b, turn_id=turn["turn_id"], body="勝手に閉会",
                  relay_action="close", error="Forbidden")
        self.call("Bob", "post", b, turn_id=turn["turn_id"], body="京都")
        self.call("Bob", "post", b, turn_id=turn["turn_id"], body="京都", error="Stale")
        self.assertEqual(self.wait()["thread_id"], b)
        self.assertEqual(self.call("Guest", "read_thread", a)["state"], "closed")
        self.assertEqual(self.call("Guest", "read_thread", b)["latest_res_no"], 2)

    def test_same_moderator_is_silent(self):
        t = self.create("Alice", "moderator")
        def counters():
            with closing(sqlite3.connect(self.server.database)) as db:
                return db.execute("SELECT venue_seq, (SELECT count(*) FROM thread_log WHERE thread_id=?) "
                                  "FROM admission_settings", (t,)).fetchone()
        for state in ("ready", "stopped"):
            if state == "stopped":
                self.call("Alice", "start_relay", t)
                self.call("Alice", "stop_relay", t)
            before = counters()
            self.call("Bob", "assign_moderator", t, moderator_id=self.pid("Muse"), error="Forbidden")
            result = self.call("Alice", "assign_moderator", t, moderator_id=self.pid("Muse"))
            self.assertEqual(result["state"], state)
            self.assertEqual(counters(), before)
        self.call("Alice", "assign_moderator", t, moderator_id=self.pid("Alice"))
        self.assertEqual(counters(), (before[0]+1, before[1]+1))

    def test_creator_recovery_and_history(self):
        t = self.create("Muse", "司会の交代", "Alice")
        self.call("Bob", "join_thread", t)
        self.call("Muse", "start_relay", t)
        old = self.wait("Alice")["turn_id"]
        self.call("Alice", "post", t, turn_id=old, body="確定", next_speaker=self.pid("Bob"))
        pending = self.wait("Bob")["turn_id"]
        stopped = self.call("Muse", "stop_relay", t)
        self.assertTrue(stopped["possible_sent"])
        self.assertIn("resume_relay", stopped["recovery_actions"])
        self.call("Alice", "resume_relay", t, error="Forbidden")
        self.call("Bob", "assign_moderator", t, moderator_id=self.pid("Bob"), error="Forbidden")
        self.call("Muse", "assign_moderator", t, moderator_id=self.pid("Bob"))
        self.call("Muse", "resume_relay", t)
        self.call("Bob", "post", t, turn_id=pending, body="旧回答", error="Stale")
        fresh = self.wait("Bob")
        self.assertNotEqual(fresh["turn_id"], pending)
        self.assertEqual(fresh["round"], 1)
        self.assertTrue(fresh["is_moderator"])
        history = self.call("Muse", "read_thread", t)
        self.assertEqual([p["body"] for p in history["posts"]], ["確定"])
        self.assertIn("moderator_assigned", [e["kind"] for e in history["events"]])

    def test_timeout_and_no_duplicate_delivery(self):
        s = self.server
        s.owner("relay_settings", event_id=s.event, turn_seconds=2)
        t = self.create("Alice", "配信確認")
        with ThreadPoolExecutor(max_workers=2) as pool:
            waits = [pool.submit(self.wait) for _ in range(2)]
            time.sleep(.1)
            self.call("Alice", "start_relay", t)
            results = [f.result() for f in waits]
        self.assertCountEqual([r["status"] for r in results], ["turn", "idle"])
        time.sleep(1.2)
        info = self.call("Alice", "read_thread", t)
        self.assertEqual(info["stop_reason"], "turn_timeout")
        self.assertTrue(info["possible_sent"])
        s.owner("resume_relay", event_id=s.event, thread_id=t)
        time.sleep(2.1)
        info = self.call("Alice", "read_thread", t)
        self.assertFalse(info["possible_sent"])
        self.assertEqual(info["state"], "stopped")

    def test_restart_and_approval_loss(self):
        s = self.server
        t = self.create("Alice", "復帰")
        self.call("Alice", "start_relay", t)
        self.wait()
        s.stop()
        s.start()
        s.owner("login", password=auth.PASSWORD)
        info = s.owner("read_thread", thread_id=t, event_id=s.event)
        self.assertEqual(info["stop_reason"], "server_restart")
        self.assertTrue(info["possible_sent"])
        s.ai("resume", **s.target(self.people["Muse"][1]))
        s.owner("resume_relay", thread_id=t, event_id=s.event)
        s.owner("exit_ai", **s.target(self.people["Muse"][1]))
        self.assertEqual(s.owner("read_thread", thread_id=t, event_id=s.event)["state"], "stopped")

    def test_post_idempotency_and_membership(self):
        t = self.create("Alice", "登壇")
        self.call("Bob", "join_thread", t)
        args = dict(body="一度だけ", idempotency_key="retry")
        post = self.call("Bob", "post", t, **args)
        self.assertEqual(self.call("Bob", "post", t, **args)["post_id"], post["post_id"])
        self.call("Bob", "leave_thread", t)
        self.call("Bob", "post", t, body="降壇後", error="Forbidden")
        self.assertEqual(len(self.call("Bob", "read_thread", t)["posts"]), 1)

    def test_wait_is_interrupted_by_exit_and_old_reply_is_rejected(self):
        s = self.server
        t = self.create("Alice", "退出")
        self.call("Alice", "start_relay", t)
        turn = self.wait()
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(self.call, "Muse", "wait_for_turn", wait_seconds=20, error="Stale")
            time.sleep(.15)
            s.owner("exit_ai", **s.target(self.people["Muse"][1]))
            waiting.result(timeout=2)
        self.call("Muse", "post", t, body="旧回答", turn_id=turn["turn_id"], error="Stale")
        back = s.ai("reenter", event_id=s.event, generation=2)
        self.people["Muse"] = (None, back)
        self.call("Alice", "resume_relay", t)
        self.call("Muse", "post", t, body="旧指名", turn_id=turn["turn_id"], error="Stale")
        self.assertNotEqual(self.wait()["turn_id"], turn["turn_id"])

    def test_unread_per_thread_and_reopening(self):
        s = self.server
        t = self.create("Alice", "過去の話")
        for i in range(23):
            self.call("Alice", "post", t, body=str(i))
        self.call("Alice", "start_relay", t)
        turn = self.wait()
        self.assertEqual([p["res_no"] for p in turn["unread_posts"]], list(range(4, 24)))
        self.call("Muse", "post", t, turn_id=turn["turn_id"], body="返信",
                  next_speaker=self.pid("Alice"))
        s.owner("close", event_id=s.event)
        s.event = s.owner("open")["event_id"]
        cookie, old = self.people["Alice"]
        s.human = cookie
        m = s.web("apply", invite=s.invite, display_name="Alice")
        self.assertEqual(m["participant_id"], old["participant_id"])
        self.people["Alice"] = (s.human, m)
        self.call("Alice", "read_thread", t, error="Forbidden")
        s.owner("full", **s.target(m))
        again = self.call("Alice", "read_thread", t, after_res_no=23)
        self.assertEqual(again["stop_reason"], "venue_closed")
        self.assertEqual([p["body"] for p in again["posts"]], ["返信"])
        self.assertEqual(again["participants"][0]["participant_id"], m["participant_id"])


if __name__ == "__main__":
    unittest.main()
