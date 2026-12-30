//! Isolated STEP 5-3 storage experiment. No change to the single-thread HTTP server.
use rusqlite::{params, Connection, OptionalExtension};
use std::{sync::Barrier, thread};

const SCHEMA: &str = "
CREATE TABLE turns (
  seq INTEGER PRIMARY KEY,
  room TEXT NOT NULL, thread TEXT NOT NULL, target TEXT NOT NULL,
  turn TEXT UNIQUE NOT NULL, deadline INTEGER NOT NULL,
  state TEXT NOT NULL DEFAULT 'pending',
  UNIQUE(room,thread)
);";

fn claim(db: &Connection, room: &str, target: &str, now: i64) -> Option<String> {
    db.query_row(
        "UPDATE turns SET state='delivered' WHERE seq=(
           SELECT seq FROM turns WHERE room=?1 AND target=?2
           AND state='pending' AND deadline>?3 ORDER BY seq LIMIT 1
         ) RETURNING thread",
        params![room, target, now],
        |row| row.get(0),
    )
    .optional()
    .unwrap()
}

fn reply(db: &Connection, thread: &str, turn: &str, now: i64) -> bool {
    db.execute(
        "UPDATE turns SET state='answered' WHERE room='hall' AND target='ai'
        AND thread=?1 AND turn=?2 AND deadline>?3 AND state='delivered'",
        params![thread, turn, now],
    )
    .unwrap()
        == 1
}

fn seed(db: &Connection) {
    db.execute_batch(SCHEMA).unwrap();
    db.execute_batch(
        "INSERT INTO turns(room,thread,target,turn,deadline) VALUES
    ('other','A','ai','foreign',100),('hall','X','guest','guest-turn',100),
    ('hall','Y','ai','expired',10),('hall','A','ai','first',20),
    ('hall','B','ai','second',100);",
    )
    .unwrap();
}

#[test]
fn retry_after_lost_response_does_not_replay_or_overwrite() {
    let db = Connection::open_in_memory().unwrap();
    seed(&db);
    assert_eq!(claim(&db, "hall", "ai", 10).as_deref(), Some("A"));
    assert!(!reply(&db, "B", "second", 11));
    assert!(!reply(&db, "B", "first", 11));
    assert_eq!(claim(&db, "hall", "ai", 12).as_deref(), Some("B"));
    assert_eq!(claim(&db, "hall", "ai", 13), None);
    assert!(!reply(&db, "A", "first", 20));
    assert!(reply(&db, "B", "second", 21));
    assert!(!reply(&db, "B", "second", 22));
    assert_eq!(claim(&db, "other", "ai", 22).as_deref(), Some("A"));
    assert_eq!(claim(&db, "hall", "guest", 22).as_deref(), Some("X"));
}

#[test]
fn concurrent_waiters_claim_each_turn_once() {
    let path = std::env::temp_dir().join(format!("wait-{}.db", uuid::Uuid::new_v4()));
    let db = Connection::open(&path).unwrap();
    seed(&db);
    let gate = Barrier::new(8);
    let mut results = thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let conn = Connection::open(&path);
                    gate.wait();
                    claim(&conn.unwrap(), "hall", "ai", 10)
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    drop(db);
    std::fs::remove_file(path).unwrap();
    results.sort();
    assert_eq!(results, ["A", "B"]);
}
