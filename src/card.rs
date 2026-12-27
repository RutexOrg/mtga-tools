use std::error::Error;
use std::fmt::{self, Display, Formatter};

use serde::Deserialize;
use serde_json::{Error as JsonError, from_str};
use unicode_normalization::UnicodeNormalization;

use crate::arena_legal::normalize_name as normalize_arena_name;
use crate::arena_text::DeckEntry;
use crate::share::DeckCard;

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
    pub rarity: String,
}

impl CardEntry {
    pub fn new(
        name: impl Into<String>,
        set: impl Into<String>,
        cn: impl Into<String>,
        count: u32,
    ) -> Self {
        Self {
            name: name.into(),
            set: set.into(),
            cn: cn.into(),
            count,
            rarity: String::new(),
        }
    }

    pub fn with_rarity(mut self, rarity: impl Into<String>) -> Self {
        self.rarity = rarity.into();
        self
    }

    /// Key for deduplication: (set, cn).
    pub fn key(&self) -> (&str, &str) {
        (&self.set, &self.cn)
    }

    /// Normalized name key for name-based lookups.
    pub fn name_key(&self) -> String {
        normalize_arena_name(&self.name)
    }

    /// Parse a collection JSON string into a list of CardEntry.
    pub fn from_collection_json(json: &str) -> Result<Vec<Self>, JsonError> {
        let raw: Vec<CollectionRaw> = from_str(json)?;
        Ok(raw.into_iter().map(CardEntry::from).collect())
    }
}

impl Display for CardEntry {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} ({}) {}", self.count, self.name, self.set, self.cn)
    }
}

/// Normalize a card name for collection-matching purposes.
///
/// Strips A- prefix, parenthetical suffixes, fancy unicode, diacritics,
/// and keeps only alphanumeric/space/apostrophe/hyphen.
pub fn normalize_name(raw: &str) -> String {
    let mut name = raw.trim().to_lowercase();

    if name.starts_with("a-") {
        name = name[2..].trim().to_string();
    }

    if let Some(pos) = name.rfind('(') {
        if name.ends_with(')') {
            name = name[..pos].trim().to_string();
        }
    }

    name = name.replace('\u{00e6}', "ae");
    name = name.replace('\u{2019}', "'");
    name = name.replace('`', "'");
    name = name.replace('\u{2014}', "-");
    name = name.replace('\u{2013}', "-");

    let stripped: String = name
        .nfd()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect();
    name = stripped;

    let cleaned: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ' ' || *c == '\'' || *c == '-')
        .collect();

    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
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

/// Basic lands are provided by Arena and never require wildcards to craft.
pub fn is_basic_land_name(name: &str) -> bool {
    matches!(
        normalize_name(name).as_str(),
        "plains"
            | "island"
            | "swamp"
            | "mountain"
            | "forest"
            | "wastes"
            | "snow-covered plains"
            | "snow-covered island"
            | "snow-covered swamp"
            | "snow-covered mountain"
            | "snow-covered forest"
    )
}

// ── Conversions ─────────────────────────────────────────────────────────────

impl From<&DeckCard> for CardEntry {
    fn from(dc: &DeckCard) -> Self {
        Self {
            name: dc.name.clone(),
            set: dc.set.to_uppercase(),
            cn: clean_collector_number(&dc.cn),
            count: dc.quantity,
            rarity: dc.rarity.clone(),
        }
    }
}

/// Serde helper for the MTGA collection JSON format.
#[derive(Debug, Deserialize)]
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
            rarity: String::new(),
        }
    }
}

/// Error when a `DeckEntry` is missing required fields for `CardEntry`.
#[derive(Debug, Clone)]
pub struct MissingFieldError {
    pub field: &'static str,
    pub name: String,
}

impl Display for MissingFieldError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "card '{}' is missing {}", self.name, self.field)
    }
}

impl Error for MissingFieldError {}

impl TryFrom<DeckEntry> for CardEntry {
    type Error = MissingFieldError;

    fn try_from(e: DeckEntry) -> Result<Self, Self::Error> {
        let set = e.set.ok_or_else(|| MissingFieldError {
            field: "set",
            name: e.name.clone(),
        })?;
        let cn = e.collector_number.unwrap_or_default();
        Ok(Self {
            name: e.name,
            set,
            cn,
            count: e.count,
            rarity: String::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_land_names_are_recognized() {
        assert!(is_basic_land_name("Island"));
        assert!(is_basic_land_name("Snow-Covered Forest"));
        assert!(is_basic_land_name("Wastes"));
        assert!(!is_basic_land_name("Island Sanctuary"));
        assert!(!is_basic_land_name("Sol Ring"));
    }
}
