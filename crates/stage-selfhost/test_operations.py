"""Operational limits on disposable local databases."""

from contextlib import closing
import sqlite3
from pathlib import Path
import tempfile
import unittest
from urllib.error import HTTPError
from urllib.request import urlopen
import test_threads
import test_admission


class Upgrade(unittest.TestCase):
    def test_previous_release_data(self):
        s = test_admission.Admission()
        with tempfile.TemporaryDirectory() as folder:
            s.dir = Path(folder)
            s.admin = ""
            database = s.dir / "stage.sqlite3"
            with closing(sqlite3.connect(database)) as db, db:
                for version in range(1, 6):
                    migration = Path(__file__).parent / "src" / f"{version:03}.sql"
                    db.executescript(migration.read_text(encoding="utf-8"))
                    if version == 1:
                        db.execute("INSERT INTO venues VALUES ('legacy')")
                db.executescript("""
                    INSERT INTO events VALUES ('legacy','event',1);
                    INSERT INTO participants VALUES ('legacy','speaker');
                    INSERT INTO threads(venue_id,id,topic,memo,creator,moderator)
                    VALUES('legacy','thread','old topic','','speaker','speaker');
                    INSERT INTO cast_members(venue_id,thread_id,participant_id)
                    VALUES('legacy','thread','speaker');
                    INSERT INTO posts(venue_id,thread_id,res_no,post_id,participant_id,display_name,body)
                    VALUES('legacy','thread',1,'post','speaker','old name','kept');
                    UPDATE threads SET res_no=1;
                    PRAGMA user_version=5;
                """)
                (invite,) = db.execute("SELECT invite FROM admission_settings").fetchone()
            s.start()
            try:
                info = s.owner("login", password=test_admission.PASSWORD)
                self.assertEqual(info["invite"], invite)
                saved = s.owner("read_thread", event_id="event", thread_id="thread")
                self.assertFalse(saved["archived"])
                self.assertEqual(saved["posts"][0]["body"], "kept")
            finally:
                s.stop()


class Operations(unittest.TestCase):
    setUp = test_threads.Relay.setUp
    create = test_threads.Relay.create
    pid = test_threads.Relay.pid
    call = test_threads.Relay.call

    def test_health_checks_storage(self):
        s = self.server
        with closing(sqlite3.connect(s.database)) as db, db:
            db.execute("DELETE FROM admission_settings")
        with self.assertRaises(HTTPError) as error:
            urlopen(s.base + "/health", timeout=4)
        with error.exception as response:
            self.assertEqual(response.status, 503)

    def test_limits_and_existing_access(self):
        s = self.server
        t = self.create("Alice", "test")
        with closing(sqlite3.connect(s.database)) as db, db:
            (venue,) = db.execute("SELECT id FROM venues").fetchone()
            people = [(venue, str(n)) for n in range(1020)]
            db.executemany("INSERT INTO participants VALUES(?,?)", people)
            db.executemany(
                "INSERT INTO event_members(venue_id,participant_id,event_id,display_name,admission) VALUES(?,?,?,?,'full')",
                [(v, p, s.event, "Guest-" + p) for v, p in people],
            )
            db.executemany(
                "INSERT INTO cast_members(venue_id,participant_id,thread_id) VALUES(?,?,?)",
                [(v, p, t) for v, p in people[:254]],
            )
            db.executemany(
                "INSERT INTO threads(venue_id,id,topic,memo,creator,moderator,state) "
                "VALUES(?,?, 'topic','',?,?,?)",
                [
                    (
                        venue,
                        str(i),
                        self.pid("Alice"),
                        self.pid("Muse"),
                        "running" if i < 128 else "ready",
                    )
                    for i in range(4095)
                ],
            )
        self.call("Alice", "create_thread", topic="next", error="Conflict")
        self.call("Alice", "start_relay", t, error="Conflict")
        self.call("Bob", "join_thread", t, error="Conflict")
        self.call("Alice", "join_thread", t)
        s.human = ""
        s.web("apply", 409, invite=s.invite, display_name="extra")
        self.assertEqual(self.call("Guest", "read_thread", t)["topic"], "test")
