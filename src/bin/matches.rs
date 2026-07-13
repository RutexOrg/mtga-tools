use std::collections::HashMap;

use clap::{Parser, Subcommand};
use indicatif::ProgressBar;
use rayon::prelude::*;

use mtga_tools::db::Db;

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
        #[arg(long, short = 'c', action = clap::ArgAction::Append)]
        card: Vec<String>,
    },
    Show {
        deck_id: i64,
    },
}

#[derive(Debug, serde::Deserialize)]
struct CollectionCard {
    #[serde(rename = "card_id")]
    _card_id: u32,
    cn: String,
    count: u32,
    name: String,
    set: String,
}

type SetCnMap = HashMap<(String, String), u32>;
type NameMap = HashMap<String, u32>;

fn normalize_name(name: &str) -> String {
    let mut name = name.trim().to_lowercase();

    if name.starts_with("a-") {
        name = name[2..].trim().to_string();
    }

    if let Some(pos) = name.rfind('(') {
        if name.ends_with(')') {
            name = name[..pos].trim().to_string();
        }
    }

    name = name.replace('\u{00e6}', "ae");
    name = name.replace('\u{2019}', "'");
    name = name.replace('`', "'");
    name = name.replace('\u{2014}', "-");
    name = name.replace('\u{2013}', "-");

    // Strip diacritics via NFD decomposition
    use unicode_normalization::UnicodeNormalization;
    let stripped: String = name.nfd().filter(|c| !('\u{0300}'..='\u{036f}').contains(c)).collect();
    name = stripped;

    let cleaned: String = name.chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '\'' || *c == '-')
        .collect();

    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn load_collection() -> Result<(SetCnMap, NameMap), Box<dyn std::error::Error>> {
    let data = std::fs::read_to_string(COLLECTION_PATH)?;
    let cards: Vec<CollectionCard> = serde_json::from_str(&data)?;
    let mut set_cn = SetCnMap::new();
    let mut by_name = NameMap::new();
    for c in cards {
        let key = (c.set.to_uppercase(), c.cn.clone());
        *set_cn.entry(key).or_insert(0) += c.count;
        let norm = normalize_name(&c.name);
        *by_name.entry(norm).or_insert(0) += c.count;
    }
    Ok((set_cn, by_name))
}

struct DeckMatch {
    id: i64,
    name: String,
    format: String,
    owned: u32,
    total: u32,
}

impl DeckMatch {
    fn ratio(&self) -> f64 {
        if self.total == 0 { 0.0 } else { self.owned as f64 / self.total as f64 }
    }
}

fn list_matches(db: &Db, min: f64, min_size: Option<u32>, name_filter: &Option<String>, card_filters: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (set_cn, by_name) = load_collection()?;
    let decks = db.all_decks()?;
    let all_cards = db.all_deck_cards()?;
    let cards_by_deck: HashMap<i64, Vec<_>> = all_cards.into_iter().collect();

    let normalized_card_filters: Vec<String> = card_filters.iter().map(|c| normalize_name(c)).collect();

    let pb = ProgressBar::new(decks.len() as u64);
    pb.set_message("Scanning decks...");

    let matches: Vec<DeckMatch> = decks
        .par_iter()
        .filter_map(|deck| {
            pb.inc(1);
            if let Some(n) = name_filter {
                if !deck.name.to_lowercase().contains(&n.to_lowercase()) {
                    return None;
                }
            }
            let cards = cards_by_deck.get(&deck.id)?;
            if !normalized_card_filters.is_empty() {
                let deck_card_names: Vec<String> = cards.iter().map(|c| normalize_name(&c.card_name)).collect();
                for nf in &normalized_card_filters {
                    if !deck_card_names.iter().any(|dn| dn.contains(nf.as_str())) {
                        return None;
                    }
                }
            }
            let total: u32 = cards.iter().map(|c| c.count.max(0) as u32).sum();
            if let Some(ms) = min_size {
                if total < ms { return None; }
            }
            let owned: u32 = cards.iter().map(|c| {
                let need = c.count.max(0) as u32;
                let key = (c.set.to_uppercase(), c.collector_number.clone());
                let from_set = set_cn.get(&key).copied().unwrap_or(0);
                let norm = normalize_name(&c.card_name);
                let from_name = by_name.get(&norm).copied().unwrap_or(0);
                from_set.max(from_name).min(need)
            }).sum();
            if total > 0 {
                Some(DeckMatch { id: deck.id, name: deck.name.clone(), format: deck.format.clone(), owned, total })
            } else {
                None
            }
        })
        .collect();

    pb.finish_with_message("Done");

    let mut matches = matches;
    matches.sort_by(|a, b| b.ratio().partial_cmp(&a.ratio()).unwrap());
    matches.retain(|m| m.ratio() >= min);

    let (main, small): (Vec<_>, Vec<_>) = matches.into_iter().partition(|m| m.total >= 60);

    println!("Deck matches (>= {:.0}%):\n", min * 100.0);
    println!("{:>6}  {:>5}/{:<5} {:>5}  {}", "ID", "Own", "Total", "Pct", "Name");
    println!("{}", "-".repeat(60));
    for m in &main {
        println!("{:>6}  {:>5}/{:<5} {:>4.1}%  {} [{}]  https://archidekt.com/decks/{}", m.id, m.owned, m.total, m.ratio() * 100.0, m.name, m.format, m.id);
    }
    if !small.is_empty() {
        println!("\nSmall decks (< 60 cards):");
        println!("{}", "-".repeat(60));
        for m in &small {
            println!("{:>6}  {:>5}/{:<5} {:>4.1}%  {} [{}]  https://archidekt.com/decks/{}", m.id, m.owned, m.total, m.ratio() * 100.0, m.name, m.format, m.id);
        }
    }
    println!("\n{} decks found.", main.len() + small.len());
    Ok(())
}

fn show_deck(db: &Db, deck_id: i64) -> Result<(), Box<dyn std::error::Error>> {
    let (set_cn, by_name) = load_collection()?;
    let decks = db.all_decks()?;
    let deck = decks.iter().find(|d| d.id == deck_id)
        .ok_or_else(|| format!("Deck {deck_id} not found"))?;
    let cards = db.deck_cards(deck_id)?;

    println!("Deck #{}: {} [{}]\n", deck.id, deck.name, deck.format);
    println!("{:>5}  {:>5}  {:>3}  {:<30}  {:>3}  {:<4}  {}", "Own", "Need", "Set", "Name", "CN", "Via", "Match");
    println!("{}", "-".repeat(80));

    let mut owned_total = 0u32;
    let mut need_total = 0u32;

    for c in &cards {
        let need = c.count.max(0) as u32;
        let key = (c.set.to_uppercase(), c.collector_number.clone());
        let from_set = set_cn.get(&key).copied().unwrap_or(0);
        let norm = normalize_name(&c.card_name);
        let from_name = by_name.get(&norm).copied().unwrap_or(0);
        let avail = from_set.max(from_name);
        let got = avail.min(need);
        owned_total += got;
        need_total += need;

        let via = if from_set > 0 && from_set >= from_name { "set" }
                  else if from_name > 0 { "name" }
                  else { "" };
        let marker = if got >= need { "+" } else { "-" };
        println!("{:>5}  {:>5}  {:<3}  {:<30}  {:>3}  {:<4}  {marker}", got, need, c.set, c.card_name, c.collector_number, via);
    }

    println!("\nOwned: {}/{} ({:.1}%)", owned_total, need_total,
        if need_total > 0 { owned_total as f64 / need_total as f64 * 100.0 } else { 0.0 });
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let db = Db::open(&cli.db)?;

    match cli.command {
        Command::List { min, min_size, name, card } => list_matches(&db, min, min_size, &name, &card),
        Command::Show { deck_id } => show_deck(&db, deck_id),
    }
}
