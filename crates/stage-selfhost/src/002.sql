CREATE TABLE admission_settings (
    venue_id TEXT PRIMARY KEY NOT NULL REFERENCES venues(id),
    invite TEXT NOT NULL UNIQUE,
    ttl_days INTEGER NOT NULL DEFAULT 30 CHECK(ttl_days BETWEEN 1 AND 36500)
);
INSERT INTO admission_settings(venue_id, invite) SELECT id, lower(hex(randomblob(32))) FROM venues;

CREATE TABLE credentials (
    venue_id TEXT NOT NULL,
    participant_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('human','ai')),
    digest BLOB UNIQUE,
    last_use INTEGER NOT NULL,
    PRIMARY KEY (venue_id, participant_id),
    FOREIGN KEY (venue_id, participant_id) REFERENCES participants(venue_id,id)
);

ALTER TABLE events ADD COLUMN active INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX current_event ON events(venue_id) WHERE active=1;

ALTER TABLE event_members ADD COLUMN display_name TEXT;
ALTER TABLE event_members ADD COLUMN message TEXT;
ALTER TABLE event_members ADD COLUMN reason TEXT;
ALTER TABLE event_members ADD COLUMN admission TEXT NOT NULL DEFAULT 'pending'
    CHECK(admission IN ('pending','full','observer','rejected','revoked'));
ALTER TABLE event_members ADD COLUMN delegated INTEGER NOT NULL DEFAULT 0;
ALTER TABLE event_members ADD COLUMN generation INTEGER NOT NULL DEFAULT 1;
ALTER TABLE event_members ADD COLUMN exited INTEGER NOT NULL DEFAULT 0;
ALTER TABLE event_members ADD COLUMN session TEXT;
ALTER TABLE event_members ADD COLUMN seen INTEGER;
CREATE UNIQUE INDEX member_names ON event_members(venue_id,event_id,display_name)
    WHERE admission IN ('pending','full','observer');
