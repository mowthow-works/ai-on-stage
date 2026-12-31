ALTER TABLE event_members ADD COLUMN avatar_revision TEXT;
CREATE TABLE sprites (
 id TEXT PRIMARY KEY NOT NULL, venue_id TEXT NOT NULL, event_id TEXT NOT NULL,
 participant_id TEXT NOT NULL, revision TEXT NOT NULL, emotion TEXT NOT NULL,
 mouth TEXT NOT NULL, mime TEXT NOT NULL, data BLOB NOT NULL,
 UNIQUE(venue_id,event_id,participant_id,emotion,mouth),
 FOREIGN KEY(venue_id,event_id,participant_id) REFERENCES event_members(venue_id,event_id,participant_id)
);
CREATE TABLE playback (
 id TEXT PRIMARY KEY NOT NULL, venue_id TEXT NOT NULL, event_id TEXT NOT NULL,
 thread_id TEXT NOT NULL, participant_id TEXT NOT NULL,
 post_id TEXT UNIQUE REFERENCES posts(post_id), start_ms INTEGER NOT NULL,
 duration_ms INTEGER NOT NULL, segments TEXT NOT NULL, data BLOB NOT NULL,
 pending TEXT, expires INTEGER NOT NULL,
 FOREIGN KEY(venue_id,thread_id) REFERENCES threads(venue_id,id),
 FOREIGN KEY(venue_id,event_id,participant_id) REFERENCES event_members(venue_id,event_id,participant_id)
);
CREATE UNIQUE INDEX one_pending ON playback(venue_id,thread_id) WHERE pending IS NOT NULL;
CREATE INDEX by_stage ON playback(venue_id,thread_id,start_ms);
CREATE INDEX media_expiration ON playback(expires);
CREATE TRIGGER release_media AFTER UPDATE OF active ON events WHEN NEW.active=0
BEGIN
 DELETE FROM sprites WHERE venue_id=NEW.venue_id AND event_id=NEW.id;
 DELETE FROM playback WHERE venue_id=NEW.venue_id AND event_id=NEW.id;
END;
CREATE TRIGGER cancel_playback AFTER UPDATE OF state ON threads WHEN NEW.state='stopped'
BEGIN
 DELETE FROM playback WHERE venue_id=NEW.venue_id AND thread_id=NEW.id
   AND (pending IS NOT NULL OR start_ms+duration_ms>unixepoch('subsec')*1000);
END;
CREATE TRIGGER retract_audio AFTER UPDATE OF withdrawn ON posts WHEN NEW.withdrawn=1
BEGIN
 DELETE FROM playback WHERE post_id=NEW.post_id;
END;
CREATE TRIGGER cancel_departed_prefetch AFTER UPDATE OF admission,exited,generation ON event_members
WHEN NEW.admission<>'full' OR NEW.exited=1 OR OLD.generation<>NEW.generation
BEGIN
 DELETE FROM playback WHERE venue_id=NEW.venue_id AND event_id=NEW.event_id
 AND participant_id=NEW.participant_id AND pending IS NOT NULL;
END;
CREATE TRIGGER discard_prefetch AFTER DELETE ON playback WHEN OLD.pending IS NOT NULL
BEGIN
 INSERT INTO emit_change VALUES(OLD.venue_id,'discard',OLD.thread_id,NULL,OLD.id);
END;
