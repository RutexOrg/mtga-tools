use clap::{ValueEnum, Parser};

use mtga_tools::archidekt::{ArchidektAPI, DeckFormat, DeckQuery, OrderBy};
use mtga_tools::db::Db;

#[derive(Parser)]
#[command(name = "search", about = "Search Archidekt for decks containing a card")]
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let db = Db::open(&cli.db)?;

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
        "Searching for {} (limit={})...",
        cli.card_name.as_deref().or(cli.name.as_deref()).unwrap_or("any"),
        cli.limit,
    );

    let decks = ArchidektAPI::find_decks(&query)?;
    println!("Found {} decks.\n", decks.len());

    let cached = if cli.force {
        std::collections::HashSet::new()
    } else {
        let ids: Vec<i64> = decks.iter().filter_map(|d| d.id.parse::<i64>().ok()).collect();
        db.existing_deck_ids(&ids)?
    };

    let mut fetched = 0u32;
    let mut skipped = 0u32;

    for (i, deck) in decks.iter().enumerate() {
        let Some(id) = deck.id.parse::<i64>().ok() else {
            eprintln!("[{}] skipping non-integer id: {}", i + 1, deck.id);
            continue;
        };

        if cached.contains(&id) {
            skipped += 1;
            continue;
        }

        print!("[{}/{}] {} ...", i + 1, decks.len(), deck);

        match ArchidektAPI::fetch_deck(id) {
            Ok(detail) => {
                let count = detail.cards.len() as u32;
                db.upsert_deck(&detail)?;
                db.replace_cards(id, &detail.card_entries())?;
                fetched += 1;
                println!(" {count} cards saved.");
            }
            Err(e) => {
                println!(" ERROR: {e}");
            }
        }
    }

    println!("\nDone. {fetched} fetched, {skipped} skipped (cached).");
    Ok(())
}
