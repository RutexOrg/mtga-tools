use clap::Parser;

use mtga_tools::archidekt::ArchidektAPI;
use mtga_tools::db::Db;

#[derive(Parser)]
#[command(name = "fetch", about = "Fetch a single deck from Archidekt by ID")]
struct Cli {
    deck_id: i64,

    #[arg(short, long)]
    force: bool,

    #[arg(long, default_value = "mtga.db")]
    db: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let db = Db::open(&cli.db)?;

    if !cli.force && db.deck_exists(cli.deck_id)? {
        let count = db.deck_card_count(cli.deck_id)?;
        println!(
            "Deck {} already cached with {count} cards. Use --force to re-fetch.",
            cli.deck_id,
        );
        return Ok(());
    }

    let deck = ArchidektAPI::fetch_deck(cli.deck_id)?;
    println!("{deck}");

    db.upsert_deck(&deck)?;
    db.replace_cards(cli.deck_id, &deck.card_entries())?;

    println!("Saved to database with {} cards.", deck.cards.len());
    Ok(())
}
