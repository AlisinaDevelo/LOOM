//! Opening a library rebuilds the FTS5 projection only when it may not match the passages.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use loom_core::{Library, SearchRequest};
use rusqlite::{params, Connection};
use tempfile::{tempdir, TempDir};

const TEXT: &str = "original canonical wording";

/// A library with several passages and one passage reading `TEXT`, reopened once so that every
/// table LOOM creates exists and the projection marker is settled.
fn library() -> (TempDir, PathBuf) {
    let directory = tempdir().unwrap();
    let sources = directory.path().join("sources");
    fs::create_dir(&sources).unwrap();
    fs::write(sources.join("a.md"), TEXT).unwrap();
    for name in ["b", "c", "d"] {
        fs::write(sources.join(format!("{name}.md")), format!("filler {name}")).unwrap();
    }
    let database = directory.path().join("library.sqlite3");
    Library::open(&database)
        .unwrap()
        .index_path(&sources)
        .unwrap();
    drop(Library::open(&database).unwrap());
    (directory, database)
}

fn marker(database: &Path) -> Option<String> {
    Connection::open(database)
        .unwrap()
        .query_row(
            "SELECT (SELECT value FROM schema_meta WHERE key = 'fts_projection')",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

fn edit(database: &Path, sql: &str) {
    Connection::open(database)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

/// Makes the index hold other text under the same row. Nothing LOOM checks on open can see this,
/// so whether it survives tells whether an open rebuilt the index.
fn plant_unrecorded_drift(database: &Path) {
    let connection = Connection::open(database).unwrap();
    let rowid: i64 = connection
        .query_row(
            "SELECT rowid FROM passages WHERE text = ?1",
            [TEXT],
            |row| row.get(0),
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO passages_fts(passages_fts, rowid, text) VALUES ('delete', ?1, ?2)",
            params![rowid, TEXT],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO passages_fts(rowid, text) VALUES (?1, 'planted index wording')",
            [rowid],
        )
        .unwrap();
}

fn hits(library: &Library, text: &str) -> usize {
    library
        .search(&SearchRequest {
            text: text.into(),
            limit: 10,
        })
        .unwrap()
        .len()
}

#[test]
fn reopening_does_not_rebuild_and_leaves_unrecorded_drift_to_repair() {
    let (_directory, database) = library();
    let recorded = marker(&database);
    assert!(recorded.is_some());
    plant_unrecorded_drift(&database);

    for _ in 0..2 {
        let reopened = Library::open(&database).unwrap();
        assert_eq!(hits(&reopened, "planted"), 1, "open rebuilt the index");
        assert!(!reopened.fts_health().unwrap().healthy);
    }
    assert_eq!(marker(&database), recorded);

    let library = Library::open(&database).unwrap();
    assert!(library.repair_fts().unwrap().after.healthy);
    assert_eq!(hits(&library, "planted"), 0);
    assert_eq!(hits(&library, "original"), 1);
}

#[test]
fn opening_rebuilds_an_index_that_may_have_drifted() {
    // Row counts stay equal in every case except the two that remove rows.
    for (case, sql) in [
        (
            "text changed while the triggers were dropped, then restored",
            "DROP TRIGGER passages_au;
             UPDATE passages SET text = 'edited canonical wording' WHERE text LIKE 'original%';
             CREATE TRIGGER passages_au AFTER UPDATE ON passages BEGIN
                INSERT INTO passages_fts(passages_fts, rowid, text)
                  VALUES ('delete', old.rowid, old.text);
                INSERT INTO passages_fts(rowid, text) VALUES (new.rowid, new.text);
             END;",
        ),
        (
            "one row replaced by a row for no passage",
            "INSERT INTO passages_fts(passages_fts, rowid, text)
                SELECT 'delete', rowid, text FROM passages WHERE text LIKE 'original%';
             INSERT INTO passages_fts(rowid, text) VALUES (1000, 'orphan');",
        ),
        ("all rows removed", "DELETE FROM passages_fts;"),
        ("index dropped", "DROP TABLE passages_fts;"),
    ] {
        let (_directory, database) = library();
        edit(&database, sql);
        let library = Library::open(&database).unwrap();
        let health = library.fts_health().unwrap();
        assert!(health.healthy, "{case}: {health:?}");
        assert_eq!(hits(&library, "canonical wording"), 1, "{case}");
    }
}

#[test]
fn opening_rebuilds_once_without_a_matching_marker() {
    for (case, sql) in [
        (
            "written before the marker existed",
            "DELETE FROM schema_meta WHERE key = 'fts_projection';",
        ),
        (
            "built by another SQLite version",
            "UPDATE schema_meta SET value = 'sqlite=3.0.0;' || substr(value, instr(value, 'schema='))
             WHERE key = 'fts_projection';",
        ),
        ("vacuumed by another program", "VACUUM;"),
    ] {
        let (_directory, database) = library();
        plant_unrecorded_drift(&database);
        edit(&database, sql);
        assert!(
            Library::open(&database)
                .unwrap()
                .fts_health()
                .unwrap()
                .healthy,
            "{case}"
        );
        plant_unrecorded_drift(&database);
        assert_eq!(
            hits(&Library::open(&database).unwrap(), "planted"),
            1,
            "{case}: rebuilt twice"
        );
    }
}

#[test]
fn concurrent_opens_of_an_unmarked_library_leave_one_current_index() {
    for _ in 0..10 {
        let (_directory, database) = library();
        plant_unrecorded_drift(&database);
        edit(
            &database,
            "DELETE FROM schema_meta WHERE key = 'fts_projection';",
        );
        let barrier = std::sync::Barrier::new(8);
        let opened = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        match Library::open(&database) {
                            // No opener may return before the stale index has been replaced.
                            Ok(library) => {
                                assert_eq!(hits(&library, "planted"), 0);
                                assert_eq!(hits(&library, "original"), 1);
                                true
                            }
                            // The schema check in open does not wait for a competing writer.
                            Err(error) => {
                                assert!(error.to_string().contains("locked"), "{error}");
                                false
                            }
                        }
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().unwrap())
                .filter(|opened| *opened)
                .count()
        });
        assert!(opened > 0);
        assert!(marker(&database).is_some());
        let library = Library::open(&database).unwrap();
        assert!(library.fts_health().unwrap().healthy);
    }
}

#[cfg(unix)]
#[test]
fn read_only_database_is_refused_without_changes() {
    use std::os::unix::fs::PermissionsExt;

    for unmarked in [false, true] {
        let (_directory, database) = library();
        if unmarked {
            edit(
                &database,
                "DELETE FROM schema_meta WHERE key = 'fts_projection';",
            );
        }
        let before = fs::read(&database).unwrap();
        fs::set_permissions(&database, fs::Permissions::from_mode(0o444)).unwrap();
        let error = Library::open(&database).err().unwrap().to_string();
        assert!(error.contains("readonly"), "{error}");
        assert_eq!(fs::read(&database).unwrap(), before);
    }
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn killed_writer_leaves_a_current_index_and_killed_rebuild_runs_again() {
    for stage in ["write", "rebuild"] {
        let (directory, database) = library();
        if stage == "rebuild" {
            plant_unrecorded_drift(&database);
            edit(
                &database,
                "DELETE FROM schema_meta WHERE key = 'fts_projection';",
            );
        }
        let recorded = marker(&database);
        let ready = directory.path().join("ready");
        let mut child = ChildGuard(
            Command::new(std::env::current_exe().unwrap())
                .args(["killed_child", "--exact", "--nocapture"])
                .env("LOOM_TEST_FTS_DATABASE", &database)
                .env("LOOM_TEST_FTS_READY", &ready)
                .env("LOOM_TEST_FTS_STAGE", stage)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() && Instant::now() < deadline {
            assert!(child.0.try_wait().unwrap().is_none(), "child exited early");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists());
        child.0.kill().unwrap();
        child.0.wait().unwrap();

        assert_eq!(marker(&database), recorded, "{stage}");
        let library = Library::open(&database).unwrap();
        assert!(library.fts_health().unwrap().healthy, "{stage}");
        assert_eq!(library.stats().unwrap().passages, 4, "{stage}");
        assert_eq!(hits(&library, "original"), 1, "{stage}");
        assert_eq!(hits(&library, "uncommitted"), 0, "{stage}");
        assert_eq!(marker(&database) == recorded, stage == "write", "{stage}");
    }
}

/// Child half of the test above: stops inside an open write transaction until it is killed.
#[test]
fn killed_child() {
    let Some(database) = std::env::var_os("LOOM_TEST_FTS_DATABASE") else {
        return;
    };
    let connection = Connection::open(database).unwrap();
    // A tiny cache makes SQLite write uncommitted pages to the WAL before the kill.
    connection
        .execute_batch("PRAGMA cache_size = 1; BEGIN IMMEDIATE;")
        .unwrap();
    if std::env::var("LOOM_TEST_FTS_STAGE").unwrap() == "write" {
        connection
            .execute_batch(
                "WITH RECURSIVE n(i) AS (SELECT 100 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
                 INSERT INTO passages
                 SELECT 'killed-' || i, artifact_version_id, i, 'uncommitted passage ' || i,
                    text_hash, locator_json, char_start, char_end, line_start, line_end, created_at
                 FROM n, (SELECT * FROM passages LIMIT 1);",
            )
            .unwrap();
    } else {
        connection
            .execute_batch(
                "INSERT INTO passages_fts(passages_fts) VALUES ('rebuild');
                 INSERT INTO schema_meta(key, value) VALUES ('fts_projection', 'unfinished');",
            )
            .unwrap();
    }
    fs::write(std::env::var_os("LOOM_TEST_FTS_READY").unwrap(), "").unwrap();
    std::thread::sleep(Duration::from_secs(60));
}
