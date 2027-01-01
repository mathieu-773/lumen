//! SQLite WAL persistence layer matching specification §5.3.

use std::path::{Path, PathBuf};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};

use crate::logging::{event_code, log_error_event};
use crate::model::{
    CullingField, ExifSummary, FilterState, FolderRecord, MediaItem, MediaKey, MediaType,
    RejectFilter, TimestampSource, normalize_rotation,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct LibraryStore {
    conn: Connection,
    db_path: PathBuf,
}

impl LibraryStore {
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = db_path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(&path).inspect_err(|e| {
            log_error_event(event_code::STORE_SQLITE_ERROR, &path, &e.to_string());
        })?;
        let store = Self {
            conn,
            db_path: path,
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            db_path: PathBuf::from(":memory:"),
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), StoreError> {
        self.conn
            .execute_batch(
                "
                PRAGMA journal_mode = WAL;
                PRAGMA synchronous = NORMAL;
                PRAGMA foreign_keys = ON;
                PRAGMA busy_timeout = 5000;

                CREATE TABLE IF NOT EXISTS media_items (
                    media_key        TEXT PRIMARY KEY,
                    last_known_path  TEXT NOT NULL,
                    file_size        INTEGER NOT NULL,
                    media_type       TEXT NOT NULL,
                    width            INTEGER,
                    height           INTEGER,
                    captured_utc_ms  INTEGER,
                    timestamp_source TEXT NOT NULL DEFAULT 'exif',
                    tz_offset_min    INTEGER,
                    camera_make      TEXT,
                    camera_model     TEXT,
                    exif_json        TEXT,
                    gps_lat          REAL,
                    gps_lon          REAL,
                    location_label   TEXT,
                    rating           INTEGER NOT NULL DEFAULT 0,
                    is_favorite      INTEGER NOT NULL DEFAULT 0,
                    is_rejected      INTEGER NOT NULL DEFAULT 0,
                    needs_refocus    INTEGER NOT NULL DEFAULT 0,
                    rotation_deg     INTEGER NOT NULL DEFAULT 0,
                    updated_at_ms    INTEGER NOT NULL
                );

                CREATE TABLE IF NOT EXISTS folders (
                    path               TEXT PRIMARY KEY,
                    include_subfolders INTEGER NOT NULL DEFAULT 1,
                    last_opened_ms     INTEGER NOT NULL
                );

                CREATE INDEX IF NOT EXISTS idx_media_captured ON media_items(captured_utc_ms);
                CREATE INDEX IF NOT EXISTS idx_media_culling  ON media_items(is_rejected, rating, is_favorite);
                ",
            )
            .inspect_err(|e| {
                log_error_event(event_code::STORE_SQLITE_ERROR, &self.db_path, &e.to_string());
            })?;
        // Safe non-destructive migration for existing libraries lacking `needs_refocus`.
        let has_needs_refocus = {
            let mut stmt = self.conn.prepare("PRAGMA table_info(media_items)")?;
            let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut found = false;
            for c in cols {
                if c?.eq_ignore_ascii_case("needs_refocus") {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_needs_refocus {
            self.conn
                .execute(
                    "ALTER TABLE media_items ADD COLUMN needs_refocus INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .inspect_err(|e| {
                    log_error_event(event_code::STORE_SQLITE_ERROR, &self.db_path, &e.to_string());
                })?;
        }
        Ok(())
    }

    /// Upsert metadata discovered during ingest while **preserving** existing user culling state
    /// (`rating`, `is_favorite`, `is_rejected`, `rotation_deg`) even if the file moved or an
    /// external SSD remounted at a different path.
    pub fn upsert_ingested_item(&self, item: &MediaItem) -> Result<MediaItem, StoreError> {
        let exif_json = serde_json::to_string(&item.exif_summary).unwrap_or_else(|_| "{}".into());
        let now_ms = Utc::now().timestamp_millis();

        self.conn
            .execute(
                "
                INSERT INTO media_items (
                    media_key, last_known_path, file_size, media_type, width, height,
                    captured_utc_ms, timestamp_source, tz_offset_min,
                    camera_make, camera_model, exif_json,
                    gps_lat, gps_lon, location_label,
                    rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9,
                    ?10, ?11, ?12,
                    ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19, ?20, ?21
                )
                ON CONFLICT(media_key) DO UPDATE SET
                    last_known_path  = excluded.last_known_path,
                    file_size        = excluded.file_size,
                    media_type       = excluded.media_type,
                    width            = COALESCE(excluded.width, media_items.width),
                    height           = COALESCE(excluded.height, media_items.height),
                    captured_utc_ms  = COALESCE(excluded.captured_utc_ms, media_items.captured_utc_ms),
                    timestamp_source = excluded.timestamp_source,
                    tz_offset_min    = COALESCE(excluded.tz_offset_min, media_items.tz_offset_min),
                    camera_make      = COALESCE(excluded.camera_make, media_items.camera_make),
                    camera_model     = COALESCE(excluded.camera_model, media_items.camera_model),
                    exif_json        = COALESCE(excluded.exif_json, media_items.exif_json),
                    gps_lat          = COALESCE(excluded.gps_lat, media_items.gps_lat),
                    gps_lon          = COALESCE(excluded.gps_lon, media_items.gps_lon),
                    location_label   = COALESCE(excluded.location_label, media_items.location_label),
                    updated_at_ms    = excluded.updated_at_ms
                ",
                params![
                    item.media_key.as_str(),
                    item.last_known_path.to_string_lossy().as_ref(),
                    item.file_size as i64,
                    item.media_type.as_db_str(),
                    item.width.map(|v| v as i64),
                    item.height.map(|v| v as i64),
                    item.captured_utc_ms,
                    item.timestamp_source.as_db_str(),
                    item.tz_offset_min,
                    item.camera_make,
                    item.camera_model,
                    exif_json,
                    item.gps_lat,
                    item.gps_lon,
                    item.location_label,
                    item.rating as i64,
                    item.is_favorite as i64,
                    item.is_rejected as i64,
                    item.needs_refocus as i64,
                    item.rotation_deg as i64,
                    now_ms,
                ],
            )
            .inspect_err(|e| {
                log_error_event(event_code::STORE_SQLITE_ERROR, &self.db_path, &e.to_string());
            })?;

        self.get_item(&item.media_key)?
            .ok_or_else(|| StoreError::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    }

    pub fn get_item(&self, key: &MediaKey) -> Result<Option<MediaItem>, StoreError> {
        self.conn
            .query_row(
                "SELECT
                    media_key, last_known_path, file_size, media_type, width, height,
                    captured_utc_ms, timestamp_source, tz_offset_min,
                    camera_make, camera_model, exif_json,
                    gps_lat, gps_lon, location_label,
                    rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
                 FROM media_items WHERE media_key = ?1",
                params![key.as_str()],
                row_to_media_item,
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// Batch-upsert discovered items inside a single SQLite transaction (10x faster cold ingest).
    pub fn upsert_ingested_batch(&mut self, items: &[MediaItem]) -> Result<Vec<MediaItem>, StoreError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.conn.transaction()?;
        let now_ms = Utc::now().timestamp_millis();
        {
            let mut stmt = tx.prepare(
                "
                INSERT INTO media_items (
                    media_key, last_known_path, file_size, media_type, width, height,
                    captured_utc_ms, timestamp_source, tz_offset_min,
                    camera_make, camera_model, exif_json,
                    gps_lat, gps_lon, location_label,
                    rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
                ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6,
                    ?7, ?8, ?9,
                    ?10, ?11, ?12,
                    ?13, ?14, ?15,
                    ?16, ?17, ?18, ?19, ?20, ?21
                )
                ON CONFLICT(media_key) DO UPDATE SET
                    last_known_path  = excluded.last_known_path,
                    file_size        = excluded.file_size,
                    media_type       = excluded.media_type,
                    width            = COALESCE(excluded.width, media_items.width),
                    height           = COALESCE(excluded.height, media_items.height),
                    captured_utc_ms  = COALESCE(excluded.captured_utc_ms, media_items.captured_utc_ms),
                    timestamp_source = excluded.timestamp_source,
                    tz_offset_min    = COALESCE(excluded.tz_offset_min, media_items.tz_offset_min),
                    camera_make      = COALESCE(excluded.camera_make, media_items.camera_make),
                    camera_model     = COALESCE(excluded.camera_model, media_items.camera_model),
                    exif_json        = COALESCE(excluded.exif_json, media_items.exif_json),
                    gps_lat          = COALESCE(excluded.gps_lat, media_items.gps_lat),
                    gps_lon          = COALESCE(excluded.gps_lon, media_items.gps_lon),
                    location_label   = COALESCE(excluded.location_label, media_items.location_label),
                    updated_at_ms    = excluded.updated_at_ms
                ",
            )?;
            for item in items {
                let exif_json =
                    serde_json::to_string(&item.exif_summary).unwrap_or_else(|_| "{}".into());
                stmt.execute(params![
                    item.media_key.as_str(),
                    item.last_known_path.to_string_lossy().as_ref(),
                    item.file_size as i64,
                    item.media_type.as_db_str(),
                    item.width.map(|v| v as i64),
                    item.height.map(|v| v as i64),
                    item.captured_utc_ms,
                    item.timestamp_source.as_db_str(),
                    item.tz_offset_min,
                    item.camera_make,
                    item.camera_model,
                    exif_json,
                    item.gps_lat,
                    item.gps_lon,
                    item.location_label,
                    item.rating as i64,
                    item.is_favorite as i64,
                    item.is_rejected as i64,
                    item.needs_refocus as i64,
                    item.rotation_deg as i64,
                    now_ms,
                ])?;
            }
        }
        let mut resolved = Vec::with_capacity(items.len());
        {
            let mut get_stmt = tx.prepare(
                "SELECT
                    media_key, last_known_path, file_size, media_type, width, height,
                    captured_utc_ms, timestamp_source, tz_offset_min,
                    camera_make, camera_model, exif_json,
                    gps_lat, gps_lon, location_label,
                    rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
                 FROM media_items WHERE media_key = ?1",
            )?;
            for item in items {
                if let Some(row_item) = get_stmt
                    .query_row(params![item.media_key.as_str()], row_to_media_item)
                    .optional()?
                {
                    resolved.push(row_item);
                }
            }
        }
        tx.commit()?;
        Ok(resolved)
    }

    /// Return all cached items whose `last_known_path` lives beneath `root` (~25 ms for 11k rows).
    pub fn list_items_under_folder(&self, root: &Path) -> Result<Vec<MediaItem>, StoreError> {
        let root_str = root.to_string_lossy();
        let prefix = if root_str.ends_with('/') {
            root_str.into_owned()
        } else {
            format!("{root_str}/")
        };
        let escaped = prefix
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("{escaped}%");

        let mut stmt = self.conn.prepare(
            "SELECT
                media_key, last_known_path, file_size, media_type, width, height,
                captured_utc_ms, timestamp_source, tz_offset_min,
                camera_make, camera_model, exif_json,
                gps_lat, gps_lon, location_label,
                rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
             FROM media_items
             WHERE last_known_path LIKE ?1 ESCAPE '\\'",
        )?;
        let rows = stmt.query_map(params![pattern], row_to_media_item)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Read `PRAGMA user_version` (used to trigger one-shot reverse-geocoder label migrations).
    pub fn geocoder_version(&self) -> i32 {
        self.conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0)
    }

    /// Persist `PRAGMA user_version` after completing a reverse-geocoder label migration.
    pub fn set_geocoder_version(&self, ver: i32) -> Result<(), StoreError> {
        self.conn
            .execute_batch(&format!("PRAGMA user_version = {ver};"))?;
        Ok(())
    }

    /// Return all media rows that have GPS coordinates `(media_key, lat, lon, location_label)`.
    pub fn list_all_gps_keys(
        &self,
    ) -> Result<Vec<(MediaKey, f64, f64, Option<String>)>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT media_key, gps_lat, gps_lon, location_label
             FROM media_items
             WHERE gps_lat IS NOT NULL AND gps_lon IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |row| {
            let key: String = row.get(0)?;
            let lat: f64 = row.get(1)?;
            let lon: f64 = row.get(2)?;
            let label: Option<String> = row.get(3)?;
            Ok((MediaKey(key), lat, lon, label))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Batch-update upgraded `location_label` strings (e.g., migrating `"CN"` -> `"China"` or
    /// re-geocoding UTF-8 umlauts and metro-clustered city names).
    pub fn update_location_labels_batch(
        &mut self,
        updates: &[(MediaKey, String)],
    ) -> Result<(), StoreError> {
        if updates.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        let now_ms = Utc::now().timestamp_millis();
        {
            let mut stmt = tx.prepare(
                "UPDATE media_items SET location_label = ?1, updated_at_ms = ?2 WHERE media_key = ?3",
            )?;
            for (key, label) in updates {
                stmt.execute(params![label, now_ms, key.as_str()])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Update the `last_known_path` of an existing item without touching culling fields.
    pub fn update_path(&self, key: &MediaKey, new_path: &Path) -> Result<(), StoreError> {
        let now_ms = Utc::now().timestamp_millis();
        self.conn.execute(
            "UPDATE media_items SET last_known_path = ?1, updated_at_ms = ?2 WHERE media_key = ?3",
            params![new_path.to_string_lossy().as_ref(), now_ms, key.as_str()],
        )?;
        Ok(())
    }

    /// Batch-delete missing media rows inside a single SQLite transaction.
    pub fn delete_items_batch(&mut self, keys: &[MediaKey]) -> Result<usize, StoreError> {
        if keys.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut deleted = 0usize;
        {
            let mut stmt = tx.prepare("DELETE FROM media_items WHERE media_key = ?1")?;
            for key in keys {
                deleted += stmt.execute(params![key.as_str()])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// Apply a single culling mutation and return the previous value (for Undo).
    pub fn set_culling_field(
        &self,
        key: &MediaKey,
        field: CullingField,
        raw_value: i64,
    ) -> Result<Option<i64>, StoreError> {
        let Some(existing) = self.get_item(key)? else {
            return Ok(None);
        };
        let now_ms = Utc::now().timestamp_millis();
        let (old_val, col, clamped) = match field {
            CullingField::Rating => (existing.rating as i64, "rating", raw_value.clamp(0, 5)),
            CullingField::Favorite => (
                existing.is_favorite as i64,
                "is_favorite",
                if raw_value != 0 { 1 } else { 0 },
            ),
            CullingField::Rejected => (
                existing.is_rejected as i64,
                "is_rejected",
                if raw_value != 0 { 1 } else { 0 },
            ),
            CullingField::NeedsRefocus => (
                existing.needs_refocus as i64,
                "needs_refocus",
                if raw_value != 0 { 1 } else { 0 },
            ),
            CullingField::Rotation => (
                existing.rotation_deg as i64,
                "rotation_deg",
                normalize_rotation(raw_value as i32) as i64,
            ),
        };
        let sql = format!(
            "UPDATE media_items SET {col} = ?1, updated_at_ms = ?2 WHERE media_key = ?3"
        );
        self.conn
            .execute(&sql, params![clamped, now_ms, key.as_str()])
            .inspect_err(|e| {
                log_error_event(event_code::STORE_SQLITE_ERROR, &self.db_path, &e.to_string());
            })?;
        Ok(Some(old_val))
    }

    /// Query timeline items matching `filter`, ordered chronologically by `captured_utc_ms`
    /// (with tie-breaking on filename). When `keys` is supplied, restricts results to the active
    /// folder's scanned keys.
    pub fn query_timeline(
        &self,
        filter: &FilterState,
        keys: Option<&[MediaKey]>,
    ) -> Result<Vec<MediaItem>, StoreError> {
        let mut clauses: Vec<String> = Vec::new();
        let mut sql_params: Vec<rusqlite::types::Value> = Vec::new();

        match filter.reject {
            RejectFilter::ShowAll => {}
            RejectFilter::HideRejected => clauses.push("is_rejected = 0".to_string()),
            RejectFilter::RejectedOnly => clauses.push("is_rejected = 1".to_string()),
        }
        if filter.favorites_only {
            clauses.push("is_favorite = 1".to_string());
        }
        if filter.refocus_only {
            clauses.push("needs_refocus = 1".to_string());
        }
        if let Some(min_r) = filter.min_rating {
            sql_params.push(rusqlite::types::Value::Integer(min_r as i64));
            clauses.push(format!("rating >= ?{}", sql_params.len()));
        }
        if filter.unrated_only {
            clauses.push("rating = 0".to_string());
        }
        if let Some(start) = filter.date.start_utc_ms {
            sql_params.push(rusqlite::types::Value::Integer(start));
            clauses.push(format!("captured_utc_ms >= ?{}", sql_params.len()));
        }
        if let Some(end) = filter.date.end_utc_ms {
            sql_params.push(rusqlite::types::Value::Integer(end));
            clauses.push(format!("captured_utc_ms <= ?{}", sql_params.len()));
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let sql = format!(
            "SELECT
                media_key, last_known_path, file_size, media_type, width, height,
                captured_utc_ms, timestamp_source, tz_offset_min,
                camera_make, camera_model, exif_json,
                gps_lat, gps_lon, location_label,
                rating, is_favorite, is_rejected, needs_refocus, rotation_deg, updated_at_ms
             FROM media_items
             {where_sql}
             ORDER BY
                CASE WHEN captured_utc_ms IS NULL THEN 1 ELSE 0 END ASC,
                captured_utc_ms ASC,
                last_known_path ASC"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(sql_params), row_to_media_item)?;

        let allowed: Option<std::collections::HashSet<&str>> =
            keys.map(|ks| ks.iter().map(|k| k.as_str()).collect());

        let mut items = Vec::new();
        for r in rows {
            let item = r?;
            if let Some(ref set) = allowed {
                if !set.contains(item.media_key.as_str()) {
                    continue;
                }
            }
            items.push(item);
        }
        // Final deterministic tie-break on filename (not full directory path).
        items.sort_by(|a, b| {
            match (a.captured_utc_ms, b.captured_utc_ms) {
                (Some(ta), Some(tb)) => ta.cmp(&tb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| a.file_name().cmp(b.file_name()))
        });
        Ok(items)
    }

    pub fn upsert_folder(&self, path: &Path, include_subfolders: bool) -> Result<(), StoreError> {
        let now_ms = Utc::now().timestamp_millis();
        self.conn.execute(
            "INSERT INTO folders (path, include_subfolders, last_opened_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(path) DO UPDATE SET
                 include_subfolders = excluded.include_subfolders,
                 last_opened_ms     = excluded.last_opened_ms",
            params![
                path.to_string_lossy().as_ref(),
                include_subfolders as i64,
                now_ms
            ],
        )?;
        Ok(())
    }

    pub fn get_folder(&self, path: &Path) -> Result<Option<FolderRecord>, StoreError> {
        self.conn
            .query_row(
                "SELECT path, include_subfolders, last_opened_ms FROM folders WHERE path = ?1",
                params![path.to_string_lossy().as_ref()],
                |row| {
                    let p: String = row.get(0)?;
                    let inc: i64 = row.get(1)?;
                    let ts: i64 = row.get(2)?;
                    Ok(FolderRecord {
                        path: PathBuf::from(p),
                        include_subfolders: inc != 0,
                        last_opened_ms: ts,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
    }

    pub fn last_opened_folder(&self) -> Result<Option<FolderRecord>, StoreError> {
        self.conn
            .query_row(
                "SELECT path, include_subfolders, last_opened_ms
                 FROM folders ORDER BY last_opened_ms DESC LIMIT 1",
                [],
                |row| {
                    let p: String = row.get(0)?;
                    let inc: i64 = row.get(1)?;
                    let ts: i64 = row.get(2)?;
                    Ok(FolderRecord {
                        path: PathBuf::from(p),
                        include_subfolders: inc != 0,
                        last_opened_ms: ts,
                    })
                },
            )
            .optional()
            .map_err(StoreError::from)
    }

    /// Return `(min_utc_ms, max_utc_ms)` across all items currently in the database.
    pub fn date_bounds(&self) -> Result<Option<(i64, i64)>, StoreError> {
        let row: (Option<i64>, Option<i64>) = self.conn.query_row(
            "SELECT MIN(captured_utc_ms), MAX(captured_utc_ms) FROM media_items WHERE captured_utc_ms IS NOT NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        match row {
            (Some(lo), Some(hi)) => Ok(Some((lo, hi))),
            _ => Ok(None),
        }
    }
}

fn row_to_media_item(row: &rusqlite::Row<'_>) -> rusqlite::Result<MediaItem> {
    let media_key: String = row.get(0)?;
    let last_known_path: String = row.get(1)?;
    let file_size: i64 = row.get(2)?;
    let media_type_s: String = row.get(3)?;
    let width: Option<i64> = row.get(4)?;
    let height: Option<i64> = row.get(5)?;
    let captured_utc_ms: Option<i64> = row.get(6)?;
    let timestamp_source_s: String = row.get(7)?;
    let tz_offset_min: Option<i32> = row.get(8)?;
    let camera_make: Option<String> = row.get(9)?;
    let camera_model: Option<String> = row.get(10)?;
    let exif_json: Option<String> = row.get(11)?;
    let gps_lat: Option<f64> = row.get(12)?;
    let gps_lon: Option<f64> = row.get(13)?;
    let location_label: Option<String> = row.get(14)?;
    let rating: i64 = row.get(15)?;
    let is_favorite: i64 = row.get(16)?;
    let is_rejected: i64 = row.get(17)?;
    let needs_refocus: i64 = row.get(18)?;
    let rotation_deg: i64 = row.get(19)?;
    let updated_at_ms: i64 = row.get(20)?;

    let exif_summary: ExifSummary = exif_json
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    Ok(MediaItem {
        media_key: MediaKey(media_key),
        last_known_path: PathBuf::from(last_known_path),
        file_size: file_size.max(0) as u64,
        media_type: MediaType::from_db_str(&media_type_s),
        width: width.map(|v| v.max(0) as u32),
        height: height.map(|v| v.max(0) as u32),
        captured_utc_ms,
        timestamp_source: TimestampSource::from_db_str(&timestamp_source_s),
        tz_offset_min,
        camera_make,
        camera_model,
        exif_summary,
        gps_lat,
        gps_lon,
        location_label,
        rating: rating.clamp(0, 5) as u8,
        is_favorite: is_favorite != 0,
        is_rejected: is_rejected != 0,
        needs_refocus: needs_refocus != 0,
        rotation_deg: normalize_rotation(rotation_deg as i32),
        updated_at_ms,
    })
}
