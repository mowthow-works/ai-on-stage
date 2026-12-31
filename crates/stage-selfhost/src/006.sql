ALTER TABLE threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
ALTER TABLE threads ADD COLUMN history_revision INTEGER NOT NULL DEFAULT 0;
DROP TRIGGER retract_audio;
CREATE TRIGGER redact_history AFTER UPDATE OF withdrawn ON posts
WHEN NEW.withdrawn<>OLD.withdrawn
BEGIN
 UPDATE threads SET history_revision=history_revision+1
 WHERE venue_id=NEW.venue_id AND id=NEW.thread_id;
END;

-- Keep the cached bytes until their normal expiry but remove them from
-- new reads, stream continuations and the scheduling timeline immediately.
CREATE VIEW active_playback AS SELECT * FROM playback p
 WHERE p.post_id IS NULL OR EXISTS (
   SELECT 1 FROM posts WHERE post_id=p.post_id AND withdrawn=0
 );
CREATE TRIGGER archive_changed AFTER UPDATE OF archived ON threads
WHEN NEW.archived<>OLD.archived
BEGIN
 DELETE FROM playback WHERE venue_id=NEW.venue_id AND thread_id=NEW.id
   AND (pending IS NOT NULL OR start_ms+duration_ms>unixepoch('subsec')*1000);
 INSERT INTO emit_change VALUES(NEW.venue_id,CASE WHEN NEW.archived THEN 'archived' ELSE 'restored' END,NEW.id,NULL,NULL);
END;
