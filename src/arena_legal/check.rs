use serde_json::from_str;
use unicode_normalization::UnicodeNormalization;
use ureq::Agent;
use urlencoding::encode;

use super::scryfall::ScryfallCardEntry;
use super::{
    ArenaFormat, ArenaLegal, CardCheck, CardIssue, DeckCheckResult, LegalityStatus, Validity,
};

// ── Name Normalization ───────────────────────────────────────────────────────

pub fn normalize_name(name: &str) -> String {
    name.nfkc()
        .collect::<String>()
        .to_lowercase()
        .trim()
        .to_string()
}

// ── Card Lookup ──────────────────────────────────────────────────────────────

enum LookupResult<'a> {
    Cached(&'a ScryfallCardEntry),
    Api(ScryfallCardEntry),
}

impl<'a> LookupResult<'a> {
    fn card(&self) -> &ScryfallCardEntry {
        match self {
            Self::Cached(c) => c,
            Self::Api(c) => c,
        }
    }
}

fn lookup_card<'a>(engine: &'a ArenaLegal, name: &str) -> Option<LookupResult<'a>> {
    let normalized = normalize_name(name);

    // Try exact normalized match
    if let Some(card) = engine.lookup(&normalized) {
        // If the cached card is a token/paper-only with no Arena legality, try API
        if is_usable(card) {
            return Some(LookupResult::Cached(card));
        }
    }

    // Try stripping A- prefix (in case the input already has it)
    if let Some(stripped) = normalized.strip_prefix("a-") {
        if let Some(card) = engine.lookup(stripped) {
            if is_usable(card) {
                return Some(LookupResult::Cached(card));
            }
        }
    }

    // Try adding A- prefix (in case the canonical name has it but input doesn't)
    let with_prefix = format!("a-{normalized}");
    if let Some(card) = engine.lookup(&with_prefix) {
        if is_usable(card) {
            return Some(LookupResult::Cached(card));
        }
    }

    // Fallback: try the Scryfall API for cards not in the index
    if let Some(card) = fetch_card_from_api(&normalized) {
        return Some(LookupResult::Api(card));
    }

    None
}

/// Check if a card entry is usable (not a paper-only token, has real Arena data)
fn is_usable(card: &ScryfallCardEntry) -> bool {
    // Token/attraction/scheme cards are not usable for deck checking
    if card.type_line.contains("Token")
        || card.type_line.contains("Attraction")
        || card.type_line.contains("Scheme")
        || card.type_line.contains("Vanguard")
    {
        return false;
    }
    // Card must have games or some Arena legality
    card.games.iter().any(|g| g == "arena") || card.legalities.values().any(|v| v == "legal")
}

fn fetch_card_from_api(name: &str) -> Option<ScryfallCardEntry> {
    let url = format!(
        "https://api.scryfall.com/cards/named?exact={}",
        encode(name)
    );
    let agent = Agent::new_with_defaults();
    let body = agent
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .ok()?
        .body_mut()
        .read_to_string()
        .ok()?;
    from_str::<ScryfallCardEntry>(&body).ok()
}

pub(crate) fn is_available_on_arena(card: &ScryfallCardEntry) -> bool {
    if card.games.iter().any(|g| g == "arena") {
        return true;
    }
    // Fallback: check if any Arena format has non-not_legal status
    for key in ArenaFormat::all() {
        if let Some(status) = card.legalities.get(key.scryfall_key()) {
            if status != "not_legal" {
                return true;
            }
        }
    }
    false
}

pub(crate) fn get_legality(card: &ScryfallCardEntry, format: ArenaFormat) -> LegalityStatus {
    let key = format.scryfall_key();
    match card.legalities.get(key) {
        Some(status) => match status.as_str() {
            "legal" => LegalityStatus::Legal,
            "not_legal" => LegalityStatus::NotLegal,
            "restricted" => LegalityStatus::Restricted,
            "banned" => LegalityStatus::Banned,
            _ => LegalityStatus::NotLegal,
        },
        None => LegalityStatus::NotLegal,
    }
}

// ── Single Card Check ────────────────────────────────────────────────────────

pub fn check_single_card(
    engine: &ArenaLegal,
    name: &str,
    count: u32,
    format: ArenaFormat,
) -> CardCheck {
    match lookup_card(engine, name) {
        Some(result) => {
            let card = result.card();
            let available = is_available_on_arena(card);
            let legality = get_legality(card, format);
            CardCheck {
                name: name.to_string(),
                count,
                available_on_arena: available,
                legality,
            }
        }
        None => CardCheck {
            name: name.to_string(),
            count,
            available_on_arena: false,
            legality: LegalityStatus::NotFound,
        },
    }
}

// ── Multi-Format Card Check (single lookup, all formats) ─────────────────────

pub fn check_card_all_formats(
    engine: &ArenaLegal,
    name: &str,
    count: u32,
    formats: &[ArenaFormat],
) -> Vec<CardCheck> {
    match lookup_card(engine, name) {
        Some(result) => {
            let card = result.card();
            let available = is_available_on_arena(card);
            formats
                .iter()
                .map(|fmt| {
                    let legality = get_legality(card, *fmt);
                    CardCheck {
                        name: name.to_string(),
                        count,
                        available_on_arena: available,
                        legality,
                    }
                })
                .collect()
        }
        None => formats
            .iter()
            .map(|_| CardCheck {
                name: name.to_string(),
                count,
                available_on_arena: false,
                legality: LegalityStatus::NotFound,
            })
            .collect(),
    }
}

// ── Deck Check ───────────────────────────────────────────────────────────────

pub fn check_deck(
    engine: &ArenaLegal,
    cards: &[(String, u32)],
    format: ArenaFormat,
) -> DeckCheckResult {
    let mut card_checks = Vec::new();
    let mut issues = Vec::new();
    let mut total_cards = 0u32;
    let mut checked_cards = 0u32;

    for (name, count) in cards {
        total_cards += count;
        checked_cards += 1;

        let check = check_single_card(engine, name, *count, format);

        // Classify issues
        match &check.legality {
            LegalityStatus::NotFound => {
                issues.push(CardIssue::NotOnArena {
                    name: name.clone(),
                    count: *count,
                });
            }
            LegalityStatus::Banned => {
                issues.push(CardIssue::Banned {
                    name: name.clone(),
                    count: *count,
                });
            }
            LegalityStatus::NotLegal if !check.available_on_arena => {
                issues.push(CardIssue::NotOnArena {
                    name: name.clone(),
                    count: *count,
                });
            }
            LegalityStatus::NotLegal => {
                issues.push(CardIssue::NotLegal {
                    name: name.clone(),
                    count: *count,
                });
            }
            _ => {}
        }

        card_checks.push(check);
    }

    let validity = match issues.len() {
        0 => Validity::FullyLegal,
        1..=4 => Validity::MostlyLegal { warnings: issues },
        _ => Validity::Invalid { issues },
    };

    DeckCheckResult {
        format,
        total_cards,
        checked_cards,
        validity,
        card_checks,
    }
}
