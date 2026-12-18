//! SQLite (`rusqlite` bundled) cache & user library storage with WAL, FTS5, and migrations.

pub mod migrations;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use rusqlite::{Connection, OptionalExtension, params};
use cozi_core::{
    EngineError, Freshness, MediaKind, ProviderId, Result, Shelf, ShelfKey, TitleDetails, TitleId,
    TitleSummary,
};
use tracing::{info, warn};

/// 170 days in seconds (under TMDB's 6-month / 180-day cache ceiling).
pub const TMDB_MAX_CACHE_AGE_SECS: i64 = 170 * 24 * 60 * 60;

#[derive(Debug, Clone)]
pub struct StoragePaths {
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub cache_db: PathBuf,
    pub user_db: PathBuf,
}

impl StoragePaths {
    pub fn resolve(data_override: Option<&Path>, cache_override: Option<&Path>) -> Result<Self> {
        let proj = ProjectDirs::from("app", "Cozi", "Cozi")
            .ok_or_else(|| EngineError::Storage("unable to determine OS data directory".into()))?;

        let data_dir = data_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| proj.data_local_dir().to_path_buf());
        let cache_dir = cache_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| proj.cache_dir().to_path_buf());

        std::fs::create_dir_all(&data_dir)
            .map_err(|e| EngineError::Storage(format!("create data_dir: {e}")))?;
        std::fs::create_dir_all(&cache_dir)
            .map_err(|e| EngineError::Storage(format!("create cache_dir: {e}")))?;

        Ok(Self {
            cache_db: data_dir.join("cache.db"),
            user_db: data_dir.join("user.db"),
            data_dir,
            cache_dir,
        })
    }
}

#[derive(Debug, Clone)]
pub struct CacheStats {
    pub sqlite_version: String,
    pub fts5_available: bool,
    pub cached_titles: u64,
    pub cached_images: u64,
    pub image_cache_bytes: u64,
}

/// Thread-safe SQLite store separating disposable `cache.db` from `user.db`.
#[derive(Clone)]
pub struct Store {
    cache_conn: Arc<Mutex<Connection>>,
    user_conn: Arc<Mutex<Connection>>,
    paths: StoragePaths,
}

impl Store {
    pub fn open(paths: StoragePaths) -> Result<Self> {
        let cache_conn = Self::open_with_recovery(&paths.cache_db, true)?;
        migrations::migrate_cache_db(&cache_conn)?;

        let user_conn = Self::open_with_recovery(&paths.user_db, false)?;
        migrations::migrate_user_db(&user_conn)?;

        let fts5 = Self::probe_fts5(&cache_conn);
        if !fts5 {
            warn!("SQLite FTS5 probe failed; local search will fall back to LIKE");
        }

        info!(
            cache_db = %paths.cache_db.display(),
            user_db = %paths.user_db.display(),
            fts5,
            "SQLite stores initialized"
        );

        Ok(Self {
            cache_conn: Arc::new(Mutex::new(cache_conn)),
            user_conn: Arc::new(Mutex::new(user_conn)),
            paths,
        })
    }

    pub fn paths(&self) -> &StoragePaths {
        &self.paths
    }

    fn open_with_recovery(path: &Path, disposable: bool) -> Result<Connection> {
        match Connection::open(path) {
            Ok(conn) => {
                Self::apply_pragmas(&conn)?;
                let ok: std::result::Result<String, _> =
                    conn.query_row("PRAGMA quick_check", [], |r| r.get(0));
                if matches!(ok, Ok(ref s) if s == "ok") {
                    return Ok(conn);
                }
                if !disposable {
                    return Err(EngineError::Storage(format!(
                        "user database integrity check failed at {}",
                        path.display()
                    )));
                }
                drop(conn);
                let backup = path.with_extension(format!("corrupt-{}", now_unix()));
                let _ = std::fs::rename(path, &backup);
                warn!(corrupt = %backup.display(), "recovered corrupt cache.db by recreating");
                let fresh = Connection::open(path)
                    .map_err(|e| EngineError::Storage(format!("recreate cache.db: {e}")))?;
                Self::apply_pragmas(&fresh)?;
                Ok(fresh)
            }
            Err(e) => Err(EngineError::Storage(format!(
                "open sqlite {}: {e}",
                path.display()
            ))),
        }
    }

    fn apply_pragmas(conn: &Connection) -> Result<()> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA cache_size = -16384;
            PRAGMA temp_store = MEMORY;
            PRAGMA wal_autocheckpoint = 1000;
            ",
        )
        .map_err(|e| EngineError::Storage(format!("apply pragmas: {e}")))
    }

    fn probe_fts5(conn: &Connection) -> bool {
        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp._fts5_probe USING fts5(x);
             DROP TABLE IF EXISTS temp._fts5_probe;",
        )
        .is_ok()
    }

    pub fn stats(&self) -> Result<CacheStats> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;

        let sqlite_version: String = conn
            .query_row("SELECT sqlite_version()", [], |r| r.get(0))
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let cached_titles: u64 = conn
            .query_row("SELECT COUNT(*) FROM titles", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
            .max(0) as u64;
        let cached_images: u64 = conn
            .query_row("SELECT COUNT(*) FROM image_files", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            .max(0) as u64;
        let image_cache_bytes: u64 = conn
            .query_row("SELECT COALESCE(SUM(bytes), 0) FROM image_files", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0)
            .max(0) as u64;

        Ok(CacheStats {
            sqlite_version,
            fts5_available: Self::probe_fts5(&conn),
            cached_titles,
            cached_images,
            image_cache_bytes,
        })
    }

    pub fn upsert_title(&self, summary: &TitleSummary) -> Result<TitleId> {
        let mut conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let tx = conn
            .transaction()
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let now = now_unix();
        let existing_id: Option<i64> = summary
            .provider_ids
            .get(&summary.primary_provider)
            .and_then(|ext_id| {
                tx.query_row(
                    "SELECT title_id FROM provider_ids WHERE provider = ?1 AND provider_id = ?2 AND kind = ?3",
                    params![summary.primary_provider.as_str(), ext_id, summary.kind.as_db_str()],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
            });

        let title_id = if let Some(id) = existing_id {
            tx.execute(
                "UPDATE titles SET kind=?1, title=?2, original_title=?3, year=?4, release_date=?5,
                 overview=?6, popularity=?7, vote_average=?8, poster_path=?9, backdrop_path=?10,
                 updated_at=?11 WHERE id=?12",
                params![
                    summary.kind.as_db_str(),
                    summary.title,
                    summary.original_title,
                    summary.year.map(i64::from),
                    summary.release_date,
                    summary.overview,
                    summary.popularity,
                    summary.vote_average,
                    summary.poster_path,
                    summary.backdrop_path,
                    now,
                    id,
                ],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
            id
        } else {
            tx.execute(
                "INSERT INTO titles (kind, title, original_title, year, release_date, overview,
                 popularity, vote_average, poster_path, backdrop_path, primary_provider,
                 created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
                params![
                    summary.kind.as_db_str(),
                    summary.title,
                    summary.original_title,
                    summary.year.map(i64::from),
                    summary.release_date,
                    summary.overview,
                    summary.popularity,
                    summary.vote_average,
                    summary.poster_path,
                    summary.backdrop_path,
                    summary.primary_provider.as_str(),
                    now,
                ],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
            tx.last_insert_rowid()
        };

        for (prov, ext_id) in &summary.provider_ids {
            tx.execute(
                "INSERT INTO provider_ids (title_id, provider, provider_id, kind)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(provider, provider_id, kind) DO UPDATE SET title_id = excluded.title_id",
                params![title_id, prov.as_str(), ext_id, summary.kind.as_db_str()],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        }

        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(TitleId(title_id))
    }

    pub fn save_shelf(
        &self,
        key: &ShelfKey,
        title: &str,
        items: &[TitleSummary],
    ) -> Result<Vec<TitleSummary>> {
        let mut stored_items = Vec::with_capacity(items.len());
        for item in items {
            let id = self.upsert_title(item)?;
            let mut copy = item.clone();
            copy.id = id;
            stored_items.push(copy);
        }

        let mut conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let tx = conn
            .transaction()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let now = now_unix();

        tx.execute("DELETE FROM shelves WHERE shelf_key = ?1", params![key.0])
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        for (pos, item) in stored_items.iter().enumerate() {
            tx.execute(
                "INSERT INTO shelves (shelf_key, shelf_title, position, title_id, fetched_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![key.0, title, pos as i64, item.id.0, now],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        }

        tx.commit()
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(stored_items)
    }

    pub fn load_shelf(&self, key: &ShelfKey) -> Result<Option<(Shelf, Freshness)>> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;

        let mut stmt = conn
            .prepare_cached(
                "SELECT s.shelf_title, s.fetched_at, t.id, t.kind, t.title, t.original_title,
                        t.year, t.release_date, t.overview, t.popularity, t.vote_average,
                        t.poster_path, t.backdrop_path, t.primary_provider
                 FROM shelves s
                 JOIN titles t ON t.id = s.title_id
                 WHERE s.shelf_key = ?1
                 ORDER BY s.position ASC",
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let mut rows = stmt
            .query(params![key.0])
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let mut items = Vec::new();
        let mut shelf_title = String::new();
        let mut fetched_at: i64 = 0;

        while let Some(r) = rows
            .next()
            .map_err(|e| EngineError::Storage(e.to_string()))?
        {
            if shelf_title.is_empty() {
                shelf_title = r.get(0).unwrap_or_default();
                fetched_at = r.get(1).unwrap_or(0);
            }
            let kind_str: String = r.get(3).unwrap_or_else(|_| "movie".into());
            let kind = match kind_str.as_str() {
                "tv" => MediaKind::Series,
                "person" => MediaKind::Person,
                _ => MediaKind::Movie,
            };
            let prov_str: String = r.get(13).unwrap_or_else(|_| "tmdb".into());
            let primary_provider = match prov_str.as_str() {
                "tvdb" => ProviderId::Tvdb,
                "tvmaze" => ProviderId::Tvmaze,
                "anilist" => ProviderId::AniList,
                "kitsu" => ProviderId::Kitsu,
                _ => ProviderId::Tmdb,
            };

            items.push(TitleSummary {
                id: TitleId(r.get(2).unwrap_or(0)),
                kind,
                title: r.get(4).unwrap_or_default(),
                original_title: r.get(5).ok(),
                year: r.get::<_, Option<i64>>(6).ok().flatten().map(|y| y as u16),
                release_date: r.get(7).ok(),
                overview: r.get(8).unwrap_or_default(),
                popularity: r.get(9).ok(),
                vote_average: r.get(10).ok(),
                poster_path: r.get(11).ok(),
                backdrop_path: r.get(12).ok(),
                primary_provider,
                provider_ids: HashMap::new(),
            });
        }

        if items.is_empty() {
            return Ok(None);
        }

        let age_secs = (now_unix() - fetched_at).max(0) as u64;
        Ok(Some((
            Shelf {
                key: key.clone(),
                title: shelf_title,
                items,
            },
            Freshness::Cached { age_secs },
        )))
    }

    pub fn search_local_fts(&self, query: &str, limit: usize) -> Result<Vec<TitleSummary>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }

        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;

        let fts_query = format!("\"{}\"*", trimmed.replace('"', ""));
        let mut stmt = conn
            .prepare_cached(
                "SELECT t.id, t.kind, t.title, t.original_title, t.year, t.release_date,
                        t.overview, t.popularity, t.vote_average, t.poster_path, t.backdrop_path
                 FROM titles_fts f
                 JOIN titles t ON t.id = f.rowid
                 WHERE titles_fts MATCH ?1
                 ORDER BY bm25(titles_fts), COALESCE(t.popularity, 0) DESC
                 LIMIT ?2",
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let rows = stmt
            .query_map(params![fts_query, limit as i64], |r| {
                let kind_str: String = r.get(1)?;
                let kind = match kind_str.as_str() {
                    "tv" => MediaKind::Series,
                    "person" => MediaKind::Person,
                    _ => MediaKind::Movie,
                };
                Ok(TitleSummary {
                    id: TitleId(r.get(0)?),
                    kind,
                    title: r.get(2)?,
                    original_title: r.get(3).ok(),
                    year: r.get::<_, Option<i64>>(4).ok().flatten().map(|y| y as u16),
                    release_date: r.get(5).ok(),
                    overview: r.get(6).unwrap_or_default(),
                    popularity: r.get(7).ok(),
                    vote_average: r.get(8).ok(),
                    poster_path: r.get(9).ok(),
                    backdrop_path: r.get(10).ok(),
                    primary_provider: ProviderId::Tmdb,
                    provider_ids: HashMap::new(),
                })
            })
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        let mut results = Vec::new();
        for row in rows {
            if let Ok(item) = row {
                results.push(item);
            }
        }
        Ok(results)
    }

    pub fn save_details(
        &self,
        title_id: TitleId,
        details: &TitleDetails,
        ttl_secs: i64,
    ) -> Result<()> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let json = serde_json::to_string(details)
            .map_err(|e| EngineError::Storage(format!("serialize details: {e}")))?;
        let now = now_unix();
        conn.execute(
            "INSERT INTO details_cache (title_id, payload_json, fetched_at, expires_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(title_id) DO UPDATE SET
               payload_json = excluded.payload_json,
               fetched_at = excluded.fetched_at,
               expires_at = excluded.expires_at",
            params![title_id.0, json, now, now + ttl_secs],
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn load_details(&self, title_id: TitleId) -> Result<Option<(TitleDetails, Freshness)>> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let row: Option<(String, i64, i64)> = conn
            .query_row(
                "SELECT payload_json, fetched_at, expires_at FROM details_cache WHERE title_id = ?1",
                params![title_id.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        if let Some((json, fetched_at, expires_at)) = row {
            let now = now_unix();
            if now >= expires_at {
                return Ok(None);
            }
            let details: TitleDetails = serde_json::from_str(&json)
                .map_err(|e| EngineError::Storage(format!("parse cached details: {e}")))?;
            let age_secs = (now - fetched_at).max(0) as u64;
            Ok(Some((details, Freshness::Cached { age_secs })))
        } else {
            Ok(None)
        }
    }

    pub fn get_provider_ref(
        &self,
        title_id: TitleId,
        provider: ProviderId,
    ) -> Result<Option<(String, MediaKind)>> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT p.provider_id, t.kind
                 FROM provider_ids p
                 JOIN titles t ON t.id = p.title_id
                 WHERE p.title_id = ?1 AND p.provider = ?2",
                params![title_id.0, provider.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| EngineError::Storage(e.to_string()))?;

        Ok(row.map(|(ext_id, kind_str)| {
            let kind = match kind_str.as_str() {
                "tv" => MediaKind::Series,
                "person" => MediaKind::Person,
                _ => MediaKind::Movie,
            };
            (ext_id, kind)
        }))
    }

    pub fn record_image_file(&self, cache_key: &str, rel_path: &str, bytes: u64) -> Result<()> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let now = now_unix();
        conn.execute(
            "INSERT INTO image_files (cache_key, rel_path, bytes, fetched_at, last_access)
             VALUES (?1, ?2, ?3, ?4, ?4)
             ON CONFLICT(cache_key) DO UPDATE SET
               rel_path = excluded.rel_path,
               bytes = excluded.bytes,
               last_access = excluded.last_access",
            params![cache_key, rel_path, bytes as i64, now],
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn purge_expired_tmdb(&self) -> Result<usize> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        let cutoff = now_unix() - TMDB_MAX_CACHE_AGE_SECS;
        let deleted = conn
            .execute(
                "DELETE FROM titles WHERE primary_provider = 'tmdb' AND updated_at < ?1",
                params![cutoff],
            )
            .map_err(|e| EngineError::Storage(e.to_string()))?;
        let _ = conn.execute(
            "DELETE FROM http_cache WHERE fetched_at < ?1",
            params![cutoff],
        );
        Ok(deleted)
    }

    pub fn clear_cache(&self) -> Result<()> {
        let conn = self
            .cache_conn
            .lock()
            .map_err(|_| EngineError::Storage("cache lock poisoned".into()))?;
        conn.execute_batch(
            "DELETE FROM shelves;
             DELETE FROM details_cache;
             DELETE FROM provider_ids;
             DELETE FROM titles;
             DELETE FROM http_cache;
             DELETE FROM image_files;
             PRAGMA wal_checkpoint(TRUNCATE);",
        )
        .map_err(|e| EngineError::Storage(e.to_string()))?;
        Ok(())
    }

    pub fn checkpoint(&self) {
        if let Ok(conn) = self.cache_conn.lock() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
        if let Ok(conn) = self.user_conn.lock() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        }
    }
}

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use cozi_core::{MediaKind, ProviderId, TitleSummary};

    #[test]
    fn load_details_respects_expires_at() {
        let tmp = std::env::temp_dir().join(format!("cozi_store_test_{}", std::process::id()));
        let paths = StoragePaths::resolve(Some(&tmp), Some(&tmp)).unwrap();
        let store = Store::open(paths).unwrap();

        let mut provider_ids = HashMap::new();
        provider_ids.insert(ProviderId::Tmdb, "550".to_string());
        let summary = TitleSummary {
            id: TitleId(0),
            kind: MediaKind::Movie,
            title: "Fight Club".into(),
            original_title: None,
            year: Some(1999),
            release_date: Some("1999-10-15".into()),
            overview: String::new(),
            vote_average: Some(8.4),
            popularity: Some(100.0),
            poster_path: None,
            backdrop_path: None,
            primary_provider: ProviderId::Tmdb,
            provider_ids,
        };
        let title_id = store.upsert_title(&summary).unwrap();
        let mut series = summary.clone();
        series.kind = MediaKind::Series;
        series.title = "A series with the same provider ID".into();
        let series_id = store.upsert_title(&series).unwrap();
        assert_ne!(title_id, series_id);
        assert_eq!(store.upsert_title(&summary).unwrap(), title_id);
        let details = TitleDetails {
            external_ratings: Vec::new(),
            summary,
            runtime_min: Some(139),
            genres: vec!["Drama".into()],
            tagline: None,
            status: None,
            credits: vec![],
            seasons_count: None,
            episodes: vec![],
            logo_path: None,
        };

        store.save_details(title_id, &details, 3600).unwrap();
        assert!(store.load_details(title_id).unwrap().is_some());

        store.save_details(title_id, &details, -10).unwrap();
        assert!(store.load_details(title_id).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
