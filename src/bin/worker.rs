use mtga_tools::arena_legal::{ArenaFormat, ArenaLegal};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let refresh = args.iter().any(|a| a == "--refresh");

    println!("Loading Scryfall data...");
    let engine = match ArenaLegal::load(refresh) {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Failed to load: {err}");
            std::process::exit(1);
        }
    };

    // ── Test 1: Alchemy deck with Ornate Imitations ──────────────────────────
    println!("\n========================================");
    println!("  Test 1: Alchemy Deck with Ornate Imitations");
    println!("========================================\n");

    let alchemy_deck: Vec<(String, u32)> = vec![
        // Alchemy digital-only cards
        ("Ornate Imitations".into(), 3),
        ("Oracle of the Alpha".into(), 2),
        ("Limitless Rekindling".into(), 2),
        // Rebalanced Alchemy cards (A- prefix internally)
        ("Dazzling Flameweaver".into(), 3),
        ("Sanguine Soothsayer".into(), 2),
        ("Polterheist".into(), 2),
        // Standard-legal base cards
        ("Forest".into(), 4),
        ("Island".into(), 4),
        ("Mountain".into(), 4),
        ("Steam Vents".into(), 4),
        ("Breeding Pool".into(), 4),
        ("Stomping Ground".into(), 4),
        ("Opt".into(), 4),
        ("Consider".into(), 4),
    ];

    for format in ArenaFormat::all() {
        let result = engine.check_deck(&alchemy_deck, *format);
        println!("{result}");
    }

    // ── Test 2: Mix of Alchemy + paper cards — check each format ────────────
    println!("\n========================================");
    println!("  Test 2: Individual Alchemy Card Checks");
    println!("========================================\n");

    let alchemy_cards = [
        "Ornate Imitations",
        "Oracle of the Alpha",
        "Limitless Rekindling",
        "Dazzling Flameweaver",
        "Sanguine Soothsayer",
        "Polterheist",
        "Indris, the Hydrostatic Surge",
        "Sliver Weftwinder",
        "The Grand Goatnapper",
        "Putrid Hexhag",
        "Darkstar Banisher",
        "Charged Conjuration",
        "Tempest Trapper",
        // Paper cards for comparison
        "Lightning Bolt",
        "Counterspell",
        "Llanowar Elves",
    ];

    println!("{:<30} {:<12} {:<12} {:<12} {:<12} {:<12}",
        "Card", "Standard", "Alchemy", "Historic", "Pioneer", "Timeless");
    println!("{}", "-".repeat(90));

    for name in &alchemy_cards {
        let mut row = format!("{name:<30}");
        for format in &[ArenaFormat::Standard, ArenaFormat::Alchemy, ArenaFormat::Historic, ArenaFormat::Pioneer, ArenaFormat::Timeless] {
            let check = engine.check_card(name, *format);
            let status = match check.legality {
                mtga_tools::arena_legal::LegalityStatus::Legal => "Legal",
                mtga_tools::arena_legal::LegalityStatus::Banned => "BANNED",
                mtga_tools::arena_legal::LegalityStatus::NotLegal => "---",
                mtga_tools::arena_legal::LegalityStatus::NotFound => "??",
                mtga_tools::arena_legal::LegalityStatus::Restricted => "Restricted",
            };
            row.push_str(&format!(" {status:<12}"));
        }
        println!("{row}");
    }

    // ── Test 3: Invalid deck — mixing incompatible cards ─────────────────────
    println!("\n========================================");
    println!("  Test 3: Invalid Deck (too many issues)");
    println!("========================================\n");

    let invalid_deck: Vec<(String, u32)> = vec![
        ("Ornate Imitations".into(), 4),       // Alchemy only
        ("Oracle of the Alpha".into(), 4),     // Alchemy only
        ("Limitless Rekindling".into(), 4),    // Alchemy only
        ("Black Lotus".into(), 1),             // Not on Arena
        ("Chaos Orb".into(), 1),              // Not on Arena
        ("Some Fake Card".into(), 1),          // Doesn't exist
    ];

    let result = engine.check_deck(&invalid_deck, ArenaFormat::Standard);
    println!("{result}");
}
