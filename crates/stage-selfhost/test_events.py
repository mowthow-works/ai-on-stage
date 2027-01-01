"""Browser change stream integration tests."""
import json
import os
import sqlite3
import subprocess
import time
import unittest
from contextlib import closing
from urllib.request import Request, urlopen
import test_admission as auth
import test_threads


def read_event(response):
    fields = {}
    while True:
        line = response.readline()
        if not line:
            raise AssertionError("unexpected EOF")
        line = line.decode().strip()
        if not line:
            if fields:
                return fields
            continue
        if not line.startswith(":"):
            key, value = line.split(":", 1)
            fields[key] = value.strip()


class Events(unittest.TestCase):
    setUp = test_threads.Relay.setUp
    call = test_threads.Relay.call
    create = test_threads.Relay.create
    pid = test_threads.Relay.pid

    def args(self, thread="", who="Alice"):
        m = self.people[who][1]
        return dict(session_id=m["session_id"], event_id=m["event_id"],
                    generation=m["generation"], thread_id=thread)

    def snap(self, thread="", who="Alice"):
        return self.server.request("/snapshot", self.args(thread, who),
                                   Cookie=self.people[who][0])[0]

    def stream(self, cursor, thread="", last=None, summaries=False):
        headers = {"Content-Type": "application/json", "Cookie": self.people["Alice"][0]}
        if last is not None:
            headers["Last-Event-ID"] = str(last)
        data = dict(self.args(thread), venue_seq=cursor, thread_summaries=summaries)
        response = urlopen(Request(self.server.base + "/events", json.dumps(data).encode(),
                                   headers), timeout=5)
        self.addCleanup(response.close)
        self.assertEqual(response.headers.get_content_type(), "text/event-stream")
        return response

    def change(self, stream, kind):
        event = read_event(stream)
        while event["event"] == "change" and json.loads(event["data"])["kind"] == "checkpoint":
            event = read_event(stream)
        self.assertEqual(event["event"], "change")
        data = json.loads(event["data"])
        self.assertEqual(data["kind"], kind)
        return int(event["id"]), data

    def test_optional_sidebar_summary_excludes_other_post_and_playback(self):
        a, b = self.create("Alice", "music"), self.create("Bob", "travel")
        stream = self.stream(self.snap(a)["venue_seq"], a, summaries=True)
        self.call("Bob", "post", b, body="Kyoto")
        _, summary = self.change(stream, "summary")
        self.assertEqual(set(summary), {"kind", "thread_id", "count", "updated_at"})
        self.assertEqual((summary["thread_id"], summary["count"]), (b, 1))
        self.call("Alice", "post", a, body="Jazz")
        self.assertEqual(self.change(stream, "posted")[1]["post"]["body"], "Jazz")

    def test_multiple_tabs_and_replay(self):
        a, b = self.create("Alice", "music"), self.create("Bob", "travel")
        pos = self.snap()["venue_seq"]
        lobby, first, second = self.stream(pos), self.stream(pos, a), self.stream(pos, b)
        self.server.human = ""
        self.server.web("apply", invite=self.server.invite, display_name="Private", message="secret")
        self.call("Bob", "post", b, body="Kyoto")
        self.call("Alice", "post", a, body="Jazz")
        for expected in (b, a):
            _, summary = self.change(lobby, "summary")
            self.assertEqual(set(summary), {"kind", "thread_id", "count", "updated_at"})
            self.assertEqual(summary["thread_id"], expected)
            self.assertEqual(summary["count"], 1)
        # Filtered changes can be skipped or acknowledged before the next post.
        for tab, body in ((first, "Jazz"), (second, "Kyoto")):
            for _ in range(4):
                msg = read_event(tab)
                self.assertEqual(msg["event"], "change")
                data = json.loads(msg["data"])
                if data["kind"] != "checkpoint":
                    break
            self.assertEqual(data["post"]["body"], body)
        self.assertNotIn("secret", json.dumps(self.snap(a)))
        self.call("Alice", "start_relay", a)
        turn = self.call("Muse", "wait_for_turn", wait_seconds=1)
        self.call("Muse", "post", a, turn_id=turn["turn_id"], body="done", relay_action="close")
        self.assertEqual(self.snap(b)["stage"]["state"], "ready")
        self.assertEqual(self.snap(a)["stage"]["state"], "closed")
        cursor = int(msg["id"])
        replay = self.stream(0, b, last=cursor)
        self.assertEqual(self.change(replay, "closed")[1]["thread_id"], a)

    def test_retraction_without_old_body(self):
        t = self.create("Alice", "撤回")
        start = self.snap(t)["venue_seq"]
        post = self.call("Muse", "post", t, body="old text")
        self.call("Alice", "retract_post", t, post_id=post["post_id"], error="Forbidden")
        self.call("Muse", "retract_post", t, res_no=1)
        events = self.stream(start, t)
        for kind in ("posted", "withdrawn"):
            _, data = self.change(events, kind)
            self.assertTrue(data["post"]["withdrawn"])
            self.assertNotIn("old text", json.dumps(data))
        self.assertNotIn("old text", json.dumps(self.snap(t)))
        self.assertEqual(self.snap(t)["stage"]["latest_res_no"], 1)

    def test_presence_and_roles(self):
        s = self.server
        t = self.create("Alice", "登壇")
        pos = self.snap()["venue_seq"]
        self.call("Alice", "heartbeat")
        self.call("Bob", "heartbeat")
        self.assertEqual(self.snap()["venue_seq"], pos)
        self.call("Bob", "join_thread", t)
        self.call("Bob", "leave_thread", t)
        s.owner("observer", **s.target(self.people["Bob"][1]))
        with closing(sqlite3.connect(s.database)) as db, db:
            db.execute("UPDATE event_members SET seen=unixepoch()-40 WHERE participant_id=?",
                       (self.pid("Bob"),))
        self.call("Bob", "heartbeat")
        events = self.stream(pos)
        for kind in ("joined", "left", "permissions", "offline", "online"):
            self.assertEqual(self.change(events, kind)[1]["participant_id"], self.pid("Bob"))

    def test_privilege_loss_and_old_tab(self):
        s = self.server
        cookie, alice = self.people["Alice"]
        s.owner("delegate", **s.target(alice))
        pos = self.snap()["venue_seq"]
        s.human = ""
        s.web("apply", invite=s.invite, display_name="New", message="private")
        self.assertIn("private", json.dumps(self.snap()["management"]))
        s.owner("undelegate", **s.target(alice))
        live = self.stream(pos)
        self.change(live, "permissions")
        self.assertNotIn("management", self.snap())
        old = dict(self.args(), venue_seq=pos)
        self.call("Alice", "leave")
        self.assertEqual(read_event(live)["event"], "end")
        s.request("/events", old, 409, Cookie=cookie)
        s.human = cookie
        back = s.web("reenter", event_id=s.event, generation=2)
        self.people["Alice"] = (cookie, back)
        s.request("/events", old, 409, Cookie=cookie)
        s.owner("revoke", **s.target(back))
        s.request("/events", dict(self.args(), venue_seq=pos), 409, Cookie=cookie)

    def test_retention_and_gap(self):
        s = self.server
        high = self.snap()["venue_seq"]
        with closing(sqlite3.connect(s.database)) as db, db:
            db.execute("UPDATE venue_changes SET created_at=unixepoch()-86401")
        for cursor in (high-1, high+1):
            self.assertEqual(read_event(self.stream(cursor))["event"], "reset")
        self.create("Alice", "next")
        self.assertGreater(self.snap()["venue_seq"], high)
        with closing(sqlite3.connect(s.database)) as db, db:
            db.execute("DELETE FROM venue_changes WHERE venue_seq=?", (high+1,))
        self.assertEqual(read_event(self.stream(high))["event"], "reset")


@unittest.skipUnless(os.getenv("STAGE_DOCKER_CHECK") == "1", "requires dedicated Docker Compose project")
class ContainerRestart(unittest.TestCase):
    def test_restart(self):
        if os.environ.get("COMPOSE_PROJECT_NAME") != "stage61events":
            self.fail("use an isolated stage61events project")
        for resource in (["ps", "-aq"], ["volume", "ls", "-q"]):
            used = subprocess.check_output(["docker", *resource, "--filter",
                                            "label=com.docker.compose.project=stage61events"])
            self.assertFalse(used, "project already in use")
        s = auth.Admission()
        s.base = "http://127.0.0.1:" + os.environ["STAGE_PORT"]
        s.human = s.admin = ""
        def compose(*args):
            subprocess.run(["docker", "compose", *args], check=True,
                           env=dict(os.environ, AI_ON_STAGE_ADMIN_PASSWORD=auth.PASSWORD))
        def start():
            compose("up", "-d", "--no-build", "--force-recreate")
            for _ in range(60):
                try:
                    with urlopen(s.base + "/health", timeout=1):
                        return
                except OSError:
                    time.sleep(.2)
            self.fail("server not ready")
        self.addCleanup(compose, "down", "-v", "--rmi", "local")
        start()
        s.owner("login", password=auth.PASSWORD)
        settings = s.owner("open")
        s.event, s.invite = settings["event_id"], settings["invite"]
        m = s.apply()
        s.owner("full", **s.target(m))
        args = dict(s.target(m), session_id=m["session_id"])
        old = s.request("/snapshot", args, Cookie=s.human)[0]
        start()
        s.request("/events", dict(args, venue_seq=old["venue_seq"]), 409, Cookie=s.human)
        new = s.web("resume", **s.target(m))
        self.assertNotEqual(new["session_id"], m["session_id"])
        args.update(session_id=new["session_id"], venue_seq=old["venue_seq"])
        req = Request(s.base+"/events", json.dumps(args).encode(),
                      {"Cookie":s.human, "Content-Type":"application/json"})
        with urlopen(req, timeout=5) as response:
            for expected in ("offline", "online"):
                change = read_event(response)
                self.assertEqual(json.loads(change["data"])["kind"], expected)
                self.assertGreater(int(change["id"]), old["venue_seq"])


if __name__ == "__main__":
    unittest.main()
