ALTER TABLE admission_settings ADD COLUMN venue_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE posts ADD COLUMN withdrawn INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN updated_at INTEGER;
UPDATE threads SET updated_at=(SELECT max(created_at) FROM posts
    WHERE venue_id=threads.venue_id AND thread_id=threads.id);
ALTER TABLE event_members ADD COLUMN online INTEGER NOT NULL DEFAULT 0;

CREATE TABLE venue_changes (
    venue_id TEXT NOT NULL REFERENCES venues(id),
    venue_seq INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    kind TEXT NOT NULL,
    thread_id TEXT,
    participant_id TEXT,
    ref TEXT,
    PRIMARY KEY(venue_id,venue_seq)
);
CREATE INDEX change_expiry ON venue_changes(created_at);

-- Only identifiers are journaled. Content is read with current permissions.
CREATE VIEW emit_change AS
    SELECT venue_id,kind,thread_id,participant_id,ref FROM venue_changes;
CREATE TRIGGER append_change INSTEAD OF INSERT ON emit_change
BEGIN
    UPDATE admission_settings SET venue_seq=venue_seq+1 WHERE venue_id=NEW.venue_id;
    UPDATE threads SET updated_at=unixepoch()
        WHERE NEW.kind IN ('posted','withdrawn') AND venue_id=NEW.venue_id AND id=NEW.thread_id;
    INSERT INTO venue_changes(venue_id,venue_seq,kind,thread_id,participant_id,ref)
    SELECT venue_id,venue_seq,NEW.kind,NEW.thread_id,NEW.participant_id,NEW.ref
    FROM admission_settings WHERE venue_id=NEW.venue_id;
END;

CREATE TRIGGER track_presence AFTER UPDATE OF seen ON event_members
WHEN NEW.online<>(NEW.seen IS NOT NULL AND NEW.seen>unixepoch()-30)
BEGIN
    UPDATE event_members SET online=(NEW.seen IS NOT NULL AND NEW.seen>unixepoch()-30)
    WHERE venue_id=NEW.venue_id AND event_id=NEW.event_id AND participant_id=NEW.participant_id;
END;

CREATE TRIGGER feed_open AFTER INSERT ON events
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'opened',NULL,NULL,NULL);
END;

CREATE TRIGGER feed_close AFTER UPDATE OF active ON events
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'closed',NULL,NULL,NULL);
END;

CREATE TRIGGER feed_settings AFTER UPDATE OF invite,ttl_days,turn_seconds ON admission_settings
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'settings',NULL,NULL,NULL);
END;

CREATE TRIGGER feed_application AFTER INSERT ON event_members
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'application',NULL,NEW.participant_id,NULL);
END;

CREATE TRIGGER feed_role AFTER UPDATE OF admission,delegated,exited ON event_members
WHEN NEW.admission<>OLD.admission OR NEW.delegated<>OLD.delegated OR NEW.exited<>OLD.exited
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,CASE
        WHEN NEW.admission IN ('pending','rejected') OR
            (NEW.admission='revoked' AND OLD.admission NOT IN ('full','observer')) THEN 'application'
        WHEN OLD.exited<>NEW.exited AND NEW.exited THEN 'exit'
        WHEN OLD.exited<>NEW.exited THEN 'reentry'
        ELSE 'permissions' END,NULL,NEW.participant_id,NULL);
END;

CREATE TRIGGER feed_presence AFTER UPDATE OF online ON event_members
WHEN NEW.online<>OLD.online AND NEW.admission IN ('full','observer')
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,CASE WHEN NEW.online THEN 'online' ELSE 'offline' END,NULL,NEW.participant_id,NULL);
END;

CREATE TRIGGER feed_thread AFTER INSERT ON threads
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'thread_created',NEW.id,NULL,NULL);
END;

CREATE TRIGGER feed_state AFTER INSERT ON thread_log
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,NEW.kind,NEW.thread_id,NULL,NEW.seq);
END;

CREATE TRIGGER feed_join AFTER INSERT ON cast_members
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'joined',NEW.thread_id,NEW.participant_id,NULL);
END;

CREATE TRIGGER feed_cast AFTER UPDATE OF on_stage ON cast_members
WHEN NEW.on_stage<>OLD.on_stage
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,CASE WHEN NEW.on_stage THEN 'joined' ELSE 'left' END,NEW.thread_id,NEW.participant_id,NULL);
END;

CREATE TRIGGER feed_post AFTER INSERT ON posts
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'posted',NEW.thread_id,NULL,NEW.post_id);
END;

CREATE TRIGGER feed_withdraw AFTER UPDATE OF withdrawn ON posts
WHEN NEW.withdrawn<>OLD.withdrawn
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'withdrawn',NEW.thread_id,NULL,NEW.post_id);
END;
