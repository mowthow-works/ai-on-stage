ALTER TABLE threads ADD COLUMN scene_json TEXT;
ALTER TABLE threads ADD COLUMN scene_revision INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER scene_changed AFTER UPDATE OF scene_revision ON threads
WHEN NEW.scene_revision<>OLD.scene_revision
BEGIN
 INSERT INTO emit_change VALUES(NEW.venue_id,'scene',NEW.id,NULL,CAST(NEW.scene_revision AS TEXT));
END;
