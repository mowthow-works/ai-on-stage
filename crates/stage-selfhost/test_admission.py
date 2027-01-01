"""Run after cargo build -p stage-selfhost, with no external services."""
import json
import os
from pathlib import Path
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from urllib.error import HTTPError
from urllib.request import Request, urlopen

BINARY = Path(os.getenv("CARGO_TARGET_DIR", "target")) / "debug" / "stage-selfhost"
PASSWORD = secrets.token_hex()


class Admission(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.database = self.dir / "stage.sqlite3"
        self.admin = self.human = ""
        self.start()
        self.addCleanup(self.stop)
        self.owner("login", password=PASSWORD)
        opened = self.owner("open")
        self.invite = opened["invite"]
        self.event = opened["event_id"]

    def start(self):
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            addr = "127.0.0.1:%d" % s.getsockname()[1]
        self.base = "http://" + addr
        self.proc = subprocess.Popen([BINARY], env=dict(os.environ,
            AI_ON_STAGE_ADMIN_PASSWORD=PASSWORD, STAGE_DATA=str(self.dir), STAGE_BIND=addr))
        for _ in range(100):
            self.assertIsNone(self.proc.poll())
            try:
                with urlopen(self.base + "/health", timeout=1) as response:
                    self.assertEqual(json.load(response), {"status":"ok"})
                return
            except OSError:
                time.sleep(.03)
        self.stop()
        self.fail("startup timed out")

    def stop(self):
        self.proc.terminate()
        self.proc.wait(timeout=5)

    def request(self, path, data, expected=200, **headers):
        req = Request(self.base + path, json.dumps(data).encode(),
                      {"Content-Type": "application/json", **headers})
        try:
            response = urlopen(req, timeout=3)
        except HTTPError as error:
            response = error
        with response:
            self.assertEqual(response.status, expected, (path, response.read() if response.status != expected else ""))
            return json.load(response), response.headers.get("Set-Cookie")

    def owner(self, action, expected=200, **data):
        result, cookie = self.request("/admin", dict(action=action, **data), expected, Cookie=self.admin)
        if cookie:
            self.admin = cookie.split(";")[0]
        return result

    def web(self, action, expected=200, **data):
        result, cookie = self.request("/api", dict(action=action, **data), expected, Cookie=self.human)
        if cookie:
            for flag in ("HttpOnly", "Secure", "SameSite=Strict"):
                self.assertIn(flag, cookie)
            self.human = cookie.split(";")[0]
        return result

    def ai(self, name, expected=200, **args):
        result, _ = self.request("/mcp", {"jsonrpc": "2.0", "id": 1,
            "method": "tools/call", "params": {"name": "board_" + name, "arguments": args}},
            200 if expected == 409 else expected, Authorization="Bearer " + self.token)
        if expected == 409:
            self.assertTrue(result["result"]["isError"])
            self.assertEqual(result["result"]["content"][0]["text"], "Stale")
        if expected == 200:
            return result["result"]["structuredContent"]

    def target(self, m):
        return dict(event_id=self.event, participant_id=m["participant_id"], generation=m["generation"])

    def test_pending_capacity_recovered_after_rejection(self):
        first = self.web("apply", invite=self.invite, display_name="first")
        with closing(sqlite3.connect(self.database)) as db, db:
            venue = db.execute("SELECT id FROM venues").fetchone()[0]
            for n in range(1024):
                pid = f"fixture{n}"
                db.execute("INSERT INTO participants VALUES (?,?)", (venue, pid))
                db.execute("INSERT INTO event_members(venue_id,event_id,participant_id,admission) VALUES (?,?,?,?)",
                           (venue, self.event, pid, "pending" if n < 127 else "rejected"))
        self.human = ""
        self.web("apply", 409, invite=self.invite, display_name="next")
        self.owner("reject", **self.target(first))
        self.assertEqual(self.web("apply", invite=self.invite, display_name="next")["admission"], "pending")

    def apply(self):
        return self.web("apply", invite=self.invite, display_name=" Lucky ", message="hello")

    def test_approval_privacy_and_delegation(self):
        self.owner("login", 401, password="wrong")
        self.web("lobby", 401, invite=self.invite)
        self.web("apply", 403, invite="wrong", display_name="Lucky")
        user = self.apply()
        sid = user["session_id"]
        self.web("lobby", 403, session_id=sid)
        self.web("list", 403, session_id=sid, event_id=self.event)
        self.owner("delegate", 403, **self.target(user))
        self.owner("reject", reason="try again", **self.target(user))
        self.assertEqual(self.web("heartbeat", session_id=sid)["reason"], "try again")
        new = self.apply()
        self.assertEqual(new["participant_id"], user["participant_id"])
        self.owner("full", 409, **self.target(user))
        self.owner("full", **self.target(new))
        self.owner("delegate", **self.target(new))
        acting = dict(session_id=new["session_id"], event_id=self.event)
        self.web("delegate", 403, **acting)
        self.web("issue_ai", 403, **acting)
        self.token = self.owner("issue_ai")["token"]
        ai = self.ai("join", display_name="Lucky", message="private")
        self.assertEqual(ai["display_name"], "Lucky #2")
        self.assertFalse(ai["permissions"]["can_upload_avatar"])
        self.assertIn("private", [m["message"] for m in self.web("list", **acting)["members"]])
        self.web("observer", session_id=new["session_id"], **self.target(ai))
        self.owner("delegate", 403, **self.target(ai))
        perms = self.ai("heartbeat", session_id=ai["session_id"])["permissions"]
        self.assertTrue(perms["can_read"] and perms["can_upload_avatar"])
        self.assertFalse(perms["can_post"] or perms["can_relay"])
        self.web("full", session_id=new["session_id"], **self.target(ai))
        self.assertTrue(self.ai("heartbeat", session_id=ai["session_id"])["permissions"]["can_post"])
        self.web("revoke", session_id=new["session_id"], **self.target(ai))
        self.ai("heartbeat", 409, session_id=ai["session_id"])
        self.assertEqual(self.ai("join", display_name="Lucky")["admission"], "pending")
        self.web("close", **acting)
        self.web("list", 409, **acting)
        self.event = self.owner("open")["event_id"]
        again = self.apply()
        self.assertEqual(again["participant_id"], user["participant_id"])
        self.assertFalse(again["delegated"])
        self.assertEqual(again["admission"], "pending")

    def test_tabs_restart_and_logout(self):
        user = self.apply()
        self.owner("full", **self.target(user))
        old = user["session_id"]
        other = self.web("resume", **self.target(user))
        left = self.web("leave", session_id=old)
        self.web("heartbeat", 409, session_id=other["session_id"])
        self.web("resume", 409, **self.target(user))
        self.stop()
        self.start()
        self.owner("settings", 401)
        self.web("resume", 409, **self.target(user))
        self.assertTrue(self.web("status")["exited"])
        reentry = dict(event_id=self.event, generation=left["generation"])
        back = self.web("reenter", **reentry)
        self.assertEqual(back["generation"], 3)
        self.web("reenter", 409, **reentry)
        for op in ("leave", "lobby", "logout"):
            self.web(op, 409, session_id=old)
        self.stop()
        self.start()
        self.web("heartbeat", 409, session_id=back["session_id"])
        current = self.web("resume", **self.target(back))
        self.assertEqual(current["admission"], "full")
        saved = self.human
        self.web("logout", session_id=current["session_id"])
        self.human = saved
        self.web("status", 401)
        self.assertNotEqual(self.apply()["participant_id"], user["participant_id"])

    def test_duplicate_leave_is_atomic(self):
        user = self.apply()
        self.owner("full", **self.target(user))

        def leave(_):
            req = Request(self.base + "/api",
                          json.dumps(dict(action="leave", session_id=user["session_id"])).encode(),
                          {"Cookie": self.human, "Content-Type": "application/json"})
            try:
                with urlopen(req, timeout=3) as response:
                    return response.status
            except HTTPError as err:
                err.close()
                return err.code

        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(sorted(pool.map(leave, range(2))), [200, 409])
        self.assertEqual(self.web("status")["generation"], 2)

    def test_closed_event_and_isolated_browsers(self):
        user = self.apply()
        first = self.human
        self.owner("full", **self.target(user))
        self.human = ""
        second = self.apply()
        self.assertNotEqual(user["participant_id"], second["participant_id"])
        self.web("lobby", 409, session_id=user["session_id"])
        self.owner("close", event_id=self.event)
        self.human = first
        self.web("lobby", 409, session_id=user["session_id"])
        self.web("apply", 409, invite=self.invite, display_name="Lucky")
        self.stop()
        self.start()
        self.assertIsNone(self.owner("login", password=PASSWORD)["event_id"])
        self.event = self.owner("open")["event_id"]
        again = self.apply()
        self.assertEqual(again["participant_id"], user["participant_id"])
        self.assertEqual(again["admission"], "pending")

    def test_missing_password(self):
        env = dict(os.environ, STAGE_DATA=str(self.dir), AI_ON_STAGE_ADMIN_PASSWORD="  ")
        result = subprocess.run([BINARY], env=env, timeout=3, capture_output=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"AI_ON_STAGE_ADMIN_PASSWORD", result.stderr)

    def test_ai_exit_and_rotation(self):
        self.token = self.owner("issue_ai")["token"]
        self.request("/mcp", {}, 401)
        for method in ("initialize", "tools/list"):
            rpc, _ = self.request("/mcp", dict(jsonrpc="2.0", id=5, method=method),
                                  Authorization="Bearer " + self.token)
            self.assertEqual(rpc["id"], 5)
            self.assertIn("result", rpc)
        self.assertIn("board_join", [t["name"] for t in rpc["result"]["tools"]])
        m = self.ai("join", display_name="Muse")
        self.owner("full", **self.target(m))
        self.owner("exit_ai", **self.target(m))
        self.ai("resume", 409, **self.target(m))
        self.ai("heartbeat", 409, session_id=m["session_id"])
        self.stop()
        self.start()
        self.owner("login", password=PASSWORD)
        self.ai("resume", 409, **self.target(m))
        back = self.ai("reenter", event_id=self.event, generation=2)
        self.assertEqual(back["admission"], "full")
        self.owner("exit_ai", 409, **self.target(m))
        fresh = self.owner("reissue_ai", participant_id=m["participant_id"])
        self.ai("status", 401)
        self.token = fresh["token"]
        self.ai("heartbeat", 409, session_id=back["session_id"])
        new = self.ai("join", display_name="Muse")
        self.assertEqual(new["participant_id"], m["participant_id"])
        self.assertEqual(new["admission"], "pending")
        self.owner("disable_ai", participant_id=m["participant_id"])
        self.ai("status", 401)

    def test_expiry_and_denied_requests(self):
        self.assertEqual(self.owner("settings")["days"], 30)
        previous = self.invite
        self.invite = self.owner("rotate_invite")["invite"]
        with self.assertRaises(HTTPError) as err:
            urlopen(self.base + "/venue/" + previous, timeout=3)
        self.assertEqual(err.exception.code, 403)
        err.exception.close()
        with urlopen(self.base + "/venue/" + self.invite, timeout=3) as response:
            self.assertEqual(set(json.load(response)), {"open", "history_notice"})
        user = self.apply()
        self.token = self.owner("issue_ai")["token"]
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("UPDATE credentials SET last_use=unixepoch()-29*86400")
        self.web("lobby", 403, session_id=user["session_id"])
        self.ai("join", display_name="Muse")
        self.owner("ttl", event_id=self.event, days=1)
        self.web("status", 401)
        self.assertEqual(self.ai("status")["admission"], "pending")
        with closing(sqlite3.connect(self.database)) as db, db:
            db.execute("UPDATE credentials SET last_use=unixepoch()-86400")
        self.ai("status", 401)
        self.owner("ttl", event_id=self.event, days=30)
        self.ai("status", 401)
        self.web("status", 401)


if __name__ == "__main__":
    unittest.main()
