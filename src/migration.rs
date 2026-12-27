use rusqlite::{Connection, Error, params};

pub(crate) const SCHEMA_VERSION: u32 = 8;

pub(crate) fn run_runtime_migrations(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        r#"
            CREATE TABLE IF NOT EXISTS decks (
                provider_id     TEXT PRIMARY KEY,
                name            TEXT NOT NULL,
                format          TEXT NOT NULL,
                created_at      TEXT NOT NULL,
                updated_at      TEXT NOT NULL,
                source          TEXT DEFAULT NULL,
                total_cards     INTEGER
            );

            CREATE TABLE IF NOT EXISTS cards (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                name            TEXT NOT NULL,
                [set]           TEXT NOT NULL,
                cn              TEXT NOT NULL,
                rarity          TEXT NOT NULL DEFAULT '',
                UNIQUE([set], cn)
            );

            CREATE TABLE IF NOT EXISTS deck_cards (
                deck_id         TEXT NOT NULL REFERENCES decks(provider_id),
                card_id         INTEGER NOT NULL REFERENCES cards(id),
                count           INTEGER NOT NULL DEFAULT 1,
                PRIMARY KEY (deck_id, card_id)
            ) WITHOUT ROWID;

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

            DROP INDEX IF EXISTS idx_deck_cards_deck_id;
            CREATE INDEX IF NOT EXISTS idx_deck_cards_card_id ON deck_cards(card_id);
            CREATE INDEX IF NOT EXISTS idx_cards_set_cn ON cards("set", cn);
        "#,
    )?;
    // Backfill total_cards for pre-existing databases (idempotent).
    let _ = conn.execute("ALTER TABLE decks ADD COLUMN total_cards INTEGER", []);
    // Store printing rarity when available (added on demand for existing DBs).
    let _ = conn.execute(
        "ALTER TABLE cards ADD COLUMN rarity TEXT NOT NULL DEFAULT ''",
        [],
    );
    let _ = conn.execute(
        "UPDATE decks SET total_cards = (SELECT COALESCE(SUM(dc.count),0) FROM deck_cards dc WHERE dc.deck_id = decks.provider_id) WHERE total_cards IS NULL",
        [],
    );
    let _ = conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_decks_total_cards ON decks(total_cards)",
        [],
    );
    Ok(())
}

pub(crate) fn create_tables(conn: &Connection) -> Result<(), Error> {
    run_runtime_migrations(conn)?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

pub(crate) fn is_without_rowid(conn: &Connection, table: &str) -> Result<bool, Error> {
    let sql = conn.query_row(
        "SELECT sql FROM sqlite_master WHERE type='table' AND name=?1",
        params![table],
        |row| row.get::<_, Option<String>>(0),
    )?;
    Ok(sql.map(|s| s.contains("WITHOUT ROWID")).unwrap_or(true))
}

fn rebuild_deck_cards_without_rowid(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch(
        r#"
        CREATE TABLE deck_cards_new (
            deck_id         TEXT NOT NULL REFERENCES decks(provider_id),
            card_id         INTEGER NOT NULL REFERENCES cards(id),
            count           INTEGER NOT NULL DEFAULT 1,
            PRIMARY KEY (deck_id, card_id)
        ) WITHOUT ROWID;

        INSERT INTO deck_cards_new (deck_id, card_id, count)
            SELECT deck_id, card_id, count FROM deck_cards
            ORDER BY deck_id, card_id;

        DROP TABLE deck_cards;
        ALTER TABLE deck_cards_new RENAME TO deck_cards;

        PRAGMA foreign_keys=OFF;
        VACUUM;
        "#,
    )?;
    Ok(())
}

/// Step the schema forward to `SCHEMA_VERSION`, preserving user data
/// (decks, cards, deck_cards, queries). Only the ephemeral search cache is
/// rebuilt.
pub(crate) fn migrate(conn: &Connection, from: u32) -> Result<(), Error> {
    // Ensure the full base schema exists (core tables, indexes, cache tables).
    // Every CREATE is IF NOT EXISTS, so existing rows are preserved.
    create_tables(conn)?;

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

    // v7 -> v8: rebuild deck_cards WITHOUT ROWID so the (deck_id, card_id) key
    // is stored once instead of duplicated between the table and its autoindex.
    if from < 8 && !is_without_rowid(conn, "deck_cards")? {
        rebuild_deck_cards_without_rowid(conn)?;
    }

    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}
