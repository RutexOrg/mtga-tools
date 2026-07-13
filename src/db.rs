use std::io::{self, Write};
use std::path::Path;

use rusqlite::{params, Connection};

use crate::archidekt::{DeckCard, DeckDetail};

const SCHEMA_VERSION: u32 = 5;

pub struct Db {
    conn: Connection,
}

pub struct DeckInfo {
    pub id: i64,
    pub name: String,
    pub format: String,
}

pub struct DeckCardRow {
    pub card_name: String,
    pub set: String,
    pub collector_number: String,
    pub count: i32,
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;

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

        conn.execute_batch("DROP TABLE IF EXISTS deck_cards; DROP TABLE IF EXISTS decks;")?;
        Self::create_tables(&conn)?;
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
                updated_at      TEXT NOT NULL
            );

            CREATE TABLE deck_cards (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                deck_id         INTEGER NOT NULL REFERENCES decks(id),
                archidekt_id    INTEGER NOT NULL,
                card_name       TEXT NOT NULL,
                [set]           TEXT NOT NULL,
                collector_number TEXT NOT NULL,
                count           INTEGER NOT NULL
            );
            ",
        )?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(())
    }

    // ── decks ───────────────────────────────────────────────────────

    pub fn upsert_deck(&self, deck: &DeckDetail) -> Result<(), rusqlite::Error> {
        self.conn.execute(
            "INSERT OR REPLACE INTO decks (id, name, format, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                deck.id,
                deck.name,
                deck.deck_format.to_string(),
                deck.created_at,
                deck.updated_at,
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
        cards: &[DeckCard],
    ) -> Result<(), rusqlite::Error> {
        self.conn
            .execute("DELETE FROM deck_cards WHERE deck_id = ?1", params![deck_id])?;

        // Deduplicate by (set, cn) — sum quantities
        use std::collections::HashMap;
        let mut merged: HashMap<(String, String), (String, i64, i32)> = HashMap::new();
        for dc in cards {
            let set = dc.card.edition.code.to_uppercase();
            let cn = clean_collector_number(&dc.card.collector_number);
            let key = (set.clone(), cn.clone());
            let entry = merged.entry(key).or_insert((dc.card.oracle_card.name.clone(), dc.card.id, 0));
            entry.2 += dc.quantity;
        }

        let mut stmt = self.conn.prepare(
            "INSERT INTO deck_cards (deck_id, archidekt_id, card_name, [set], collector_number, count)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;

        for ((set, cn), (name, archidekt_id, count)) in merged {
            stmt.execute(params![deck_id, archidekt_id, name, set, cn, count])?;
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

    pub fn deck_cards(&self, deck_id: i64) -> Result<Vec<DeckCardRow>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT card_name, [set], collector_number, count FROM deck_cards WHERE deck_id = ?1",
        )?;
        let rows = stmt.query_map(params![deck_id], |row| {
            Ok(DeckCardRow {
                card_name: row.get(0)?,
                set: row.get(1)?,
                collector_number: row.get(2)?,
                count: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn all_deck_cards(&self) -> Result<Vec<(i64, Vec<DeckCardRow>)>, rusqlite::Error> {
        let mut stmt = self.conn.prepare(
            "SELECT deck_id, card_name, [set], collector_number, count FROM deck_cards ORDER BY deck_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                DeckCardRow {
                    card_name: row.get(1)?,
                    set: row.get(2)?,
                    collector_number: row.get(3)?,
                    count: row.get(4)?,
                },
            ))
        })?;

        let mut result: Vec<(i64, Vec<DeckCardRow>)> = Vec::new();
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

/// Normalize a collector number to digits-only for matching with Arena collections.
///
/// Handles:
/// - `"201★"` → `"201"`
/// - `"10E-270"` → `"270"` (Scryfall dash format: take part after last dash)
/// - `"SOK-144"` → `"144"`
/// - `"152p"`, `"100s"`, `"1012a"` → strip trailing variant suffix
/// - `"C18-222"` → `"222"`
fn clean_collector_number(raw: &str) -> String {
    // Take part after last dash if present
    let base = match raw.rfind('-') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    };

    // Strip ★
    let base = base.replace('★', "");

    // Strip trailing single-letter variant suffix (p, s, a, b, c, d, z, etc.)
    let base = base.trim_end_matches(|c: char| c.is_ascii_alphabetic());

    // Keep only digits
    base.chars().filter(|c| c.is_ascii_digit()).collect()
}
