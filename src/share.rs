use std::fmt::{self, Display, Formatter};

use serde::{Deserialize, Serialize};

use crate::card::CardEntry;

#[derive(Debug, Clone, strum::Display)]
#[strum(serialize_all = "PascalCase")]
pub enum DeckSource {
    Arch,
    Moxfield,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckSummary {
    pub id: String,
    pub name: String,
    pub format: String,
    pub size: u32,
    pub view_count: u32,
    pub owner: String,
    pub created_at: String,
    pub updated_at: String,
    pub public_url: String,
}

impl Display for DeckSummary {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} [{}] size={} views={} by {}",
            self.id, self.name, self.format, self.size, self.view_count, self.owner
        )
    }
}

#[derive(Debug, Clone)]
pub struct DeckDetail {
    pub provider_id: String,
    pub name: String,
    pub description: String,
    pub format: String,
    pub view_count: u32,
    pub owner: String,
    pub created_at: String,
    pub updated_at: String,
    pub source: DeckSource,
    pub cards: Vec<DeckCard>,
}

impl Display for DeckDetail {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} [{}] cards={} views={} by {} src={}",
            self.provider_id,
            self.name,
            self.format,
            self.cards.len(),
            self.view_count,
            self.owner,
            self.source
        )
    }
}

impl DeckDetail {
    pub fn card_entries(&self) -> Vec<CardEntry> {
        self.cards.iter().map(CardEntry::from).collect()
    }
}

#[derive(Debug, Clone)]
pub struct DeckCard {
    pub name: String,
    pub set: String,
    pub cn: String,
    pub quantity: u32,
    pub rarity: String,
}
