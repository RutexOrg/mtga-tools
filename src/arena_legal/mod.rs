mod check;
mod scryfall;

pub use check::normalize_name;

use std::collections::HashMap;
use std::error::Error;
use std::fmt::{self, Display, Formatter};

use check::{check_card_all_formats, check_deck, check_single_card};
use scryfall::{ScryfallCardEntry, load_oracle_cards};

// ── Formats ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display)]
#[strum(serialize_all = "PascalCase")]
pub enum ArenaFormat {
    Standard,
    Alchemy,
    Historic,
    Pioneer,
    Timeless,
    Brawl,
    #[strum(serialize = "Standard Brawl")]
    StandardBrawl,
}

impl ArenaFormat {
    pub fn scryfall_key(&self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Alchemy => "alchemy",
            Self::Historic => "historic",
            Self::Pioneer => "pioneer",
            Self::Timeless => "timeless",
            Self::Brawl => "brawl",
            Self::StandardBrawl => "standardbrawl",
        }
    }

    pub fn all() -> &'static [ArenaFormat] {
        &[
            Self::Standard,
            Self::Alchemy,
            Self::Historic,
            Self::Pioneer,
            Self::Timeless,
            Self::Brawl,
            Self::StandardBrawl,
        ]
    }
}

// ── Legality Status ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, strum::Display)]
pub enum LegalityStatus {
    Legal,
    #[strum(serialize = "Not Legal")]
    NotLegal,
    Restricted,
    Banned,
    #[strum(serialize = "Not Found")]
    NotFound,
}

// ── Card Check ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CardCheck {
    pub name: String,
    pub count: u32,
    pub available_on_arena: bool,
    pub legality: LegalityStatus,
}

impl Display for CardCheck {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} x{} — {}{}",
            self.name,
            self.count,
            self.legality,
            if self.available_on_arena {
                ""
            } else {
                " (not on Arena)"
            }
        )
    }
}

// ── Card Issue ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum CardIssue {
    NotOnArena { name: String, count: u32 },
    Banned { name: String, count: u32 },
    NotLegal { name: String, count: u32 },
}

impl Display for CardIssue {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOnArena { name, count } => {
                write!(f, "{name} x{count} — not available on Arena")
            }
            Self::Banned { name, count } => {
                write!(f, "{name} x{count} — banned in this format")
            }
            Self::NotLegal { name, count } => {
                write!(f, "{name} x{count} — not legal in this format")
            }
        }
    }
}

// ── Validity ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub enum Validity {
    FullyLegal,
    MostlyLegal { warnings: Vec<CardIssue> },
    Invalid { issues: Vec<CardIssue> },
}

impl Validity {
    pub fn is_legal(&self) -> bool {
        !matches!(self, Self::Invalid { .. })
    }

    pub fn issues(&self) -> &[CardIssue] {
        match self {
            Self::FullyLegal => &[],
            Self::MostlyLegal { warnings } => warnings,
            Self::Invalid { issues } => issues,
        }
    }
}

impl Display for Validity {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::FullyLegal => write!(f, "Fully Legal"),
            Self::MostlyLegal { warnings } => {
                write!(f, "Mostly Legal ({} warning(s))", warnings.len())
            }
            Self::Invalid { issues } => {
                write!(f, "Invalid ({} issue(s))", issues.len())
            }
        }
    }
}

// ── Deck Check Result ────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct DeckCheckResult {
    pub format: ArenaFormat,
    pub total_cards: u32,
    pub checked_cards: u32,
    pub validity: Validity,
    pub card_checks: Vec<CardCheck>,
}

impl Display for DeckCheckResult {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        writeln!(f, "Arena legality check: {}", self.format)?;
        writeln!(
            f,
            "Cards: {} total, {} checked",
            self.total_cards, self.checked_cards
        )?;
        writeln!(f, "Result: {}", self.validity)?;

        let issues: Vec<&CardIssue> = match &self.validity {
            Validity::FullyLegal => vec![],
            Validity::MostlyLegal { warnings } => warnings.iter().collect(),
            Validity::Invalid { issues } => issues.iter().collect(),
        };

        if !issues.is_empty() {
            writeln!(f, "\nIssues:")?;
            for issue in &issues {
                writeln!(f, "  • {issue}")?;
            }
        }

        Ok(())
    }
}

// ── Arena Legal Engine ───────────────────────────────────────────────────────

pub struct ArenaLegal {
    cards: HashMap<String, ScryfallCardEntry>,
}

impl ArenaLegal {
    /// Load card data from cache or download fresh from Scryfall.
    /// Pass `refresh = true` to force re-download.
    pub fn load(refresh: bool) -> Result<Self, Box<dyn Error>> {
        let cards = load_oracle_cards(refresh)?;
        Ok(Self { cards })
    }

    /// Check a deck against an Arena format.
    /// `cards`: list of (card_name, count)
    pub fn check_deck(&self, cards: &[(String, u32)], format: ArenaFormat) -> DeckCheckResult {
        check_deck(self, cards, format)
    }

    /// Check a single card's legality in a given format.
    pub fn check_card(&self, name: &str, format: ArenaFormat) -> CardCheck {
        check_single_card(self, name, 1, format)
    }

    /// Check a card's legality across multiple formats with a single name lookup.
    pub fn check_card_all_formats(
        &self,
        name: &str,
        count: u32,
        formats: &[ArenaFormat],
    ) -> Vec<CardCheck> {
        check_card_all_formats(self, name, count, formats)
    }

    /// Look up a card by name (normalized). Returns None if not found.
    pub fn lookup(&self, name: &str) -> Option<&ScryfallCardEntry> {
        let normalized = normalize_name(name);
        self.cards.get(&normalized)
    }
}
