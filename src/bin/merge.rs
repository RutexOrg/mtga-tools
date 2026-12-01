use std::collections::HashMap;
use std::error::Error;
use std::fs::copy;
use std::path::Path;
use std::process::exit;

use clap::Parser;
use rusqlite::{Connection, Error as SqlError, OpenFlags, params};

use mtga_tools::db::Db;

#[derive(Parser)]
#[command(
    name = "merge",
    about = "Merge decks from one database into another, skipping duplicates"
)]
struct Cli {
    #[arg(
        long,
        help = "Source database (read-only) to copy decks and cards from"
    )]
    from: String,

    #[arg(
        long,
        help = "Destination database; mutated in place, a .bak backup is created first"
    )]
    into: String,
}

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();

    if cli.from == cli.into {
        eprintln!("--from and --into must be different files");
        exit(1);
    }
    if !Path::new(&cli.from).exists() {
        eprintln!("Source database not found: {}", cli.from);
        exit(1);
    }
    if !Path::new(&cli.into).exists() {
        eprintln!("Destination database not found: {}", cli.into);
        exit(1);
    }

    let from_version = schema_version(&cli.from)?;
    let into_version = schema_version(&cli.into)?;
    if from_version != into_version {
        eprintln!(
            "Schema version mismatch: {} is schema v{from_version}, {} is schema v{into_version}. Migrate both databases to the same schema version before merging.",
            cli.from, cli.into
        );
        exit(1);
    }

    let bak = format!("{}.bak", cli.into);
    copy(&cli.into, &bak)?;
    println!("Backup created: {bak}");

    let src = Db::open_readonly(&cli.from)?;
    let dst = Db::open(&cli.into)?;

    let stats = merge(&src, &dst)?;

    println!(
        "Done. {} decks copied, {} skipped (duplicates), {} new cards added.",
        stats.copied, stats.skipped, stats.new_cards
    );
    Ok(())
}

struct MergeStats {
    copied: u64,
    skipped: u64,
    new_cards: u64,
}

fn schema_version(path: &str) -> Result<u32, SqlError> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

fn merge(src: &Db, dst: &Db) -> Result<MergeStats, SqlError> {
    let decks = {
        let mut stmt = src.connection().prepare(
            "SELECT provider_id, name, format, created_at, updated_at, source FROM decks ORDER BY provider_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let mut deck_cards: HashMap<String, Vec<(String, String, String, i64)>> = HashMap::new();
    {
        let mut stmt = src.connection().prepare(
            r#"SELECT dc.deck_id, c.name, c."set", c.cn, dc.count
               FROM deck_cards dc
               JOIN cards c ON c.id = dc.card_id
               ORDER BY dc.deck_id"#,
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (deck_id, name, set, cn, count) = row?;
            deck_cards
                .entry(deck_id)
                .or_default()
                .push((name, set, cn, count));
        }
    }

    let conn = dst.connection();
    let tx = conn.unchecked_transaction()?;

    let mut stats = MergeStats {
        copied: 0,
        skipped: 0,
        new_cards: 0,
    };

    for (provider_id, name, format, created_at, updated_at, source) in &decks {
        tx.execute(
            "INSERT OR IGNORE INTO decks (provider_id, name, format, created_at, updated_at, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![provider_id, name, format, created_at, updated_at, source],
        )?;
        if tx.changes() == 0 {
            stats.skipped += 1;
            continue;
        }
        stats.copied += 1;

        for (card_name, set, cn, count) in deck_cards.get(provider_id).into_iter().flatten() {
            tx.execute(
                "INSERT OR IGNORE INTO cards (name, \"set\", cn) VALUES (?1, ?2, ?3)",
                params![card_name, set, cn],
            )?;
            if tx.changes() > 0 {
                stats.new_cards += 1;
            }
            let card_id: i64 = tx.query_row(
                "SELECT id FROM cards WHERE \"set\" = ?1 AND cn = ?2",
                params![set, cn],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO deck_cards (deck_id, card_id, count) VALUES (?1, ?2, ?3)",
                params![provider_id, card_id, *count as i32],
            )?;
        }

        tx.execute(
            "UPDATE decks SET total_cards = (SELECT COALESCE(SUM(count),0) FROM deck_cards WHERE deck_id = ?1) WHERE provider_id = ?1",
            params![provider_id],
        )?;
    }

    tx.commit()?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env::temp_dir;
    use std::fs::remove_file;
    use std::path::PathBuf;
    use std::process::id;

    fn tmp_db(name: &str) -> PathBuf {
        let mut p = temp_dir();
        p.push(format!("merge-test-{name}-{}.db", id()));
        let _ = remove_file(&p);
        let _ = remove_file(format!("{}-wal", p.display()));
        let _ = remove_file(format!("{}-shm", p.display()));
        p
    }

    fn insert_deck(db: &Db, id: &str, name: &str, cards: &[(&str, &str, &str, i64)]) {
        let conn = db.connection();
        conn.execute(
            "INSERT INTO decks (provider_id, name, format, created_at, updated_at, source)
             VALUES (?1, ?2, 'Standard', '2024-01-01', '2024-01-02', 'Moxfield')",
            params![id, name],
        )
        .unwrap();
        for (card_name, set, cn, count) in cards {
            conn.execute(
                "INSERT OR IGNORE INTO cards (name, \"set\", cn) VALUES (?1, ?2, ?3)",
                params![card_name, set, cn],
            )
            .unwrap();
            let card_id: i64 = conn
                .query_row(
                    "SELECT id FROM cards WHERE \"set\" = ?1 AND cn = ?2",
                    params![set, cn],
                    |r| r.get(0),
                )
                .unwrap();
            conn.execute(
                "INSERT INTO deck_cards (deck_id, card_id, count) VALUES (?1, ?2, ?3)",
                params![id, card_id, count],
            )
            .unwrap();
        }
    }

    #[test]
    fn merges_skipping_duplicates() {
        let src_path = tmp_db("src");
        let dst_path = tmp_db("dst");

        {
            let src = Db::open(&src_path).unwrap();
            insert_deck(&src, "d1", "Deck One", &[("Sol Ring", "CMD", "1", 2)]);
            insert_deck(&src, "d2", "Deck Two", &[("Black Lotus", "LEA", "1", 1)]);

            let dst = Db::open(&dst_path).unwrap();
            insert_deck(&dst, "d1", "Deck One", &[("Sol Ring", "CMD", "1", 2)]);

            let stats = merge(&src, &dst).unwrap();
            assert_eq!(stats.copied, 1);
            assert_eq!(stats.skipped, 1);
            assert_eq!(stats.new_cards, 1);
        }

        let dst = Db::open(&dst_path).unwrap();
        let count: i64 = dst
            .connection()
            .query_row("SELECT COUNT(*) FROM decks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let cards: i64 = dst
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM deck_cards dc JOIN decks d ON d.provider_id = dc.deck_id WHERE dc.deck_id = 'd2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(cards, 1);

        let _ = remove_file(&src_path);
        let _ = remove_file(&dst_path);
    }

    #[test]
    fn merge_is_idempotent() {
        let src_path = tmp_db("src2");
        let dst_path = tmp_db("dst2");

        {
            let src = Db::open(&src_path).unwrap();
            insert_deck(&src, "d1", "Deck One", &[("Sol Ring", "CMD", "1", 2)]);

            let dst = Db::open(&dst_path).unwrap();
            let stats = merge(&src, &dst).unwrap();
            assert_eq!(stats.copied, 1);
            let stats = merge(&src, &dst).unwrap();
            assert_eq!(stats.copied, 0);
            assert_eq!(stats.skipped, 1);
        }

        let dst = Db::open(&dst_path).unwrap();
        let count: i64 = dst
            .connection()
            .query_row("SELECT COUNT(*) FROM decks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);

        let _ = remove_file(&src_path);
        let _ = remove_file(&dst_path);
    }
}
