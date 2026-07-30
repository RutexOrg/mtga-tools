use std::time::Duration;

use indicatif::{ProgressBar, ProgressStyle};
use rand::prelude::IteratorRandom;

use mtga_tools::api::moxfield::{MoxfieldAPI, MoxfieldFormat, MoxfieldQuery};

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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Searching decks...");

    let query = MoxfieldQuery {
        limit: Some(100),
        card_id: MoxfieldAPI::card_name_to_id("Cultivate", None)?.or(None),
        format: Some(MoxfieldFormat::Historic),
        ..Default::default()
    };

    let decks = MoxfieldAPI::find_decks(&query, Some(&wait_with_progress), None, None)?;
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
    println!("Link: https://moxfield.com/decks/{}", preview.id);

    let detail = MoxfieldAPI::fetch_deck(&preview.id, Some(&wait_with_progress))?;

    println!();
    println!("====================");
    println!("DECK: {}", detail.name);
    println!("====================");

    println!();
    println!("Cards:");
    for card in &detail.cards {
        // println!("{}x {}", card.quantity, card.name);
        // println!("{:?}", card);
    }

    println!();
    println!("====================");
    println!("RAW DECK STRUCT");
    println!("====================");
    // println!("{:#?}", detail);

    // println!("{}", "=".repeat(10));
    // dbg!(MoxfieldAPI::card_name_to_id("Cultivate", None)?);

    Ok(())
}
