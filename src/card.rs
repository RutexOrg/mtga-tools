use std::fmt;

use crate::archidekt::DeckCard;

/// Unified card representation — the single internal type across the project.
///
/// Every card in a deck has these four fields. This replaces `DeckCardRow`,
/// `CollectionCard`, and intermediate tuple representations.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CardEntry {
    pub name: String,
    pub set: String,
    pub cn: String,
    pub count: u32,
}

impl CardEntry {
    pub fn new(name: impl Into<String>, set: impl Into<String>, cn: impl Into<String>, count: u32) -> Self {
        Self {
            name: name.into(),
            set: set.into(),
            cn: cn.into(),
            count,
        }
    }

    /// Key for deduplication: (set, cn).
    pub fn key(&self) -> (&str, &str) {
        (&self.set, &self.cn)
    }

    /// Normalized name key for name-based lookups.
    pub fn name_key(&self) -> String {
        crate::arena_legal::normalize_name(&self.name)
    }

    /// Parse a collection JSON string into a list of CardEntry.
    pub fn from_collection_json(json: &str) -> Result<Vec<Self>, serde_json::Error> {
        let raw: Vec<CollectionRaw> = serde_json::from_str(json)?;
        Ok(raw.into_iter().map(CardEntry::from).collect())
    }
}

impl fmt::Display for CardEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ({}) {}", self.count, self.name, self.set, self.cn)
    }
}

/// Normalize a collector number to digits-only for matching with Arena collections.
///
/// Handles:
/// - `"201★"` → `"201"`
/// - `"10E-270"` → `"270"` (Scryfall dash format: take part after last dash)
/// - `"SOK-144"` → `"144"`
/// - `"152p"`, `"100s"`, `"1012a"` → strip trailing variant suffix
/// - `"C18-222"` → `"222"`
pub fn clean_collector_number(raw: &str) -> String {
    let base = match raw.rfind('-') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    };
    let base = base.replace('★', "");
    let base = base.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    base.chars().filter(|c| c.is_ascii_digit()).collect()
}

// ── Conversions ─────────────────────────────────────────────────────────────

impl From<&DeckCard> for CardEntry {
    fn from(dc: &DeckCard) -> Self {
        Self {
            name: dc.card.oracle_card.name.clone(),
            set: dc.card.edition.code.to_uppercase(),
            cn: clean_collector_number(&dc.card.collector_number),
            count: dc.quantity.max(0) as u32,
        }
    }
}

/// Serde helper for the MTGA collection JSON format.
#[derive(Debug, serde::Deserialize)]
struct CollectionRaw {
    #[serde(rename = "card_id")]
    _card_id: u32,
    cn: String,
    count: u32,
    name: String,
    set: String,
}

impl From<CollectionRaw> for CardEntry {
    fn from(c: CollectionRaw) -> Self {
        Self {
            name: c.name,
            set: c.set,
            cn: c.cn,
            count: c.count,
        }
    }
}

/// Error when a `DeckEntry` is missing required fields for `CardEntry`.
#[derive(Debug, Clone)]
pub struct MissingFieldError {
    pub field: &'static str,
    pub name: String,
}

impl fmt::Display for MissingFieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "card '{}' is missing {}", self.name, self.field)
    }
}

impl std::error::Error for MissingFieldError {}

impl TryFrom<crate::arena_text::DeckEntry> for CardEntry {
    type Error = MissingFieldError;

    fn try_from(e: crate::arena_text::DeckEntry) -> Result<Self, Self::Error> {
        let set = e.set.ok_or_else(|| MissingFieldError { field: "set", name: e.name.clone() })?;
        let cn = e.collector_number.unwrap_or_default();
        Ok(Self {
            name: e.name,
            set,
            cn,
            count: e.count,
        })
    }
}
