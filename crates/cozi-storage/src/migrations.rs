use cozi_core::{EngineError, Result};
use rusqlite::Connection;

const CACHE_MIGRATIONS: &[&str] = &[
    r#"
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
    "#,
    r#"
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
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS id_map (
        mapping_id INTEGER PRIMARY KEY,
        anilist_id INTEGER NOT NULL,
        mal_id INTEGER,
        anidb_id INTEGER,
        kitsu_id INTEGER,
        tvdb_id INTEGER,
        tmdb_id INTEGER,
        media_type TEXT CHECK(media_type IN ('movie','series') OR media_type IS NULL),
        tmdb_season INTEGER,
        episode_offset INTEGER,
        source TEXT NOT NULL,
        verified INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS id_map_anilist_idx ON id_map(anilist_id);
    CREATE INDEX IF NOT EXISTS id_map_tmdb_idx ON id_map(tmdb_id, media_type, tmdb_season);

    CREATE TABLE IF NOT EXISTS anime_episode_cache (
        anilist_id INTEGER PRIMARY KEY,
        payload_json TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS anime_dataset_state (
        source TEXT PRIMARY KEY,
        etag TEXT,
        synced_at INTEGER NOT NULL
    );
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS anime_dataset_state (
        source TEXT PRIMARY KEY,
        etag TEXT,
        synced_at INTEGER NOT NULL
    );
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS id_map (
        mapping_id INTEGER PRIMARY KEY,
        anilist_id INTEGER NOT NULL,
        mal_id INTEGER,
        anidb_id INTEGER,
        kitsu_id INTEGER,
        tvdb_id INTEGER,
        tmdb_id INTEGER,
        media_type TEXT CHECK(media_type IN ('movie','series') OR media_type IS NULL),
        tmdb_season INTEGER,
        episode_offset INTEGER,
        source TEXT NOT NULL,
        verified INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX IF NOT EXISTS id_map_anilist_idx ON id_map(anilist_id);
    CREATE INDEX IF NOT EXISTS id_map_tmdb_idx ON id_map(tmdb_id, media_type, tmdb_season);

    CREATE TABLE IF NOT EXISTS anime_episode_cache (
        anilist_id INTEGER PRIMARY KEY,
        payload_json TEXT NOT NULL,
        fetched_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS anime_dataset_state (
        source TEXT PRIMARY KEY,
        etag TEXT,
        synced_at INTEGER NOT NULL
    );
    "#,
];

const USER_MIGRATIONS: &[&str] = &[
    r#"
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
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS anime_overrides (
        anilist_id INTEGER PRIMARY KEY,
        tmdb_id INTEGER NOT NULL,
        media_type TEXT NOT NULL CHECK(media_type IN ('movie','series')),
        tmdb_season INTEGER,
        note TEXT,
        updated_at INTEGER NOT NULL
    );
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS onboarding_profile (
        profile_id INTEGER PRIMARY KEY CHECK(profile_id = 1),
        profile_json TEXT NOT NULL,
        completed_at INTEGER,
        updated_at INTEGER NOT NULL
    );

    CREATE TABLE IF NOT EXISTS onboarding_seed_titles (
        media_id INTEGER NOT NULL,
        media_type TEXT NOT NULL CHECK(media_type IN ('movie','tv')),
        title TEXT NOT NULL,
        genres_json TEXT NOT NULL,
        language TEXT,
        year INTEGER,
        poster_path TEXT,
        vote_average REAL,
        outside_preferences INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        PRIMARY KEY(media_id, media_type)
    );
    "#,
    r#"
    CREATE TABLE IF NOT EXISTS recent_searches (
        query TEXT PRIMARY KEY COLLATE NOCASE,
        searched_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS recent_searches_time_idx ON recent_searches(searched_at DESC);
    "#,
];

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

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use super::migrate_cache_db;

    #[test]
    fn adds_anime_tables_when_upgrading_cache_version_three() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch("PRAGMA user_version = 3;")
            .unwrap();

        migrate_cache_db(&connection).unwrap();

        assert_table_exists(&connection, "anime_dataset_state");
        assert_table_exists(&connection, "id_map");
        assert_table_exists(&connection, "anime_episode_cache");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
    }

    #[test]
    fn repairs_anime_tables_when_upgrading_cache_version_four() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "PRAGMA user_version = 4;
                 CREATE TABLE anime_dataset_state (
                     source TEXT PRIMARY KEY,
                     etag TEXT,
                     synced_at INTEGER NOT NULL
                 );",
            )
            .unwrap();

        migrate_cache_db(&connection).unwrap();

        assert_table_exists(&connection, "anime_dataset_state");
        assert_table_exists(&connection, "id_map");
        assert_table_exists(&connection, "anime_episode_cache");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 5);
    }

    fn assert_table_exists(connection: &Connection, table: &str) {
        let exists: bool = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
                [table],
                |row| row.get(0),
            )
            .unwrap();
        assert!(exists, "expected table {table} to exist");
    }
}
