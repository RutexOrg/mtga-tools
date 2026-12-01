use std::collections::HashMap;
use std::error::Error;
use std::fs::read_to_string;
use std::mem::take;
use std::sync::mpsc::sync_channel;
use std::thread::spawn;

use clap::{ArgAction, Parser, Subcommand};
use indicatif::ProgressBar;
use rayon::prelude::*;
use rusqlite::{Row, ToSql};

use mtga_tools::arena_legal::{ArenaFormat, ArenaLegal, LegalityStatus};
use mtga_tools::card::{CardEntry, normalize_name};
use mtga_tools::db::{Db, DeckInfo};

const COLLECTION_PATH: &str = r"C:\dev\mtga-collection-extractor\data\output\mtga_collection.json";

#[derive(Parser)]
#[command(name = "matches", about = "Find decks matching your collection")]
struct Cli {
    #[arg(long, default_value = "mtga.db")]
    db: String,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    List {
        #[arg(long, default_value_t = 0.75)]
        min: f64,
        #[arg(long)]
        min_size: Option<u32>,
        #[arg(long, short = 'n')]
        name: Option<String>,
        #[arg(long, short = 'c', action = ArgAction::Append)]
        card: Vec<String>,
        #[arg(long)]
        allow_errors: bool,
        #[arg(long)]
        skip_arena: bool,
        #[arg(long, short = 'v')]
        json_path: Option<String>,
    },
    Show {
        provider_id: String,
    },
}

type SetCnMap = HashMap<(String, String), u32>;
type NameMap = HashMap<String, u32>;

fn load_collection(json_path: Option<String>) -> Result<(SetCnMap, NameMap), Box<dyn Error>> {
    let data = read_to_string(json_path.unwrap_or(COLLECTION_PATH.into()))?;
    let cards = CardEntry::from_collection_json(&data)?;
    let mut set_cn = SetCnMap::new();
    let mut by_name = NameMap::new();
    for entry in cards {
        let key = (entry.set.to_uppercase(), entry.cn.clone());
        *set_cn.entry(key).or_insert(0) += entry.count;
        let norm = normalize_name(&entry.name);
        *by_name.entry(norm).or_insert(0) += entry.count;
    }
    Ok((set_cn, by_name))
}

struct ArenaCompat {
    historic_legal: bool,
    timeless_legal: bool,
    brawl_legal: bool,
    not_in_arena: u32,
    banned: u32,
    not_legal: u32,
}

struct DeckMatch {
    provider_id: String,
    name: String,
    format: String,
    url: String,
    owned: u32,
    total: u32,
    unique_names: u32,
    arena: ArenaCompat,
}

struct DeckCandidate {
    provider_id: String,
    name: String,
    format: String,
    url: String,
    owned: u32,
    total: u32,
    unique_names: u32,
}

impl DeckCandidate {
    fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.owned as f64 / self.total as f64
        }
    }
}

impl DeckMatch {
    fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.owned as f64 / self.total as f64
        }
    }
}

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const RESET: &str = "\x1b[0m";

fn format_issues(a: &ArenaCompat) -> Option<String> {
    let mut parts = Vec::new();
    if a.not_in_arena > 0 {
        parts.push(format!("{} not in arena", a.not_in_arena));
    }
    if a.banned > 0 {
        parts.push(format!("{} banned", a.banned));
    }
    if a.not_legal > 0 {
        parts.push(format!("{} not legal", a.not_legal));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn format_pct(ratio: f64) -> String {
    format!("{:>4.1}%", ratio * 100.0)
}

fn print_deck_line(m: &DeckMatch) {
    let green = m.arena.historic_legal;
    let suffix = format_issues(&m.arena)
        .map(|s| format!(" {RED}{s}{RESET}"))
        .unwrap_or_default();

    if green {
        println!(
            "{GREEN}{:>22}{RESET}  {:>5}/{:<5} {:>5}  {} [{}]  {GREEN}{}{RESET}",
            m.provider_id,
            m.owned,
            m.total,
            format_pct(m.ratio()),
            m.name,
            m.format,
            m.url
        );
    } else {
        println!(
            "{:>22}  {:>5}/{:<5} {:>5}  {} [{}]  {}{suffix}",
            m.provider_id,
            m.owned,
            m.total,
            format_pct(m.ratio()),
            m.name,
            m.format,
            m.url
        );
    }
}

fn is_mana_deck(m: &DeckMatch) -> bool {
    m.unique_names > 0 && (m.total as f64 / m.unique_names as f64) >= 6.0 && m.total >= 60
}

#[allow(clippy::too_many_arguments)]
fn score_deck(
    provider_id: &str,
    cards: &[CardEntry],
    set_cn: &SetCnMap,
    by_name: &NameMap,
    norm_cache: &HashMap<String, String>,
    normalized_card_filters: &[String],
    name_filter: &Option<String>,
    min_size: Option<u32>,
    decks_by_id: &HashMap<&str, &DeckInfo>,
) -> Option<DeckCandidate> {
    let deck = decks_by_id.get(provider_id)?;

    if let Some(n) = name_filter {
        if !deck.name.to_lowercase().contains(&n.to_lowercase()) {
            return None;
        }
    }

    if !normalized_card_filters.is_empty() {
        for nf in normalized_card_filters {
            let found = cards.iter().any(|c| {
                let norm = norm_cache
                    .get(&c.name)
                    .map(|s| s.as_str())
                    .unwrap_or(&c.name);
                norm.contains(nf.as_str())
            });
            if !found {
                return None;
            }
        }
    }

    let total: u32 = cards
        .iter()
        .map(|c| c.count)
        .fold(0u32, |a, b| a.saturating_add(b));
    if total < 30 {
        return None;
    }
    if let Some(ms) = min_size {
        if total < ms {
            return None;
        }
    }

    let unique_names = cards.len() as u32;
    let url = deck.url();
    let owned: u32 = cards
        .iter()
        .map(|c| {
            let need = c.count;
            let key = (c.set.clone(), c.cn.clone());
            let from_set = set_cn.get(&key).copied().unwrap_or(0);
            let norm = norm_cache
                .get(&c.name)
                .map(|s| s.as_str())
                .unwrap_or(&c.name);
            let from_name = by_name.get(norm).copied().unwrap_or(0);
            from_set.max(from_name).min(need)
        })
        .fold(0u32, |a, b| a.saturating_add(b));

    if total == 0 {
        return None;
    }

    Some(DeckCandidate {
        provider_id: provider_id.to_string(),
        name: deck.name.clone(),
        format: deck.format.clone(),
        url,
        owned,
        total,
        unique_names,
    })
}

fn list_matches(
    db_path: &str,
    db: &Db,
    min: f64,
    min_size: Option<u32>,
    name_filter: &Option<String>,
    card_filters: &[String],
    allow_errors: bool,
    skip_arena: bool,
    json_path: Option<String>
) -> Result<(), Box<dyn Error>> {
    let (set_cn, by_name) = load_collection(json_path)?;

    let decks = db.get_all_decks()?;
    let deck_count = decks.len();

    let norm_cache = db.load_normalized_names()?;
    let normalized_card_filters: Vec<String> =
        card_filters.iter().map(|c| normalize_name(c)).collect();

    // Resolve card filters to concrete card ids up front so the producer can
    // restrict the scan to decks containing all of them.
    let mut card_filter_ids: Vec<Vec<i64>> = Vec::new();
    for nf in &normalized_card_filters {
        let ids = db.card_ids_matching_name(nf)?;
        if ids.is_empty() {
            println!("0 decks found.");
            return Ok(());
        }
        card_filter_ids.push(ids);
    }

    // Build deck lookup by provider_id
    let decks_by_id: HashMap<&str, &DeckInfo> =
        decks.iter().map(|d| (d.provider_id.as_str(), d)).collect();

    // ── Producer: single thread reads SQLite, sends decks through channel ──
    let (tx, rx) = sync_channel::<(String, Vec<CardEntry>)>(100);

    let name_filter_clone = name_filter.clone();
    let min_size_copy = min_size;

    let producer_path = db_path.to_string();
    let producer = spawn(move || -> Result<(), Box<dyn Error + Send + Sync>> {
        let pdb = Db::open_readonly(&producer_path)?;

        // Build WHERE clauses and params inside the thread (avoids Clone issues).
        let mut parts: Vec<String> = Vec::new();
        let mut all_params: Vec<Box<dyn ToSql>> = Vec::new();

        // When a card filter is present, the card-id subquery is already very
        // selective; apply name/min-size in the scoring pass instead of adding
        // more (potentially non-selective) deck-id subqueries.
        if card_filter_ids.is_empty() {
            if let Some(n) = &name_filter_clone {
                parts.push(
                    "dc.deck_id IN (SELECT provider_id FROM decks WHERE lower(name) LIKE lower(?))".to_string(),
                );
                all_params.push(Box::new(format!("%{}%", n)));
            }

            if let Some(ms) = min_size_copy {
                parts.push(
                    "dc.deck_id IN (SELECT provider_id FROM decks WHERE total_cards >= ?)".to_string(),
                );
                all_params.push(Box::new(ms as i64));
            }
        }

        for ids in &card_filter_ids {
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            parts.push(format!(
                "dc.deck_id IN (SELECT DISTINCT deck_id FROM deck_cards WHERE card_id IN ({}))",
                placeholders
            ));
            for id in ids {
                all_params.push(Box::new(*id));
            }
        }

        let mut sql = String::from(
            "SELECT dc.deck_id, c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id",
        );
        if !parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&parts.join(" AND "));
        }
        sql.push_str(" ORDER BY dc.deck_id");

        let param_refs: Vec<&dyn ToSql> = all_params.iter().map(|p| p.as_ref()).collect();

        let mut stmt = pdb.connection().prepare(&sql)?;
        let rows = stmt.query_map(param_refs.as_slice(), |row: &Row<'_>| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i32>(4)?.max(0) as u32,
            ))
        })?;

        let mut cur_id = String::new();
        let mut cur_cards: Vec<CardEntry> = Vec::new();

        for row in rows {
            let (deck_id, name, set_code, cn, count) = row?;
            if deck_id == cur_id {
                cur_cards.push(CardEntry::new(name, set_code, cn, count));
            } else {
                if !cur_cards.is_empty() {
                    let prev_id = take(&mut cur_id);
                    let cards = take(&mut cur_cards);
                    if tx.send((prev_id, cards)).is_err() {
                        break;
                    }
                }
                cur_id = deck_id;
                cur_cards.push(CardEntry::new(name, set_code, cn, count));
            }
        }

        if !cur_cards.is_empty() {
            tx.send((cur_id, cur_cards)).ok();
        }

        Ok(())
    });

    // ── Consumer: rayon par_bridge processes decks in parallel ──
    let pb = ProgressBar::new(deck_count as u64);
    pb.set_message("Scanning decks...");

    let mut candidates: Vec<DeckCandidate> = rx
        .into_iter()
        .par_bridge()
        .filter_map(|(deck_id, cards)| {
            pb.inc(1);
            score_deck(
                &deck_id,
                &cards,
                &set_cn,
                &by_name,
                &norm_cache,
                &normalized_card_filters,
                name_filter,
                min_size,
                &decks_by_id,
            )
        })
        .collect();

    // Propagate any producer error
    match producer.join() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            let err: Box<dyn Error> = e;
            return Err(err);
        }
        Err(_) => panic!("producer panicked"),
    }

    pb.finish_with_message("Done");

    candidates.sort_by(|a, b| b.ratio().partial_cmp(&a.ratio()).unwrap());
    candidates.retain(|m| m.ratio() >= min);

    let count = candidates.len();

    let matches: Vec<DeckMatch> = if skip_arena {
        eprintln!("{} decks match (Arena legality check skipped)", count);
        candidates
            .into_iter()
            .map(|c| DeckMatch {
                provider_id: c.provider_id,
                name: c.name,
                format: c.format,
                url: c.url,
                owned: c.owned,
                total: c.total,
                unique_names: c.unique_names,
                arena: ArenaCompat {
                    historic_legal: true,
                    timeless_legal: true,
                    brawl_legal: true,
                    not_in_arena: 0,
                    banned: 0,
                    not_legal: 0,
                },
            })
            .collect()
    } else {
        eprintln!("{} decks match, checking Arena formats...", count);

        // Load card data for candidates only
        let candidate_ids: Vec<&str> = candidates.iter().map(|c| c.provider_id.as_str()).collect();
        let cards_for_arena = db.deck_cards_by_ids(&candidate_ids)?;

        let arena_engine = ArenaLegal::load(false)?;
        let arena_formats = [
            ArenaFormat::Historic,
            ArenaFormat::Timeless,
            ArenaFormat::Brawl,
        ];

        // Pass 2: single pass checking all 3 formats per card
        candidates
            .par_iter()
            .map(|c| {
                let cards = cards_for_arena.get(&c.provider_id).unwrap();

                // Use original names — normalize_name inside lookup_card handles its own normalization
                let deck_cards: Vec<(String, u32)> =
                    cards.iter().map(|c| (c.name.clone(), c.count)).collect();

                let mut card_worst: HashMap<String, (u32, LegalityStatus, bool)> = HashMap::new();
                let mut historic_legal = true;
                let mut timeless_legal = true;
                let mut brawl_legal = true;

                for (norm_name, count) in &deck_cards {
                    let checks =
                        arena_engine.check_card_all_formats(norm_name, *count, &arena_formats);

                    for (fmt_idx, check) in checks.iter().enumerate() {
                        match fmt_idx {
                            0 => {
                                historic_legal = historic_legal
                                    && matches!(check.legality, LegalityStatus::Legal)
                            }
                            1 => {
                                timeless_legal = timeless_legal
                                    && matches!(check.legality, LegalityStatus::Legal)
                            }
                            2 => {
                                brawl_legal =
                                    brawl_legal && matches!(check.legality, LegalityStatus::Legal)
                            }
                            _ => {}
                        }

                        let entry = card_worst.entry(check.name.clone()).or_insert((
                            check.count,
                            check.legality.clone(),
                            check.available_on_arena,
                        ));
                        let worse = match (&entry.1, &check.legality) {
                            (_, LegalityStatus::Banned) => LegalityStatus::Banned,
                            (LegalityStatus::Banned, _) => LegalityStatus::Banned,
                            (_, LegalityStatus::NotFound) => LegalityStatus::NotFound,
                            (LegalityStatus::NotFound, _) => LegalityStatus::NotFound,
                            (_, LegalityStatus::NotLegal) => LegalityStatus::NotLegal,
                            (LegalityStatus::NotLegal, _) => LegalityStatus::NotLegal,
                            _ => LegalityStatus::Legal,
                        };
                        entry.1 = worse;
                        entry.2 = entry.2 && check.available_on_arena;
                    }
                }

                let mut not_in_arena = 0u32;
                let mut banned = 0u32;
                let mut not_legal = 0u32;
                for (_, status, available) in card_worst.values() {
                    match status {
                        LegalityStatus::NotFound => not_in_arena += 1,
                        LegalityStatus::NotLegal if !available => not_in_arena += 1,
                        LegalityStatus::NotLegal => not_legal += 1,
                        LegalityStatus::Banned => banned += 1,
                        _ => {}
                    }
                }

                DeckMatch {
                    provider_id: c.provider_id.clone(),
                    name: c.name.clone(),
                    format: c.format.clone(),
                    url: c.url.clone(),
                    owned: c.owned,
                    total: c.total,
                    unique_names: c.unique_names,
                    arena: ArenaCompat {
                        historic_legal,
                        timeless_legal,
                        brawl_legal,
                        not_in_arena,
                        banned,
                        not_legal,
                    },
                }
            })
            .collect()
    };

    let has_errors =
        |m: &DeckMatch| m.arena.not_in_arena > 0 || m.arena.banned > 0 || m.arena.not_legal > 0;
    let matches: Vec<_> = if allow_errors {
        matches
    } else {
        matches.into_iter().filter(|m| !has_errors(m)).collect()
    };

    let (main, rest): (Vec<_>, Vec<_>) = matches
        .into_iter()
        .partition(|m| !is_mana_deck(m) && m.total >= 60);
    let (mana, small): (Vec<_>, Vec<_>) = rest.into_iter().partition(|m| is_mana_deck(m));

    println!("Deck matches (>= {:.0}%):\n", min * 100.0);
    println!(
        "{:>22}  {:>5}/{:<5} {:>5}  {}",
        "ID", "Own", "Total", "Pct", "Name"
    );
    println!("{}", "-".repeat(80));
    for m in &main {
        print_deck_line(m);
    }

    if !mana.is_empty() {
        println!("\nMana-decks (high land count):");
        println!("{}", "-".repeat(80));
        for m in &mana {
            print_deck_line(m);
        }
    }
    if !small.is_empty() {
        println!("\nSmall decks (< 60 cards):");
        println!("{}", "-".repeat(80));
        for m in &small {
            print_deck_line(m);
        }
    }
    println!("\n{} decks found.", main.len() + mana.len() + small.len());
    Ok(())
}

fn show_deck(db: &Db, provider_id: &str) -> Result<(), Box<dyn Error>> {
    let (set_cn, by_name) = load_collection(None)?;
    let norm_cache = db.load_normalized_names()?;
    let decks = db.get_all_decks()?;
    let deck = decks
        .iter()
        .find(|d| d.provider_id == provider_id)
        .ok_or_else(|| format!("Deck {provider_id} not found"))?;
    let cards = db.deck_cards(provider_id)?;

    println!(
        "Deck #{}: {} [{}]\n",
        deck.provider_id, deck.name, deck.format
    );
    println!(
        "{:>5}  {:>5}  {:>3}  {:<30}  {:>3}  {:<4}  {}",
        "Own", "Need", "Set", "Name", "CN", "Via", "Match"
    );
    println!("{}", "-".repeat(80));

    let mut owned_total = 0u32;
    let mut need_total = 0u32;

    for c in &cards {
        let need = c.count;
        let key = (c.set.clone(), c.cn.clone());
        let from_set = set_cn.get(&key).copied().unwrap_or(0);
        let norm = norm_cache
            .get(&c.name)
            .map(|s| s.as_str())
            .unwrap_or(&c.name);
        let from_name = by_name.get(norm).copied().unwrap_or(0);
        let avail = from_set.max(from_name);
        let got = avail.min(need);
        owned_total += got;
        need_total += need;

        let via = if from_set > 0 && from_set >= from_name {
            "set"
        } else if from_name > 0 {
            "name"
        } else {
            ""
        };
        let marker = if got >= need { "+" } else { "-" };
        println!(
            "{:>5}  {:>5}  {:<3}  {:<30}  {:>3}  {:<4}  {marker}",
            got, need, c.set, c.name, c.cn, via
        );
    }

    println!(
        "\nOwned: {}/{} ({:.1}%)",
        owned_total,
        need_total,
        if need_total > 0 {
            owned_total as f64 / need_total as f64 * 100.0
        } else {
            0.0
        }
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    // Ensure schema migrations and indexes (e.g. idx_deck_cards_card_id) are applied.
    if let Err(e) = Db::open(&cli.db) {
        eprintln!("Warning: could not apply schema migrations: {e}");
    }
    let db = Db::open_readonly(&cli.db)?;

    match cli.command {
        Command::List {
            min,
            min_size,
            name,
            card,
            allow_errors,
            skip_arena,
            json_path
        } => list_matches(
            &cli.db,
            &db,
            min,
            min_size,
            &name,
            &card,
            allow_errors,
            skip_arena,
            json_path
        ),
        Command::Show { provider_id } => show_deck(&db, &provider_id),
    }
}
