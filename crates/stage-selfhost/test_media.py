"""Personal AI Stage v0.2 media integration tests."""
import base64
import io
import json
import sqlite3
import time
import unittest
import wave
from contextlib import closing
from urllib.request import Request, urlopen
from urllib.error import HTTPError
import test_threads

PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII="


def audio(ms):
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wav:
        wav.setparams((1, 2, 24000, 0, "NONE", ""))
        wav.writeframes(bytes(48*ms))
    return {"wav_base64": base64.b64encode(buf.getvalue()).decode(), "emotion": "happy"}


class Media(unittest.TestCase):
    setUp = test_threads.Relay.setUp
    create = test_threads.Relay.create
    call = test_threads.Relay.call
    pid = test_threads.Relay.pid

    def access(self, thread):
        cookie, m = self.people["Guest"]
        return cookie, dict(session_id=m["session_id"], event_id=m["event_id"],
                            generation=m["generation"], thread_id=thread)

    def snap(self, thread=""):
        cookie, args = self.access(thread)
        return self.server.request("/snapshot", args, Cookie=cookie)[0]

    def get(self, key, thread="", status=200):
        cookie, args = self.access(thread)
        req = Request(self.server.base+"/media/"+key, json.dumps(args).encode(),
                      {"Cookie":cookie, "Content-Type":"application/json"})
        try:
            response = urlopen(req, timeout=3)
        except HTTPError as err:
            response = err
        with response:
            self.assertEqual(response.status, status)
            return response.read()

    def test_observer_avatar_and_owner(self):
        s = self.server
        s.token = s.owner("issue_ai")["token"]
        m = s.ai("join", display_name="Another", avatar_revision="rev1")
        self.assertTrue(m["avatar_needed"])
        self.people["Muse"] = (None, m)
        sprite = dict(emotion="neutral", mouth="closed", data_base64=PNG)
        args = dict(sprites=[sprite], revision="rev1")
        self.call("Muse", "upload_avatar", error="Forbidden", **args)
        s.owner("observer", **s.target(m))
        self.call("Muse", "upload_avatar", participant_id=self.pid("Alice"), error="Forbidden", **args)
        self.call("Muse", "upload_avatar", sprites=[dict(sprite, data_base64="xxxx")],
                  revision="rev1", error="Invalid")
        self.call("Muse", "upload_avatar", revision="rev2", sprites=[sprite], error="Forbidden")
        self.call("Muse", "upload_avatar", **args)
        self.assertFalse(s.ai("heartbeat", session_id=m["session_id"])["avatar_needed"])
        frame, = self.snap()["avatars"]
        self.assertEqual(frame["participant_id"], m["participant_id"])
        self.assertEqual(self.get(frame["id"]), base64.b64decode(PNG))
        s.owner("exit_ai", **s.target(m))
        self.assertEqual(self.get(frame["id"]), base64.b64decode(PNG))
        s.owner("revoke", **s.target(s.ai("status")))
        self.assertFalse(self.snap()["avatars"])
        self.get(frame["id"], status=403)
        new = s.ai("join", display_name="Another", avatar_revision="rev2")
        s.owner("observer", **s.target(new))
        self.assertTrue(new["avatar_needed"])
        self.get(frame["id"], status=403)
        s.owner("close", event_id=s.event)
        with closing(sqlite3.connect(s.database)) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM sprites").fetchone()[0], 0)

    def test_protocol(self):
        s = self.server
        self.assertEqual(s.ai("status", stage_protocol_version="1.0")["code"],
                         "PROTOCOL_VERSION_UNSUPPORTED")
        m = self.people["Muse"][1]
        self.assertEqual(s.ai("heartbeat", session_id="old")["code"], "SESSION_NOT_FOUND")
        t = self.create("Alice", "protocol")
        other = self.create("Alice", "other")
        self.call("Alice", "start_relay", t)
        turn = self.call("Muse", "wait_for_turn", wait_seconds=1)
        self.call("Alice", "stop_relay", t)
        self.assertEqual(s.ai("post", session_id=m["session_id"], thread_id=t, body="late",
                             turn_id=turn["turn_id"])["code"], "TURN_CANCELLED")
        self.call("Alice", "start_relay", other)
        self.assertEqual(self.call("Muse", "wait_for_turn", wait_seconds=1)["thread_id"], other)
        left = s.ai("leave", session_id=m["session_id"])
        back = s.ai("reenter", generation=left["generation"], event_id=s.event,
                    avatar_revision="new", stage_protocol_version="0.2")
        self.assertTrue(back["avatar_needed"])
        s.owner("observer", **s.target(back))
        self.assertEqual(s.ai("post", session_id=back["session_id"], thread_id=t,
                             body="blocked")["code"], "POST_APPROVAL_REQUIRED")

    def test_depth_one_and_stream(self):
        t = self.create("Alice", "voice")
        wav = [audio(900),audio(700)]
        first = self.call("Muse", "post", t, body="first", audio_segments=wav)
        second = self.call("Muse", "post", t, body="next", audio_segments=[audio(150)])
        self.assertTrue(second["pending"])
        self.call("Muse", "post", t, body="extra", audio_segments=[audio(200)], error="Conflict")
        self.assertEqual(self.get(first["audio_id"],t), b"".join(base64.b64decode(w["wav_base64"]) for w in wav))
        self.get(first["audio_id"],"wrong",403)
        snap = self.snap(t)
        self.assertEqual(len(snap["stage"]["posts"]), 1)
        self.assertIsNone(snap["playback"][1]["post_id"])
        self.assertTrue(self.get(second["audio_id"],t))
        time.sleep(1.8)
        posts = self.snap(t)["stage"]["posts"]
        self.assertEqual([p["body"] for p in posts], ["first","next"])
        self.call("Muse", "retract_post", t, post_id=posts[1]["post_id"])
        self.get(second["audio_id"],t,403)
        with closing(sqlite3.connect(self.server.database)) as db, db:
            db.execute("UPDATE playback SET expires=unixepoch()-1")
        self.get(first["audio_id"],t,403)

    def test_pending_answer_survives_deadline(self):
        s = self.server
        s.owner("relay_settings", event_id=s.event, turn_seconds=2)
        t = self.create("Alice", "prefetch")
        self.call("Muse", "post", t, body="voice", audio_segments=[audio(4000)])
        self.call("Alice", "start_relay", t)
        turn = self.call("Muse", "wait_for_turn", wait_seconds=1)
        args = dict(body="reply", turn_id=turn["turn_id"], next_speaker=self.pid("Alice"))
        pending = self.call("Muse", "post", t, **args)
        self.assertTrue(pending["pending"])
        self.assertTrue(pending["accepted"] and pending["queued_for_speech"])
        self.assertEqual(pending["turn_id"], turn["turn_id"])
        self.assertEqual(pending, self.call("Muse", "post", t, **args))
        self.call("Alice", "post", t, body="aside")
        time.sleep(4.2)
        self.assertEqual([p["body"] for p in self.snap(t)["stage"]["posts"]],
                         ["voice", "aside", "reply"])
        with closing(sqlite3.connect(s.database)) as db:
            self.assertEqual(db.execute("SELECT speaker FROM turns WHERE thread_id=?", (t,)).fetchall(),
                             [(self.pid("Alice"),)])

    def test_next_speaker_leaves_before_promotion(self):
        t = self.create("Alice", "departure")
        self.call("Bob", "join_thread", t)
        self.call("Muse", "post", t, body="voice", audio_segments=[audio(1600)])
        self.call("Alice", "start_relay", t)
        turn = self.call("Muse", "wait_for_turn", wait_seconds=1)
        reply = self.call("Muse", "post", t, body="accepted", turn_id=turn["turn_id"],
                          next_speaker=self.pid("Bob"), audio_segments=[audio(300)])
        self.assertTrue(reply["queued_for_speech"])
        self.call("Bob", "leave_thread", t)
        time.sleep(2)
        stage = self.snap(t)["stage"]
        self.assertEqual([p["body"] for p in stage["posts"]], ["voice", "accepted"])
        self.assertEqual(stage["stop_reason"], "next_speaker_unavailable")
        self.assertFalse(stage["possible_sent"])
        self.get(reply["audio_id"], t, 403)
        self.call("Alice", "resume_relay", t)
        self.assertNotEqual(self.call("Muse", "wait_for_turn", wait_seconds=1)["turn_id"],
                            turn["turn_id"])

    def test_abort_pending_turn_and_bad_format(self):
        t = self.create("Alice", "pause")
        self.call("Muse", "post", t, body="bad", audio_segments=[{"wav_base64":"AAAA"}], error="Invalid")
        self.call("Muse", "post", t, body="too many", audio_segments=[audio(90)]*17, error="Invalid")
        self.call("Alice", "start_relay", t)
        self.call("Alice", "post", t, body="first")
        self.call("Muse", "post", t, body="voice", audio_segments=[audio(1300)])
        turn = self.call("Muse", "wait_for_turn", wait_seconds=1)
        pending = self.call("Muse", "post", t, body="must not appear", turn_id=turn["turn_id"],
                            next_speaker=self.pid("Alice"), audio_segments=[audio(100)])
        self.assertTrue(self.get(pending["audio_id"], t))
        self.call("Alice", "stop_relay", t)
        self.get(pending["audio_id"],t,403)
        time.sleep(1.6)
        self.assertEqual(self.snap(t)["stage"]["latest_res_no"], 2)
        self.assertFalse(self.snap(t)["playback"])

    def test_revoke_discards_pending(self):
        t = self.create("Alice", "revoke")
        self.call("Muse", "post", t, body="first", audio_segments=[audio(4000)])
        pending = self.call("Muse", "post", t, body="next", audio_segments=[audio(300)])
        self.server.owner("revoke", **self.server.target(self.people["Muse"][1]))
        self.get(pending["audio_id"], t, 403)
        self.assertEqual(self.snap(t)["stage"]["latest_res_no"], 1)

    def test_close_and_session_gate(self):
        s = self.server
        t = self.create("Alice","test")
        media = self.call("Muse","post",t,body="audio",audio_segments=[audio(150)])["audio_id"]
        _, args = self.access(t)
        s.request("/media/"+media,args,401)
        s.owner("revoke", **s.target(self.people["Guest"][1]))
        self.get(media,t,409)
        s.owner("close",event_id=s.event)
        with closing(sqlite3.connect(s.database)) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM playback").fetchone()[0],0)


if __name__ == "__main__":
    unittest.main()
