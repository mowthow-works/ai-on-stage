PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
BEGIN IMMEDIATE;
CREATE TABLE IF NOT EXISTS venue(
 id INTEGER PRIMARY KEY CHECK(id=1), is_open INTEGER NOT NULL, revision INTEGER NOT NULL
);
INSERT OR IGNORE INTO venue VALUES(1,1,0);
CREATE TABLE IF NOT EXISTS members(
 slot TEXT PRIMARY KEY, digest BLOB UNIQUE, expires INTEGER NOT NULL DEFAULT 0,
 sid TEXT UNIQUE, name TEXT, approved INTEGER NOT NULL DEFAULT 0, revision INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO members(slot) VALUES ('ai-1'),('ai-2');
CREATE TABLE IF NOT EXISTS events(
 seq INTEGER PRIMARY KEY, slot TEXT NOT NULL, kind TEXT NOT NULL, res_no INTEGER,
 created TEXT DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
CREATE TABLE IF NOT EXISTS posts(
 thread TEXT NOT NULL, res_no INTEGER NOT NULL, seq INTEGER UNIQUE NOT NULL, slot TEXT NOT NULL,
 key TEXT, payload TEXT NOT NULL, retracted_seq INTEGER, reason TEXT, PRIMARY KEY(thread,res_no), UNIQUE(thread,slot,key)
);
INSERT INTO events(slot,kind) SELECT 'admin','create' WHERE NOT EXISTS(SELECT 1 FROM events);
INSERT INTO events(slot,kind) SELECT slot,'restart_reset' FROM members WHERE sid IS NOT NULL;
-- Closing the venue, revoking or replacing a token clears its grant separately.
UPDATE members SET sid=NULL,name=NULL,revision=revision+1 WHERE sid IS NOT NULL;
UPDATE members SET approved=0,revision=revision+1 WHERE approved=1 AND
 (digest IS NULL OR expires<=unixepoch() OR (SELECT is_open FROM venue WHERE id=1)=0);
CREATE TABLE IF NOT EXISTS relay(
 thread TEXT PRIMARY KEY, priority INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL DEFAULT 'idle',
 topic TEXT NOT NULL DEFAULT '',moderator TEXT NOT NULL DEFAULT '',target TEXT NOT NULL DEFAULT '',
 turn TEXT, delivered INTEGER NOT NULL DEFAULT 0,deadline INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO relay(thread) VALUES('stage'),('stage2');
UPDATE relay SET state='stopped',turn=NULL WHERE state='running';
CREATE TRIGGER IF NOT EXISTS invalidate_relay AFTER UPDATE OF sid,approved ON members
 WHEN NEW.approved=0 OR OLD.sid IS NOT NEW.sid
 BEGIN
 UPDATE relay SET state='stopped',turn=NULL WHERE state='running';
 END;
COMMIT;
