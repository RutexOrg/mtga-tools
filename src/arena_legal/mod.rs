mod check;
mod scryfall;

pub use check::normalize_name;

use std::collections::HashMap;
use std::fmt;

// ── Formats ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArenaFormat {
    Standard,
    Alchemy,
    Historic,
    Pioneer,
    Timeless,
    Brawl,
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

impl fmt::Display for ArenaFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => write!(f, "Standard"),
            Self::Alchemy => write!(f, "Alchemy"),
            Self::Historic => write!(f, "Historic"),
            Self::Pioneer => write!(f, "Pioneer"),
            Self::Timeless => write!(f, "Timeless"),
            Self::Brawl => write!(f, "Brawl"),
            Self::StandardBrawl => write!(f, "Standard Brawl"),
        }
    }
}

// ── Legality Status ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegalityStatus {
    Legal,
    NotLegal,
    Restricted,
    Banned,
    NotFound,
}

impl fmt::Display for LegalityStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Legal => write!(f, "Legal"),
            Self::NotLegal => write!(f, "Not Legal"),
            Self::Restricted => write!(f, "Restricted"),
            Self::Banned => write!(f, "Banned"),
            Self::NotFound => write!(f, "Not Found"),
        }
    }
}

// ── Card Check ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct CardCheck {
    pub name: String,
    pub count: u32,
    pub available_on_arena: bool,
    pub legality: LegalityStatus,
}

impl fmt::Display for CardCheck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

impl fmt::Display for CardIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

impl fmt::Display for Validity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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

impl fmt::Display for DeckCheckResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
    cards: HashMap<String, scryfall::ScryfallCardEntry>,
}

impl ArenaLegal {
    /// Load card data from cache or download fresh from Scryfall.
    /// Pass `refresh = true` to force re-download.
    pub fn load(refresh: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let cards = scryfall::load_oracle_cards(refresh)?;
        Ok(Self { cards })
    }

    /// Check a deck against an Arena format.
    /// `cards`: list of (card_name, count)
    pub fn check_deck(&self, cards: &[(String, u32)], format: ArenaFormat) -> DeckCheckResult {
        check::check_deck(self, cards, format)
    }

    /// Check a single card's legality in a given format.
    pub fn check_card(&self, name: &str, format: ArenaFormat) -> CardCheck {
        check::check_single_card(self, name, 1, format)
    }

    /// Look up a card by name (normalized). Returns None if not found.
    pub fn lookup(&self, name: &str) -> Option<&scryfall::ScryfallCardEntry> {
        let normalized = check::normalize_name(name);
        self.cards.get(&normalized)
    }
}
