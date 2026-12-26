PRAGMA journal_mode=WAL;
PRAGMA synchronous=FULL;
BEGIN IMMEDIATE;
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
 res_no INTEGER PRIMARY KEY, seq INTEGER UNIQUE NOT NULL, slot TEXT NOT NULL,
 key TEXT, payload TEXT NOT NULL, retracted_seq INTEGER, reason TEXT, UNIQUE(slot,key)
);
INSERT INTO events(slot,kind) SELECT 'admin','create' WHERE NOT EXISTS(SELECT 1 FROM events);
INSERT INTO events(slot,kind) SELECT slot,'restart_reset' FROM members WHERE sid IS NOT NULL;
UPDATE members SET sid=NULL,name=NULL,approved=0,revision=revision+1 WHERE sid IS NOT NULL;
COMMIT;
