ALTER TABLE admission_settings ADD COLUMN turn_seconds INTEGER NOT NULL DEFAULT 300;
CREATE TABLE threads (
    venue_id TEXT NOT NULL REFERENCES venues(id),
    id TEXT NOT NULL,
    topic TEXT NOT NULL,
    memo TEXT NOT NULL,
    creator TEXT NOT NULL,
    moderator TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'ready' CHECK(state IN ('ready','running','stopped','closed')),
    reason TEXT,
    possible_sent INTEGER NOT NULL DEFAULT 0,
    round INTEGER NOT NULL DEFAULT 0,
    res_no INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (venue_id,id),
    FOREIGN KEY(venue_id,creator) REFERENCES participants(venue_id,id),
    FOREIGN KEY(venue_id,moderator) REFERENCES participants(venue_id,id)
);
CREATE TABLE cast_members (
    venue_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    participant_id TEXT NOT NULL,
    on_stage INTEGER NOT NULL DEFAULT 1,
    read_cursor INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(venue_id,thread_id,participant_id),
    FOREIGN KEY(venue_id,thread_id) REFERENCES threads(venue_id,id),
    FOREIGN KEY(venue_id,participant_id) REFERENCES participants(venue_id,id)
);
CREATE TABLE turns (
    queue_no INTEGER PRIMARY KEY AUTOINCREMENT,
    venue_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    speaker TEXT NOT NULL,
    turn_id TEXT NOT NULL UNIQUE,
    deadline INTEGER,
    delivered INTEGER NOT NULL DEFAULT 0,
    UNIQUE(venue_id,thread_id),
    FOREIGN KEY(venue_id,thread_id,speaker) REFERENCES cast_members(venue_id,thread_id,participant_id),
    FOREIGN KEY(venue_id,event_id,speaker) REFERENCES event_members(venue_id,event_id,participant_id)
);
CREATE INDEX inbox ON turns(venue_id,event_id,speaker,delivered,queue_no);
CREATE TABLE posts (
    venue_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    res_no INTEGER NOT NULL,
    post_id TEXT NOT NULL UNIQUE,
    participant_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    body TEXT NOT NULL,
    turn_id TEXT UNIQUE,
    request_key TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(venue_id,thread_id,res_no),
    UNIQUE(venue_id,thread_id,participant_id,request_key),
    FOREIGN KEY(venue_id,thread_id,participant_id) REFERENCES cast_members(venue_id,thread_id,participant_id)
);
CREATE TABLE thread_log (
    venue_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    kind TEXT NOT NULL,
    moderator TEXT NOT NULL,
    reason TEXT,
    possible_sent INTEGER NOT NULL,
    PRIMARY KEY(venue_id,thread_id,seq),
    FOREIGN KEY(venue_id,thread_id) REFERENCES threads(venue_id,id)
);

-- A stopped thread cannot deliver a queued prompt or accept an outstanding reply.
CREATE TRIGGER thread_transition AFTER UPDATE OF state,moderator ON threads
BEGIN
    INSERT INTO thread_log
    SELECT NEW.venue_id,NEW.id,coalesce(max(seq),0)+1,
           CASE WHEN NEW.moderator<>OLD.moderator THEN 'moderator_assigned' ELSE NEW.state END,
           NEW.moderator,NEW.reason,NEW.possible_sent
    FROM thread_log WHERE venue_id=NEW.venue_id AND thread_id=NEW.id;
    DELETE FROM turns WHERE venue_id=NEW.venue_id AND thread_id=NEW.id AND NEW.state<>'running';
END;

CREATE VIEW active_turns AS
SELECT t.venue_id,t.id,u.speaker,u.event_id,t.moderator,u.deadline,u.delivered
FROM threads t JOIN turns u ON u.venue_id=t.venue_id AND u.thread_id=t.id
WHERE t.state='running';

CREATE TRIGGER member_departure AFTER UPDATE OF admission,exited ON event_members
WHEN OLD.admission='full' AND (NEW.admission<>'full' OR NEW.exited=1)
BEGIN
    UPDATE threads SET state='stopped',reason='participant_unavailable',
        possible_sent=(SELECT delivered FROM turns WHERE venue_id=threads.venue_id AND thread_id=threads.id)
    WHERE venue_id=NEW.venue_id AND id IN (
        SELECT id FROM active_turns WHERE venue_id=NEW.venue_id AND event_id=NEW.event_id
        AND (speaker=NEW.participant_id OR moderator=NEW.participant_id)
    );
END;
