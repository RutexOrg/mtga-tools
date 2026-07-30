use std::error::Error;
use std::time::Duration;

use clap::{ValueEnum, Parser};
use indicatif::{ProgressBar, ProgressStyle};

use mtga_tools::db::{Db, QueryType};
use mtga_tools::api::archidekt::{ArchidektAPI, DeckFormat, DeckQuery, OrderBy};
use mtga_tools::api::moxfield::{MoxfieldAPI, MoxfieldFormat, MoxfieldQuery, SortDirection, SortType};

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
        std::thread::sleep(Duration::from_secs(1));
        pb.inc(1);
    }
    pb.finish_and_clear();
}

#[derive(Parser)]
#[command(name = "search", about = "Search for decks on Archidekt or Moxfield")]
struct Cli {
    #[arg(long)]
    card_name: Option<String>,

    #[arg(long, short = 'n')]
    name: Option<String>,

    #[arg(short, long, default_value_t = 50)]
    limit: u32,

    #[arg(long, help = "Deck format: standard, modern, legacy, vintage, commander, historic")]
    format: Option<String>,

    #[arg(short, long, value_enum, default_value_t = OrderByArg::CreatedAt)]
    order: OrderByArg,

    #[arg(short, long)]
    force: bool,

    #[arg(long, default_value = "mtga.db")]
    db: String,

    #[arg(long, help = "Sort direction: asc or desc (Moxfield only)")]
    sort_direction: Option<String>,

    #[arg(long, help = "Sort type: colors, format, deckBracket, updated, created, views, likes, comments (Moxfield only)")]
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

    if let Some(t) = cli.name.as_deref()
        .map(|name| (name.to_string(), QueryType::Name))
        .or_else(|| cli.card_name.as_deref().map(|card_name| (card_name.to_string(), QueryType::Card))) 
    {
        db.upsert(&t.0, &t.1)?;
    } else {
        println!("Empty request, not saving...");
    }


    match cli.source {
        SourceArg::Archidekt => search_archidekt(&cli, &db),
        SourceArg::Moxfield => search_moxfield(&cli, &db),
    }
}

fn search_archidekt(cli: &Cli, db: &Db) -> Result<(), Box<dyn Error>> {
    let format = cli
        .format
        .as_deref()
        .map(|s| DeckFormat::from_name(s).unwrap_or_else(|| {
            eprintln!("Unknown format '{s}'. Known: standard, modern, legacy, vintage, commander, historic");
            std::process::exit(1);
        }));

    let query = DeckQuery {
        card_name: cli.card_name.clone(),
        deck_name: cli.name.clone(),
        format,
        order_by: Some(cli.order.into()),
        limit: Some(cli.limit),
    };

    println!(
        "Searching Archidekt for {} (limit={})...",
        cli.card_name.as_deref().or(cli.name.as_deref()).unwrap_or("any"),
        cli.limit,
    );

    let decks = ArchidektAPI::find_decks(&query)?;
    println!("Found {} decks.\n", decks.len());

    let cached = if cli.force {
        dbg!("Forced");
        std::collections::HashSet::new()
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
                pb.println(format!("[{}/{}] {} ... {} cards saved.", i + 1, decks.len(), deck, count));
            }
            Err(e) => {
                pb.println(format!("[{}/{}] {} ... ERROR: {e}", i + 1, decks.len(), deck));
            }
        }
        pb.inc(1);
    }
    pb.finish_and_clear();

    println!("\nDone. {fetched} fetched, {skipped} skipped (cached).");
    Ok(())
}

fn search_moxfield(cli: &Cli, db: &Db) -> Result<(), Box<dyn Error>> {
    let format = cli.format.as_deref().map(MoxfieldFormat::from_str);

    let card_id = match &cli.card_name {
        Some(name) => MoxfieldAPI::card_name_to_id(name, Some(&wait_with_progress))?,
        None => None,
    };

    println!(
        "Searching Moxfield for {} (limit={})...",
        cli.card_name.as_deref().or(cli.name.as_deref()).unwrap_or("any"),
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

    let query = MoxfieldQuery {
        card_id,
        deck_name: cli.name.clone(),
        format,
        sort_type,
        sort_direction,
        limit: Some(cli.limit),
        ..Default::default()
    };

    let search_pb = ProgressBar::new_spinner();
    search_pb.set_style(
        ProgressStyle::default_spinner()
            .template("{spinner:.green} Searching page {msg}")
            .unwrap(),
    );
    let decks = MoxfieldAPI::find_decks(
        &query,
        Some(&wait_with_progress),
        Some(&|page, total| search_pb.set_message(format!("{page}/{total}"))),
        Some(db),
    )?;
    search_pb.finish_and_clear();
    println!("Found {} decks.\n", decks.len());

    let cached = if cli.force {
        dbg!("Forced");

        std::collections::HashSet::new()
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
                pb.println(format!("[{}/{}] {} ... {} cards saved.", i + 1, decks.len(), deck, count));
            }
            Err(e) => {
                pb.println(format!("[{}/{}] {} ... ERROR: {e}", i + 1, decks.len(), deck));
            }
        }
        pb.inc(1);
    }
    pb.finish_and_clear();

    println!("\nDone. {fetched} fetched, {skipped} skipped (cached).");
    Ok(())
}