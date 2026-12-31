"""History visibility, moderation boundaries and archived threads."""
from contextlib import closing
import sqlite3
import unittest
import test_threads
import test_media


class History(unittest.TestCase):
    setUp = test_threads.Relay.setUp
    call = test_threads.Relay.call
    create = test_threads.Relay.create
    pid = test_threads.Relay.pid
    get = test_media.Media.get
    access = test_media.Media.access
    snap = test_media.Media.snap

    def test_archive_reopen_and_redact(self):
        s = self.server
        t = self.create("Alice", "archive")
        other = self.create("Bob", "live")
        for i in range(102):
            self.call("Alice", "post", t, body="secret" if not i else str(i))
        self.call("Bob", "archive_thread", t, error="Forbidden")
        self.call("Alice", "archive_thread", t)
        self.call("Alice", "post", t, body="extra", error="Conflict")
        self.call("Bob", "post", other, body="unaffected")
        first = self.call("Guest", "read_thread", t)
        self.assertTrue(first["archived"])
        self.assertEqual(len(first["posts"]), 100)
        self.assertEqual(len(self.call("Muse", "read_thread", t, after_res_no=100)["posts"]), 2)
        self.call("Alice", "retract_post", t, res_no=1)
        redacted = self.call("Muse", "read_thread", t)
        self.assertNotIn("secret", str(redacted))
        self.assertEqual(redacted["history_revision"], 1)
        for key in ("res_no", "display_name", "created_at"):
            self.assertEqual(first["posts"][0][key], redacted["posts"][0][key])
        s.owner("close", event_id=s.event)
        s.event = s.owner("open")["event_id"]
        token = s.owner("issue_ai")
        s.token = token["token"]
        m = s.ai("join", display_name="new")
        self.assertIn("回収できません", m["history_notice"])
        self.assertEqual(m["history_notice"], token["history_notice"])
        self.people["new"] = (None, m)
        self.call("new", "read_thread", t, error="Forbidden")
        s.owner("observer", **s.target(m))
        self.assertTrue(self.call("new", "read_thread", t)["archived"])
        s.owner("restore_thread", event_id=s.event, thread_id=t)
        self.assertFalse(self.call("new", "read_thread", t)["archived"])

    def test_cache_retained_but_unreadable(self):
        t = self.create("Alice", "audio")
        p = self.call("Muse", "post", t, body="withdraw", audio_segments=[test_media.audio(3500)])
        self.call("Muse", "retract_post", t, post_id=p["post_id"])
        self.get(p["audio_id"], t, 403)
        self.assertFalse(self.snap(t)["playback"])
        with closing(sqlite3.connect(self.server.database)) as db:
            self.assertGreater(db.execute("SELECT length(data) FROM playback WHERE id=?",
                                          [p["audio_id"]]).fetchone()[0], 0)

    def test_server_owner_only(self):
        s = self.server
        t = self.create("Alice", "moderation")
        p = self.call("Muse", "post", t, body="remove")
        s.owner("delegate", **s.target(self.people["Bob"][1]))
        for op in ("delete_post", "delete_thread", "delete_venue"):
            self.call("Bob", op, t, post_id=p["post_id"], error="Forbidden")
        args = dict(thread_id=t, event_id=s.event)
        s.owner("delete_thread", 409, **args)
        s.owner("delete_post", post_id=p["post_id"], **args)
        self.assertNotIn("remove", str(self.call("Guest", "read_thread", t)))
        self.call("Bob", "archive_thread", t)
        s.owner("delete_thread", **args)
        self.assertFalse(self.call("Guest", "list_threads")["threads"])
        self.create("Alice", "another")
        s.owner("delete_venue", 409, invite=s.invite)
        s.owner("close", event_id=s.event)
        s.owner("delete_venue", 409, invite="stale")
        s.owner("delete_venue", invite=s.invite)
        self.assertNotEqual(s.owner("open")["invite"], s.invite)
        with closing(sqlite3.connect(s.database)) as db:
            for table in ("participants", "threads", "credentials", "posts", "event_members"):
                self.assertEqual(db.execute("SELECT count(*) FROM "+table).fetchone()[0], 0, table)
            self.assertEqual(db.execute("SELECT kind FROM venue_changes ORDER BY venue_seq").fetchall(),
                             [("settings",), ("opened",)])
