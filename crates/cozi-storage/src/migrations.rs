use rusqlite::Connection;
use cozi_core::{EngineError, Result};

const CACHE_MIGRATIONS: &[&str] = &[r#"
    CREATE TABLE IF NOT EXISTS titles (
        id INTEGER PRIMARY KEY,
        kind TEXT NOT NULL CHECK(kind IN ('movie','tv','person')),
        title TEXT NOT NULL,
        original_title TEXT,
        year INTEGER,
        release_date TEXT,
        overview TEXT,
        runtime_min INTEGER,
        popularity REAL,
        vote_average REAL,
        vote_count INTEGER,
        poster_path TEXT,
        backdrop_path TEXT,
        primary_provider TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS provider_ids (
        title_id INTEGER NOT NULL REFERENCES titles(id) ON DELETE CASCADE,
        provider TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        PRIMARY KEY(provider, provider_id),
        UNIQUE(title_id, provider)
    );

    CREATE TABLE IF NOT EXISTS shelves (
        shelf_key TEXT NOT NULL,
        shelf_title TEXT NOT NULL,
        position INTEGER NOT NULL,
        title_id INTEGER NOT NULL REFERENCES titles(id) ON DELETE CASCADE,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY(shelf_key, position)
    );

    CREATE TABLE IF NOT EXISTS details_cache (
        title_id INTEGER PRIMARY KEY REFERENCES titles(id) ON DELETE CASCADE,
        payload_json TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS http_cache (
        url_hash BLOB PRIMARY KEY,
        url TEXT NOT NULL,
        host TEXT NOT NULL,
        etag TEXT,
        last_modified TEXT,
        cache_control TEXT,
        fetched_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        stale_until INTEGER NOT NULL,
        body BLOB
    );

    CREATE TABLE IF NOT EXISTS image_files (
        cache_key TEXT PRIMARY KEY,
        rel_path TEXT NOT NULL,
        bytes INTEGER NOT NULL,
        fetched_at INTEGER NOT NULL,
        last_access INTEGER NOT NULL
    );

    CREATE VIRTUAL TABLE IF NOT EXISTS titles_fts USING fts5(
        title,
        original_title,
        content='titles',
        content_rowid='id',
        tokenize='unicode61 remove_diacritics 2',
        prefix='2 3'
    );

    CREATE TRIGGER IF NOT EXISTS titles_ai AFTER INSERT ON titles BEGIN
        INSERT INTO titles_fts(rowid, title, original_title)
        VALUES (new.id, new.title, new.original_title);
    END;

    CREATE TRIGGER IF NOT EXISTS titles_ad AFTER DELETE ON titles BEGIN
        INSERT INTO titles_fts(titles_fts, rowid, title, original_title)
        VALUES ('delete', old.id, old.title, old.original_title);
    END;

    CREATE TRIGGER IF NOT EXISTS titles_au AFTER UPDATE ON titles BEGIN
        INSERT INTO titles_fts(titles_fts, rowid, title, original_title)
        VALUES ('delete', old.id, old.title, old.original_title);
        INSERT INTO titles_fts(rowid, title, original_title)
        VALUES (new.id, new.title, new.original_title);
    END;
    "#, r#"
    ALTER TABLE provider_ids RENAME TO provider_ids_old;
    CREATE TABLE provider_ids (
        title_id INTEGER NOT NULL REFERENCES titles(id) ON DELETE CASCADE,
        provider TEXT NOT NULL,
        provider_id TEXT NOT NULL,
        kind TEXT NOT NULL,
        PRIMARY KEY(provider, provider_id, kind),
        UNIQUE(title_id, provider)
    );
    INSERT INTO provider_ids (title_id, provider, provider_id, kind)
        SELECT p.title_id, p.provider, p.provider_id, t.kind
        FROM provider_ids_old p JOIN titles t ON t.id = p.title_id;
    DROP TABLE provider_ids_old;
    "#];

const USER_MIGRATIONS: &[&str] = &[r#"
    CREATE TABLE IF NOT EXISTS user_library (
        title_id INTEGER PRIMARY KEY,
        state TEXT NOT NULL CHECK(state IN ('watchlist','watched','favourite')),
        added_at INTEGER NOT NULL,
        rating INTEGER,
        note TEXT
    );

    CREATE TABLE IF NOT EXISTS watch_progress (
        title_id INTEGER NOT NULL,
        season INTEGER NOT NULL DEFAULT 0,
        episode INTEGER NOT NULL DEFAULT 0,
        position_sec INTEGER NOT NULL,
        duration_sec INTEGER,
        updated_at INTEGER NOT NULL,
        PRIMARY KEY(title_id, season, episode)
    );
    "#];

pub fn migrate_cache_db(conn: &Connection) -> Result<()> {
    run_ladder(conn, CACHE_MIGRATIONS)
}

pub fn migrate_user_db(conn: &Connection) -> Result<()> {
    run_ladder(conn, USER_MIGRATIONS)
}

fn run_ladder(conn: &Connection, steps: &[&str]) -> Result<()> {
    let current: usize = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map(|v| v.max(0) as usize)
        .map_err(|e| EngineError::Storage(format!("read user_version: {e}")))?;

    for (idx, sql) in steps.iter().enumerate() {
        let target_version = idx + 1;
        if current < target_version {
            conn.execute_batch(sql)
                .map_err(|e| EngineError::Storage(format!("migration v{target_version}: {e}")))?;
            conn.execute_batch(&format!("PRAGMA user_version = {target_version};"))
                .map_err(|e| EngineError::Storage(format!("set user_version: {e}")))?;
        }
    }
    Ok(())
}
