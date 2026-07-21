use std::io::{self, Write};
use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};

use crate::card::CardEntry;
use crate::share;

const SCHEMA_VERSION: u32 = 5;

pub struct Db {
    conn: Connection,
}

pub struct DeckInfo {
    pub id: i64,
    pub name: String,
    pub format: String,
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;

        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=5000;")?;

        let version: u32 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap_or(0);

        if version == SCHEMA_VERSION {
            return Ok(Self { conn });
        }

        eprintln!("Database schema version mismatch (got {version}, expected {SCHEMA_VERSION}).");
        eprint!("Recreate database? [y/N] ");
        io::stderr().flush().ok();

        let mut answer = String::new();
        io::stdin().read_line(&mut answer).ok();

        if !answer.trim_start().to_lowercase().starts_with('y') {
            std::process::exit(1);
        }

        conn.execute_batch("DROP TABLE IF EXISTS deck_cards; DROP TABLE IF EXISTS cards; DROP TABLE IF EXISTS decks;")?;
        Self::create_tables(&conn)?;
        Ok(Self { conn })
    }

    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self, rusqlite::Error> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags)?;
        conn.execute_batch("PRAGMA busy_timeout=5000;")?;
        Ok(Self { conn })
    }

    fn create_tables(conn: &Connection) -> Result<(), rusqlite::Error> {
        conn.execute_batch(
            "
            CREATE TABLE decks (
                id              INTEGER PRIMARY KEY,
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
                deck_id         INTEGER NOT NULL REFERENCES decks(id),
                card_id         INTEGER NOT NULL REFERENCES cards(id),
                count           INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (deck_id, card_id)
            );
            ",
        )?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    }

    // ── decks ───────────────────────────────────────────────────────

    pub fn upsert_deck(&self, deck: &share::DeckDetail) -> Result<(), rusqlite::Error> {
        let id: i64 = deck.id.parse().unwrap_or(0);
        self.conn.execute(
            "INSERT OR REPLACE INTO decks (id, name, format, created_at, updated_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                deck.name,
                deck.format,
                deck.created_at,
                deck.updated_at,
                deck.source.to_string(),
            ],
        )?;
        Ok(())
    }

    pub fn delete_deck(&self, id: i64) -> Result<(), rusqlite::Error> {
        self.conn
            .execute("DELETE FROM deck_cards WHERE deck_id = ?1", params![id])?;
        self.conn
            .execute("DELETE FROM decks WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn deck_exists(&self, id: i64) -> Result<bool, rusqlite::Error> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM decks WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        Ok(n > 0)
    }

    pub fn existing_deck_ids(&self, ids: &[i64]) -> Result<std::collections::HashSet<i64>, rusqlite::Error> {
        if ids.is_empty() {
            return Ok(std::collections::HashSet::new());
        }
        let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!("SELECT id FROM decks WHERE id IN ({placeholders})");
        let mut stmt = self.conn.prepare(&sql)?;
        let params: Vec<Box<dyn rusqlite::types::ToSql>> = ids
            .iter()
            .map(|id| Box::new(*id) as Box<dyn rusqlite::types::ToSql>)
            .collect();
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let set = stmt.query_map(param_refs.as_slice(), |row| row.get::<_, i64>(0))?
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        Ok(set)
    }

    // ── cards ───────────────────────────────────────────────────────

    pub fn replace_cards(
        &self,
        deck_id: i64,
        cards: &[CardEntry],
    ) -> Result<(), rusqlite::Error> {
        use std::collections::HashMap;

        // Deduplicate by (set, cn) — sum quantities
        let mut merged: HashMap<(&str, &str), (&str, u32)> = HashMap::new();
        for c in cards {
            let key = (c.set.as_str(), c.cn.as_str());
            let entry = merged.entry(key).or_insert((&c.name, 0));
            entry.1 += c.count;
        }

        // Upsert each card into cards table
        let mut upsert = self.conn.prepare(
            "INSERT OR IGNORE INTO cards (name, \"set\", cn) VALUES (?1, ?2, ?3)",
        )?;
        let mut get_id = self.conn.prepare(
            "SELECT id FROM cards WHERE \"set\" = ?1 AND cn = ?2",
        )?;
        let mut card_ids: HashMap<(&str, &str), i64> = HashMap::new();
        for ((set, cn), (name, _)) in &merged {
            upsert.execute(params![name, set, cn])?;
            let id: i64 = get_id.query_row(params![set, cn], |r| r.get(0))?;
            card_ids.insert((set, cn), id);
        }

        // Delete old entries for this deck
        self.conn
            .execute("DELETE FROM deck_cards WHERE deck_id = ?1", params![deck_id])?;

        // Insert new entries
        let mut insert = self.conn.prepare(
            "INSERT INTO deck_cards (deck_id, card_id, count) VALUES (?1, ?2, ?3)",
        )?;
        for ((set, cn), (_, count)) in &merged {
            insert.execute(params![deck_id, card_ids[&(*set, *cn)], *count as i32])?;
        }

        Ok(())
    }

    pub fn deck_card_count(&self, deck_id: i64) -> Result<u32, rusqlite::Error> {
        let n: u32 = self.conn.query_row(
            "SELECT COUNT(*) FROM deck_cards WHERE deck_id = ?1",
            params![deck_id],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    pub fn all_decks(&self) -> Result<Vec<DeckInfo>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, format FROM decks ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(DeckInfo {
                id: row.get(0)?,
                name: row.get(1)?,
                format: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    pub fn deck_cards(&self, deck_id: i64) -> Result<Vec<CardEntry>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id
             WHERE dc.deck_id = ?1",
        )?;
        let rows = stmt.query_map(params![deck_id], |row| {
            Ok(CardEntry::new(
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i32>(3)?.max(0) as u32,
            ))
        })?;
        rows.collect()
    }

    pub fn all_deck_cards(&self) -> Result<Vec<(i64, Vec<CardEntry>)>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT dc.deck_id, c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id
             ORDER BY dc.deck_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                CardEntry::new(
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i32>(4)?.max(0) as u32,
                ),
            ))
        })?;

        let mut result: Vec<(i64, Vec<CardEntry>)> = Vec::new();
        for row in rows {
            let (deck_id, card) = row?;
            match result.last_mut() {
                Some((id, cards)) if *id == deck_id => cards.push(card),
                _ => result.push((deck_id, vec![card])),
            }
        }
        Ok(result)
    }
}
