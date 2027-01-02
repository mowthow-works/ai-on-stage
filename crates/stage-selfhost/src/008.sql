CREATE TABLE recording_leases (
    venue_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    participant_id TEXT NOT NULL,
    recording_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    PRIMARY KEY(venue_id, recording_id),
    FOREIGN KEY(venue_id, thread_id) REFERENCES threads(venue_id, id) ON DELETE CASCADE
);
CREATE INDEX recording_leases_thread ON recording_leases(venue_id, thread_id, expires_at);
CREATE INDEX recording_leases_expiry ON recording_leases(expires_at);

CREATE TRIGGER recording_lease_inserted AFTER INSERT ON recording_leases
WHEN NOT EXISTS (
    SELECT 1 FROM recording_leases
    WHERE venue_id=NEW.venue_id AND thread_id=NEW.thread_id
      AND recording_id<>NEW.recording_id AND expires_at>unixepoch()
)
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'recording_changed',NEW.thread_id,NULL,NULL);
END;

CREATE TRIGGER recording_lease_deleted AFTER DELETE ON recording_leases
WHEN NOT EXISTS (
    SELECT 1 FROM recording_leases
    WHERE venue_id=OLD.venue_id AND thread_id=OLD.thread_id AND expires_at>unixepoch()
)
BEGIN
    INSERT INTO emit_change VALUES(OLD.venue_id,'recording_changed',OLD.thread_id,NULL,NULL);
END;

CREATE TRIGGER recording_clear_on_thread_close AFTER UPDATE OF state, archived ON threads
WHEN NEW.state='closed' OR NEW.archived<>0
BEGIN
    DELETE FROM recording_leases WHERE venue_id=NEW.venue_id AND thread_id=NEW.id;
END;

CREATE TRIGGER recording_clear_on_event_close AFTER UPDATE OF active ON events
WHEN NEW.active=0
BEGIN
    DELETE FROM recording_leases WHERE venue_id=NEW.venue_id AND event_id=NEW.id;
END;

CREATE TRIGGER recording_clear_on_member_change AFTER UPDATE OF admission, delegated, exited, session, generation ON event_members
BEGIN
    DELETE FROM recording_leases
    WHERE venue_id=NEW.venue_id AND event_id=NEW.event_id AND participant_id=NEW.participant_id
      AND (
          NEW.exited<>0
          OR NEW.session IS NULL
          OR session_id<>NEW.session
          OR generation<>NEW.generation
          OR NEW.admission NOT IN ('full','observer')
          OR (
              NEW.delegated=0
              AND NOT EXISTS (
                  SELECT 1 FROM threads t
                  WHERE t.venue_id=recording_leases.venue_id
                    AND t.id=recording_leases.thread_id
                    AND t.creator=NEW.participant_id
                    AND NEW.admission='full'
              )
          )
      );
END;
