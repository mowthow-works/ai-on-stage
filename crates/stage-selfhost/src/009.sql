ALTER TABLE threads ADD COLUMN consecutive_passes INTEGER NOT NULL DEFAULT 0;

CREATE TRIGGER feed_turn_assigned AFTER INSERT ON turns
BEGIN
    INSERT INTO emit_change VALUES(NEW.venue_id,'turn_assigned',NEW.thread_id,NEW.speaker,NEW.turn_id);
END;

CREATE TRIGGER feed_turn_cleared AFTER DELETE ON turns
BEGIN
    INSERT INTO emit_change VALUES(OLD.venue_id,'turn_cleared',OLD.thread_id,OLD.speaker,OLD.turn_id);
END;
