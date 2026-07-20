use rand::prelude::IteratorRandom;

use mtga_tools::moxfield::{MoxfieldAPI, MoxfieldQuery};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Searching decks...");

    let query = MoxfieldQuery {
        limit: Some(100),
        card_id: MoxfieldAPI::card_name_to_id("Cultivate")?.into(),
        ..Default::default()
    };

    let decks = MoxfieldAPI::find_decks(&query)?;
    println!("Found {} decks", decks.len());

    let preview = decks
        .iter()
        .choose(&mut rand::rng())
        .expect("Empty decks");

    println!();
    println!("====================");
    println!("Selected deck");
    println!("====================");
    println!("{}", preview);

    println!();
    println!("Downloading deck...");

    let detail = MoxfieldAPI::fetch_deck(&preview.public_id)?;

    println!();
    println!("====================");
    println!("DECK: {}", detail.name);
    println!("====================");

    println!();
    println!("Cards:");
    for card in &detail.cards {
        // println!("{}x {}", card.quantity, card.name);
        println!("{:?}", card);
    }

    Ok(())
}
