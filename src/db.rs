use std::collections::{HashMap, HashSet};
use std::fs::copy;
use std::path::Path;
use std::process::exit;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, Error, OpenFlags, ToSql, params};
use serde::{Deserialize, Serialize};
use strum::{Display, EnumString};

use crate::card::{CardEntry, normalize_name};
use crate::share::DeckDetail;

const SCHEMA_VERSION: u32 = 7;

pub struct Db {
    conn: Connection,
}

impl Db {
    /// Provide access to the underlying SQLite connection for advanced queries.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

pub struct DeckInfo {
    pub provider_id: String,
    pub name: String,
    pub format: String,
    pub source: Option<String>,
}

impl DeckInfo {
    pub fn url(&self) -> String {
        match self.source.as_deref() {
            Some("Moxfield") => format!("https://www.moxfield.com/decks/{}", self.provider_id),
            _ => format!("https://archidekt.com/decks/{}", self.provider_id),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Display, EnumString)]
#[strum(serialize_all = "lowercase")]
pub enum QueryType {
    Name,
    Card,
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let conn = Connection::open(path)?;

        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")?;

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0);

        if version == SCHEMA_VERSION {
            // Idempotent migrations, safe to run on every open.
            Self::run_runtime_migrations(&conn)?;
            return Ok(Self { conn });
        }

        if version > SCHEMA_VERSION {
            eprintln!(
                "Database schema version {version} is newer than supported ({SCHEMA_VERSION}). Please update the program."
            );
            exit(1);
        }

        eprintln!("Migrating database schema from v{version} to v{SCHEMA_VERSION}...");
        if version > 0 {
            let mut backup_path = path.to_path_buf();
            let backup_suffix = SCHEMA_VERSION.saturating_sub(version);
            backup_path.set_file_name(format!(
                "{}.{}.back",
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("database"),
                backup_suffix
            ));
            if let Err(err) = copy(path, &backup_path) {
                eprintln!(
                    "Failed to create database backup at {}: {err}",
                    backup_path.display()
                );
            }
        }

        migrate(&conn, version)?;
        Ok(Self { conn })
    }

    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self, Error> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.execute_batch("PRAGMA busy_timeout=5000;")?;
        Ok(Self { conn })
    }

    fn run_runtime_migrations(conn: &Connection) -> Result<(), Error> {
        conn.execute_batch(
            r#"
                CREATE TABLE IF NOT EXISTS decks (
                    provider_id     TEXT PRIMARY KEY,
                    name            TEXT NOT NULL,
                    format          TEXT NOT NULL,
                    created_at      TEXT NOT NULL,
                    updated_at      TEXT NOT NULL,
                    source          TEXT DEFAULT NULL
                );

                CREATE TABLE IF NOT EXISTS cards (
                    id              INTEGER PRIMARY KEY AUTOINCREMENT,
                    name            TEXT NOT NULL,
                    [set]           TEXT NOT NULL,
                    cn              TEXT NOT NULL,
                    UNIQUE([set], cn)
                );

                CREATE TABLE IF NOT EXISTS deck_cards (
                    deck_id         TEXT NOT NULL REFERENCES decks(provider_id),
                    card_id         INTEGER NOT NULL REFERENCES cards(id),
                    count           INTEGER NOT NULL DEFAULT 1,
                    PRIMARY KEY (deck_id, card_id)
                );

                CREATE TABLE IF NOT EXISTS "queries" (
                    "id" INTEGER PRIMARY KEY AUTOINCREMENT,
                    "query" VARCHAR(50) NULL DEFAULT NULL,
                    "type" VARCHAR(10) NULL DEFAULT NULL
                );

                CREATE TABLE IF NOT EXISTS search_queries (
                    fingerprint TEXT PRIMARY KEY,
                    total_pages INTEGER NOT NULL DEFAULT 0,
                    expires_at INTEGER NOT NULL
                );

                CREATE TABLE IF NOT EXISTS search_pages (
                    fingerprint TEXT NOT NULL REFERENCES search_queries(fingerprint),
                    page_number INTEGER NOT NULL,
                    summaries_json TEXT NOT NULL,
                    PRIMARY KEY (fingerprint, page_number)
                );

                CREATE INDEX IF NOT EXISTS idx_deck_cards_deck_id ON deck_cards(deck_id);
                CREATE INDEX IF NOT EXISTS idx_deck_cards_card_id ON deck_cards(card_id);
                CREATE INDEX IF NOT EXISTS idx_cards_set_cn ON cards("set", cn);
            "#,
        )?;
        Ok(())
    }

    fn create_tables(conn: &Connection) -> Result<(), Error> {
        Self::run_runtime_migrations(conn)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    }

    pub fn insert_deck(&self, deck: &DeckDetail) -> Result<(), Error> {
        self.conn.execute(
            "INSERT OR IGNORE INTO decks (provider_id, name, format, created_at, updated_at, source)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                deck.provider_id,
                deck.name,
                deck.format,
                deck.created_at,
                deck.updated_at,
                deck.source.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_deck(&self, provider_id: &str) -> Result<(), Error> {
        self.conn.execute(
            "DELETE FROM deck_cards WHERE deck_id = ?1",
            params![provider_id],
        )?;
        self.conn.execute(
            "DELETE FROM decks WHERE provider_id = ?1",
            params![provider_id],
        )?;
        Ok(())
    }

    pub fn deck_exists(&self, provider_id: &str) -> Result<bool, Error> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM decks WHERE provider_id = ?1",
            params![provider_id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn existing_deck_ids(&self, ids: &[&str]) -> Result<HashSet<String>, Error> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let mut result = HashSet::new();
        for chunk in ids.chunks(500) {
            let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql =
                format!("SELECT provider_id FROM decks WHERE provider_id IN ({placeholders})");
            let mut stmt = self.conn.prepare(&sql)?;
            let params: Vec<Box<dyn ToSql>> = chunk
                .iter()
                .map(|id| Box::new(*id) as Box<dyn ToSql>)
                .collect();
            let param_refs: Vec<&dyn ToSql> = params.iter().map(|p| p.as_ref()).collect();
            let set = stmt
                .query_map(param_refs.as_slice(), |row| row.get::<_, String>(0))?
                .collect::<Result<HashSet<_>, _>>()?;
            result.extend(set);
        }
        Ok(result)
    }

    pub fn replace_cards(&self, provider_id: &str, cards: &[CardEntry]) -> Result<(), Error> {
        let mut merged: HashMap<(&str, &str), (&str, u32)> = HashMap::new();
        for c in cards {
            let key = (c.set.as_str(), c.cn.as_str());
            let entry = merged.entry(key).or_insert((&c.name, 0));
            entry.1 += c.count;
        }

        let mut upsert = self
            .conn
            .prepare("INSERT OR IGNORE INTO cards (name, \"set\", cn) VALUES (?1, ?2, ?3)")?;
        let mut get_id = self
            .conn
            .prepare("SELECT id FROM cards WHERE \"set\" = ?1 AND cn = ?2")?;
        let mut card_ids: HashMap<(&str, &str), i64> = HashMap::new();
        for ((set, cn), (name, _)) in &merged {
            upsert.execute(params![name, set, cn])?;
            let id: i64 = get_id.query_row(params![set, cn], |r| r.get(0))?;
            card_ids.insert((set, cn), id);
        }

        self.conn.execute(
            "DELETE FROM deck_cards WHERE deck_id = ?1",
            params![provider_id],
        )?;

        let mut insert = self
            .conn
            .prepare("INSERT INTO deck_cards (deck_id, card_id, count) VALUES (?1, ?2, ?3)")?;
        for ((set, cn), (_, count)) in &merged {
            insert.execute(params![provider_id, card_ids[&(*set, *cn)], *count as i32])?;
        }

        Ok(())
    }

    pub fn deck_card_count(&self, provider_id: &str) -> Result<u32, Error> {
        let n: u32 = self.conn.query_row(
            "SELECT COUNT(*) FROM deck_cards WHERE deck_id = ?1",
            params![provider_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn get_all_decks(&self) -> Result<Vec<DeckInfo>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT provider_id, name, format, source FROM decks ORDER BY provider_id")?;
        let rows = stmt.query_map([], |row| {
            Ok(DeckInfo {
                provider_id: row.get(0)?,
                name: row.get(1)?,
                format: row.get(2)?,
                source: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn deck_cards(&self, provider_id: &str) -> Result<Vec<CardEntry>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id
             WHERE dc.deck_id = ?1",
        )?;

        let rows = stmt.query_map(params![provider_id], |row| {
            Ok(CardEntry::new(
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i32>(3)?.max(0) as u32,
            ))
        })?;

        rows.collect()
    }

    pub fn all_deck_cards(&self) -> Result<Vec<(String, Vec<CardEntry>)>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT dc.deck_id, c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id
             ORDER BY dc.deck_id",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                CardEntry::new(
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i32>(4)?.max(0) as u32,
                ),
            ))
        })?;

        let mut result: Vec<(String, Vec<CardEntry>)> = Vec::new();
        for row in rows {
            let (deck_id, card) = row?;
            match result.last_mut() {
                Some((id, cards)) if *id == deck_id => cards.push(card),
                _ => result.push((deck_id, vec![card])),
            }
        }
        Ok(result)
    }

    pub fn deck_cards_by_ids(
        &self,
        ids: &[&str],
    ) -> Result<HashMap<String, Vec<CardEntry>>, Error> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut result: HashMap<String, Vec<CardEntry>> = HashMap::new();
        for chunk in ids.chunks(500) {
            let placeholders = chunk.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT dc.deck_id, c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
                 JOIN cards c ON c.id = dc.card_id
                 WHERE dc.deck_id IN ({placeholders})
                 ORDER BY dc.deck_id"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let params: Vec<Box<dyn ToSql>> = chunk
                .iter()
                .map(|id| Box::new(*id) as Box<dyn ToSql>)
                .collect();
            let param_refs: Vec<&dyn ToSql> = params.iter().map(|p| p.as_ref()).collect();

            let rows = stmt.query_map(param_refs.as_slice(), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    CardEntry::new(
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, i32>(4)?.max(0) as u32,
                    ),
                ))
            })?;
            for row in rows {
                let (deck_id, card) = row?;
                result.entry(deck_id).or_default().push(card);
            }
        }
        Ok(result)
    }

    pub fn load_normalized_names(&self) -> Result<HashMap<String, String>, Error> {
        let mut stmt = self.conn.prepare("SELECT DISTINCT name FROM cards")?;
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;

        let cache: HashMap<String, String> = names
            .into_iter()
            .map(|name| {
                let norm = normalize_name(&name);
                (name, norm)
            })
            .collect();

        Ok(cache)
    }

    pub fn upsert(&self, query: &str, query_type: &QueryType) -> Result<(), Error> {
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM queries WHERE query = ?1 AND type = ?2",
            params![query, query_type.to_string()],
            |r| r.get(0),
        )?;
        if exists > 0 {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO queries (query, type) VALUES (?1, ?2)",
            params![query, query_type.to_string()],
        )?;
        Ok(())
    }

    fn search_clock() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64
    }

    pub fn get_cached_search(&self, fingerprint: &str) -> Result<Option<u32>, Error> {
        let now = Self::search_clock();
        match self.conn.query_row(
            "SELECT total_pages FROM search_queries WHERE fingerprint = ?1 AND expires_at > ?2",
            params![fingerprint, now],
            |row| row.get::<_, u32>(0),
        ) {
            Ok(tp) => Ok(Some(tp)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save_search_query(&self, fingerprint: &str, total_pages: u32) -> Result<(), Error> {
        let now = Self::search_clock();
        self.conn.execute(
            "INSERT OR REPLACE INTO search_queries (fingerprint, total_pages, expires_at) VALUES (?1, ?2, ?3)",
            params![fingerprint, total_pages, now + 86400],
        )?;
        Ok(())
    }

    pub fn get_fetched_page_ids(&self, fingerprint: &str) -> Result<Vec<u32>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT page_number FROM search_pages WHERE fingerprint = ?1 ORDER BY page_number",
        )?;
        let rows = stmt.query_map(params![fingerprint], |row| row.get::<_, u32>(0))?;
        rows.collect()
    }

    pub fn get_cached_page(&self, fingerprint: &str, page: u32) -> Result<Option<String>, Error> {
        match self.conn.query_row(
            "SELECT summaries_json FROM search_pages WHERE fingerprint = ?1 AND page_number = ?2",
            params![fingerprint, page],
            |row| row.get::<_, String>(0),
        ) {
            Ok(json) => Ok(Some(json)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save_cached_page(
        &self,
        fingerprint: &str,
        page: u32,
        summaries_json: &str,
    ) -> Result<(), Error> {
        self.conn.execute(
            "INSERT OR REPLACE INTO search_pages (fingerprint, page_number, summaries_json) VALUES (?1, ?2, ?3)",
            params![fingerprint, page, summaries_json],
        )?;
        Ok(())
    }
}

/// Step the schema forward to `SCHEMA_VERSION`, preserving user data
/// (decks, cards, deck_cards, queries). Only the ephemeral search cache is
/// rebuilt.
fn migrate(conn: &Connection, from: u32) -> Result<(), Error> {
    // Ensure the full base schema exists (core tables, indexes, cache tables).
    // Every CREATE is IF NOT EXISTS, so existing rows are preserved.
    Db::create_tables(conn)?;

    // v6 -> v7: the search cache was reworked (fingerprint is now a canonical
    // encoding of the raw query parameters, query_json column removed). The
    // cache is ephemeral, so rebuild these tables; decks/cards stay intact.
    if from == 6 {
        conn.execute_batch(
            r#"
            DROP TABLE IF EXISTS search_pages;
            DROP TABLE IF EXISTS search_queries;
            CREATE TABLE search_queries (
                fingerprint TEXT PRIMARY KEY,
                total_pages INTEGER NOT NULL DEFAULT 0,
                expires_at INTEGER NOT NULL
            );
            CREATE TABLE search_pages (
                fingerprint TEXT NOT NULL REFERENCES search_queries(fingerprint),
                page_number INTEGER NOT NULL,
                summaries_json TEXT NOT NULL,
                PRIMARY KEY (fingerprint, page_number)
            );
        "#,
        )?;
    }

    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env::temp_dir;
    use std::fs::remove_file;
    use std::path::PathBuf;
    use std::process::id;

    fn tmp_path(name: &str) -> PathBuf {
        let mut p = temp_dir();
        p.push(format!("mtga-db-test-{name}-{}.db", id()));
        let _ = remove_file(&p);
        let _ = remove_file(format!("{}-wal", p.display()));
        let _ = remove_file(format!("{}-shm", p.display()));
        p
    }

    fn seed_decks_cards(conn: &Connection) {
        conn.execute_batch(
            r#"
            CREATE TABLE decks (
                provider_id     TEXT PRIMARY KEY,
                name            TEXT NOT NULL,
                format          TEXT NOT NULL,
                created_at      TEXT NOT NULL,
                updated_at      TEXT NOT NULL,
                source          TEXT DEFAULT NULL
            );
            CREATE TABLE cards (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                name            TEXT NOT NULL,
                [set]           TEXT NOT NULL,
                cn              TEXT NOT NULL,
                UNIQUE([set], cn)
            );
            CREATE TABLE deck_cards (
                deck_id         TEXT NOT NULL REFERENCES decks(provider_id),
                card_id         INTEGER NOT NULL REFERENCES cards(id),
                count           INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (deck_id, card_id)
            );
            CREATE TABLE "queries" (
                "id" INTEGER PRIMARY KEY AUTOINCREMENT,
                "query" VARCHAR(50) NULL DEFAULT NULL,
                "type" VARCHAR(10) NULL DEFAULT NULL
            );
        "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO decks VALUES ('d1','Deck A','Commander','2024-01-01','2024-01-02','Moxfield')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cards (name, [set], cn) VALUES ('Sol Ring','CMD','1')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO deck_cards VALUES ('d1', 1, 2)", [])
            .unwrap();
        conn.execute(
            "INSERT INTO queries (query, type) VALUES ('sol ring','card')",
            [],
        )
        .unwrap();
    }

    /// Old v6 schema: search cache tables carry the legacy `query_json` column.
    fn seed_legacy_v6(conn: &Connection) {
        seed_decks_cards(conn);
        conn.execute_batch(
            r#"
            CREATE TABLE search_queries (
                fingerprint TEXT PRIMARY KEY,
                query_json TEXT NOT NULL,
                total_pages INTEGER NOT NULL DEFAULT 0,
                expires_at INTEGER NOT NULL
            );
            CREATE TABLE search_pages (
                fingerprint TEXT NOT NULL REFERENCES search_queries(fingerprint),
                page_number INTEGER NOT NULL,
                summaries_json TEXT NOT NULL,
                PRIMARY KEY (fingerprint, page_number)
            );
        "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO search_queries VALUES ('legacy-fp','legacy-query-json',3,9999999999)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO search_pages VALUES ('legacy-fp', 1, '[]')", [])
            .unwrap();
        conn.pragma_update(None, "user_version", 6).unwrap();
    }

    fn search_columns(conn: &Connection, table: &str) -> Vec<String> {
        conn.prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    }

    #[test]
    fn migrates_v6_preserving_user_data() {
        let path = tmp_path("v6");
        {
            let conn = Connection::open(&path).unwrap();
            seed_legacy_v6(&conn);
        }

        let db = Db::open(&path).unwrap();
        let conn = db.connection();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM decks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM cards", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM deck_cards", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM queries", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );

        assert_eq!(
            search_columns(conn, "search_queries"),
            vec!["fingerprint", "total_pages", "expires_at"]
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM search_queries", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM search_pages", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn migrates_v5_preserving_user_data() {
        let path = tmp_path("v5");
        {
            let conn = Connection::open(&path).unwrap();
            seed_decks_cards(&conn);
            conn.pragma_update(None, "user_version", 5).unwrap();
        }

        let db = Db::open(&path).unwrap();
        let conn = db.connection();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM decks", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM cards", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM deck_cards", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            conn.query_row("SELECT COUNT(*) FROM queries", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );

        assert_eq!(
            search_columns(conn, "search_queries"),
            vec!["fingerprint", "total_pages", "expires_at"]
        );
    }

    #[test]
    fn opens_fresh_database() {
        let path = tmp_path("fresh");
        let db = Db::open(&path).unwrap();
        let conn = db.connection();

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(
            search_columns(conn, "search_queries"),
            vec!["fingerprint", "total_pages", "expires_at"]
        );
    }

    #[test]
    fn cache_roundtrip_without_query_json() {
        let path = tmp_path("cache");
        let db = Db::open(&path).unwrap();
        db.save_search_query("raw-fp", 5).unwrap();
        db.save_cached_page("raw-fp", 2, "[{\"id\":\"x\"}]")
            .unwrap();

        let page_ids = db.get_fetched_page_ids("raw-fp").unwrap();
        assert_eq!(page_ids, vec![2]);
        assert_eq!(
            db.get_cached_page("raw-fp", 2).unwrap().unwrap(),
            "[{\"id\":\"x\"}]"
        );
        assert_eq!(db.get_cached_search("raw-fp").unwrap(), Some(5));
    }
}
