CREATE TABLE venues (id TEXT PRIMARY KEY NOT NULL);

-- A venue can reopen with a new event and the same participants.
CREATE TABLE events (
    venue_id TEXT NOT NULL REFERENCES venues(id),
    id TEXT NOT NULL,
    PRIMARY KEY (venue_id, id)
);
CREATE TABLE participants (
    venue_id TEXT NOT NULL REFERENCES venues(id),
    id TEXT NOT NULL,
    PRIMARY KEY (venue_id, id)
);
CREATE TABLE event_members (
    venue_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    participant_id TEXT NOT NULL,
    PRIMARY KEY (venue_id, event_id, participant_id),
    FOREIGN KEY (venue_id, event_id) REFERENCES events(venue_id, id),
    FOREIGN KEY (venue_id, participant_id) REFERENCES participants(venue_id, id)
);
