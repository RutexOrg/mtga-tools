use std::collections::HashSet;
use std::error::Error;
use std::fs::read_to_string;
use std::process::exit;
use std::thread::sleep;
use std::time::Duration;

use clap::{Parser, ValueEnum};
use indicatif::{ProgressBar, ProgressStyle};

use mtga_tools::api::archidekt::{ArchidektAPI, DeckFormat, DeckQuery, OrderBy};
use mtga_tools::api::moxfield::{
    MoxfieldAPI, MoxfieldFormat, MoxfieldQuery, SortDirection, SortType,
};
use mtga_tools::arena_text::{DeckEntry, parse, parse_collection_csv};
use mtga_tools::db::{Db, QueryType};

fn wait_with_progress(d: Duration) {
    let secs = d.as_secs_f64();
    eprintln!("Rate limited — waiting {secs:.0}s");
    let pb = ProgressBar::new(secs as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos:>3}s/{len}s")
            .unwrap()
            .progress_chars("█▉▊▋▌▍▎▏ "),
    );
    for _ in 0..secs as u64 {
        sleep(Duration::from_secs(1));
        pb.inc(1);
    }
    pb.finish_and_clear();
}

#[derive(Parser, Clone)]
#[command(name = "search", about = "Search for decks on Archidekt or Moxfield")]
struct Cli {
    #[arg(long)]
    card_name: Option<String>,

    #[arg(
        long,
        help = "Path to an MTGA-format deck file; searches each card name in it (replaces --card-name)"
    )]
    source_deck: Option<String>,

    #[arg(
        long,
        help = "Path to a collection CSV (card_id,count,name,set,cn); searches each card name in it (replaces --card-name)"
    )]
    source_collection: Option<String>,

    #[arg(long, short = 'n')]
    name: Option<String>,

    #[arg(short, long, default_value_t = 50)]
    limit: u32,

    #[arg(
        long,
        value_delimiter = ',',
        help = "Deck format(s), comma-separated: standard, modern, legacy, vintage, commander, historic (omit for all)"
    )]
    format: Option<Vec<String>>,

    #[arg(short, long, value_enum, default_value_t = OrderByArg::CreatedAt)]
    order: OrderByArg,

    #[arg(short, long)]
    force: bool,

    #[arg(long, default_value = "mtga.db")]
    db: String,

    #[arg(long, help = "Sort direction: asc or desc (Moxfield only)")]
    sort_direction: Option<String>,

    #[arg(
        long,
        help = "Sort type: colors, format, deckBracket, updated, created, views, likes, comments (Moxfield only)"
    )]
    sort_type: Option<String>,

    #[arg(long, default_value_t = SourceArg::Archidekt, value_enum)]
    source: SourceArg,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum SourceArg {
    #[default]
    Archidekt,
    Moxfield,
}

#[derive(Clone, Copy, ValueEnum)]
enum OrderByArg {
    CreatedAt,
    UpdatedAt,
    Name,
    Size,
    ViewCount,
}

impl From<OrderByArg> for OrderBy {
    fn from(arg: OrderByArg) -> Self {
        match arg {
            OrderByArg::CreatedAt => Self::CreatedAt,
            OrderByArg::UpdatedAt => Self::UpdatedAt,
            OrderByArg::Name => Self::Name,
            OrderByArg::Size => Self::Size,
            OrderByArg::ViewCount => Self::ViewCount,
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let db = Db::open(&cli.db)?;

    let mut entries: Vec<DeckEntry> = Vec::new();
    if let Some(path) = &cli.source_deck {
        let text = read_to_string(path)?;
        let deck = parse(&text).map_err(|e| format!("Failed to parse deck file '{path}': {e}"))?;
        entries = deck.main.into_iter().chain(deck.sideboard).collect();
    }
    if let Some(path) = &cli.source_collection {
        let text = read_to_string(path)?;
        entries = parse_collection_csv(&text)
            .map_err(|e| format!("Failed to parse collection CSV '{path}': {e}"))?;
    }

    let queries: Vec<(String, QueryType)> = if !entries.is_empty() {
        let mut seen = HashSet::new();
        entries
            .into_iter()
            .map(|e| e.name)
            .filter(|name| seen.insert(name.clone()))
            .map(|name| (name, QueryType::Card))
            .collect()
    } else {
        let mut queries = Vec::new();
        if let Some(name) = cli.name.clone() {
            queries.push((name, QueryType::Name));
        }
        if let Some(card_name) = cli.card_name.clone() {
            queries.push((card_name, QueryType::Card));
        }
        queries
    };

    if queries.is_empty() {
        println!("Empty request, not saving...");
    }

    for (query, qtype) in &queries {
        db.upsert(query, qtype)?;

        let card_cli = match qtype {
            QueryType::Card => Cli {
                card_name: Some(query.clone()),
                name: None,
                ..cli.clone()
            },
            QueryType::Name => Cli {
                name: Some(query.clone()),
                card_name: None,
                ..cli.clone()
            },
        };

        match cli.source {
            SourceArg::Archidekt => search_archidekt(&card_cli, &db)?,
            SourceArg::Moxfield => search_moxfield(&card_cli, &db)?,
        }
    }

    if queries.is_empty() {
        match cli.source {
            SourceArg::Archidekt => search_archidekt(&cli, &db)?,
            SourceArg::Moxfield => search_moxfield(&cli, &db)?,
        }
    }

    Ok(())
}

fn search_archidekt(cli: &Cli, db: &Db) -> Result<(), Box<dyn Error>> {
    let formats: Option<Vec<DeckFormat>> = cli.format.as_ref().map(|names| {
        names
            .iter()
            .map(|s| {
                DeckFormat::from_name(s).unwrap_or_else(|| {
                    eprintln!("Unknown format '{s}'. Known: standard, modern, legacy, vintage, commander, historic");
                    exit(1);
                })
            })
            .collect()
    });

    println!(
        "Searching Archidekt for {} (limit={})...",
        cli.card_name
            .as_deref()
            .or(cli.name.as_deref())
            .unwrap_or("any"),
        cli.limit,
    );

    let mut decks: Vec<mtga_tools::share::DeckSummary> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(fmts) = formats {
        eprintln!("Formats: {}", fmts.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "));
        for fmt in fmts {
            if decks.len() as u32 >= cli.limit {
                break;
            }
            eprintln!("  -> {fmt}");
            let remaining = cli.limit.saturating_sub(decks.len() as u32).max(1);
            let query = DeckQuery {
                card_name: cli.card_name.clone(),
                deck_name: cli.name.clone(),
                format: Some(fmt),
                order_by: Some(cli.order.into()),
                limit: Some(remaining),
            };
            for d in ArchidektAPI::find_decks(&query)? {
                if seen.insert(d.id.clone()) {
                    decks.push(d);
                }
            }
        }
    } else {
        let query = DeckQuery {
            card_name: cli.card_name.clone(),
            deck_name: cli.name.clone(),
            format: None,
            order_by: Some(cli.order.into()),
            limit: Some(cli.limit),
        };
        decks = ArchidektAPI::find_decks(&query)?;
    }
    println!("Found {} decks.\n", decks.len());

    let cached = if cli.force {
        dbg!("Forced");
        HashSet::new()
    } else {
        let ids: Vec<&str> = decks.iter().map(|d| d.id.as_str()).collect();
        db.existing_deck_ids(&ids)?
    };

    let mut fetched = 0u32;
    let mut skipped = 0u32;

    let pb = ProgressBar::new(decks.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} - {msg}")
            .unwrap()
            .progress_chars("█▉▊▋▌▍▎▏ "),
    );

    for (i, deck) in decks.iter().enumerate() {
        let id = deck.id.as_str();

        if cached.contains(id) {
            skipped += 1;
            pb.inc(1);
            continue;
        }

        pb.set_message(format!("{}", deck));

        match ArchidektAPI::fetch_deck(id.parse::<i64>()?) {
            Ok(detail) => {
                let count = detail.cards.len() as u32;
                db.insert_deck(&detail)?;
                db.replace_cards(&detail.provider_id, &detail.card_entries())?;
                fetched += 1;
                pb.println(format!(
                    "[{}/{}] {} ... {} cards saved.",
                    i + 1,
                    decks.len(),
                    deck,
                    count
                ));
            }
            Err(e) => {
                pb.println(format!(
                    "[{}/{}] {} ... ERROR: {e}",
                    i + 1,
                    decks.len(),
                    deck
                ));
            }
        }
        pb.inc(1);
    }
    pb.finish_and_clear();

    println!("\nDone. {fetched} fetched, {skipped} skipped (cached).");
    Ok(())
}

fn search_moxfield(cli: &Cli, db: &Db) -> Result<(), Box<dyn Error>> {
    let formats: Option<Vec<MoxfieldFormat>> = cli.format.as_ref().map(|names| {
        names.iter().map(|s| MoxfieldFormat::from_str(s)).collect()
    });

    let card_id = match &cli.card_name {
        Some(name) => MoxfieldAPI::card_name_to_id(name, Some(&wait_with_progress))?,
        None => None,
    };

    println!(
        "Searching Moxfield for {} (limit={})...",
        cli.card_name
            .as_deref()
            .or(cli.name.as_deref())
            .unwrap_or("any"),
        cli.limit,
    );

    let sort_direction = cli
        .sort_direction
        .as_deref()
        .map(SortDirection::from_str)
        .unwrap_or(SortDirection::Descending);

    let sort_type = cli
        .sort_type
        .as_deref()
        .map(SortType::from_str)
        .unwrap_or(SortType::Updated);

    let search_pb = ProgressBar::new_spinner();
    search_pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.green} Searching page {msg}")
            .unwrap(),
    );

    let mut decks: Vec<mtga_tools::share::DeckSummary> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    if let Some(fmts) = formats {
        eprintln!("Formats: {}", fmts.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "));
        for fmt in fmts {
            if decks.len() as u32 >= cli.limit {
                break;
            }
            eprintln!("  -> {fmt}");
            let remaining = cli.limit.saturating_sub(decks.len() as u32).max(1);
            let query = MoxfieldQuery {
                card_id: card_id.clone(),
                deck_name: cli.name.clone(),
                format: Some(fmt),
                sort_type,
                sort_direction,
                limit: Some(remaining),
                ..Default::default()
            };
            let found = MoxfieldAPI::find_decks(
                &query,
                Some(&wait_with_progress),
                Some(&|f, page, total| {
                    let total = total.map(|t| t.to_string()).unwrap_or_else(|| "?".into());
                    search_pb.set_message(format!("{f} {page}/{total}"));
                }),
                Some(db),
            )?;
            for d in found {
                if seen_ids.insert(d.id.clone()) {
                    decks.push(d);
                }
            }
        }
    } else {
        let query = MoxfieldQuery {
            card_id: card_id.clone(),
            deck_name: cli.name.clone(),
            format: None,
            sort_type,
            sort_direction,
            limit: Some(cli.limit),
            ..Default::default()
        };
        decks = MoxfieldAPI::find_decks(
            &query,
            Some(&wait_with_progress),
            Some(&|fmt, page, total| {
                let total = total.map(|t| t.to_string()).unwrap_or_else(|| "?".into());
                search_pb.set_message(format!("{fmt} {page}/{total}"));
            }),
            Some(db),
        )?;
    }
    search_pb.finish_and_clear();
    println!("Found {} decks.\n", decks.len());

    let cached = if cli.force {
        dbg!("Forced");

        HashSet::new()
    } else {
        let ids: Vec<&str> = decks.iter().map(|d| d.id.as_str()).collect();
        db.existing_deck_ids(&ids)?
    };

    let mut fetched = 0u32;
    let mut skipped = 0u32;

    let pb = ProgressBar::new(decks.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} - {msg}")
            .unwrap()
            .progress_chars("█▉▊▋▌▍▎▏ "),
    );

    for (i, deck) in decks.iter().enumerate() {
        let provider_id = deck.id.as_str();

        if cached.contains(provider_id) {
            skipped += 1;
            pb.inc(1);
            continue;
        }

        pb.set_message(format!("{}", deck));

        match MoxfieldAPI::fetch_deck(&deck.id, Some(&wait_with_progress)) {
            Ok(detail) => {
                let count = detail.cards.len() as u32;
                db.insert_deck(&detail)?;
                db.replace_cards(&detail.provider_id, &detail.card_entries())?;
                fetched += 1;
                pb.println(format!(
                    "[{}/{}] {} ... {} cards saved.",
                    i + 1,
                    decks.len(),
                    deck,
                    count
                ));
            }
            Err(e) => {
                pb.println(format!(
                    "[{}/{}] {} ... ERROR: {e}",
                    i + 1,
                    decks.len(),
                    deck
                ));
            }
        }
        pb.inc(1);
    }
    pb.finish_and_clear();

    println!("\nDone. {fetched} fetched, {skipped} skipped (cached).");
    Ok(())
}
