ALTER TABLE threads ADD COLUMN max_rounds INTEGER NOT NULL DEFAULT 20;
ALTER TABLE threads ADD COLUMN wait_for_speech INTEGER NOT NULL DEFAULT 1;
ALTER TABLE threads ADD COLUMN relay_prompt TEXT NOT NULL DEFAULT '';

DROP TRIGGER cancel_playback;
CREATE TRIGGER cancel_playback AFTER UPDATE OF state ON threads WHEN NEW.state='stopped'
BEGIN
 DELETE FROM playback WHERE venue_id=NEW.venue_id AND thread_id=NEW.id
   AND (pending IS NOT NULL OR (COALESCE(NEW.reason,'')<>'max_rounds_reached' AND start_ms+duration_ms>unixepoch('subsec')*1000));
END;

CREATE TRIGGER feed_thread_settings AFTER UPDATE OF max_rounds, wait_for_speech, relay_prompt ON threads
WHEN NEW.max_rounds<>OLD.max_rounds OR NEW.wait_for_speech<>OLD.wait_for_speech OR NEW.relay_prompt<>OLD.relay_prompt
BEGIN
 INSERT INTO emit_change VALUES(NEW.venue_id,'thread_settings',NEW.id,NULL,NULL);
END;
