#![allow(dead_code)]

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;
use std::time::SystemTime;
use serde::Deserialize;

use crate::card::CardEntry;

const PAGE_SIZE: u32 = 100; // looks to be max

fn moxfield_version() -> String {
    let epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();

    let days = epoch / 86400;
    let year = 1970 + (days as f64 / 365.25) as u64;

    let month = {
        let rem = (days as f64 / 30.44) as u64 % 12;
        rem.max(1)
    };

    let day_candidate = {
        let d = days - ((year - 1970) as f64 * 365.25) as u64;
        let month_offset = ((month - 1) as f64 * 30.44) as u64;
        let d = d.saturating_sub(month_offset);
        d.max(1).min(31)
    };

    format!("{year}.{month:02}.{day_candidate:02}.1")
}


#[derive(Debug, Clone)]
pub enum MoxfieldFormat {
    Standard,
    Modern,
    Commander,
    Legacy,
    Vintage,
    Pauper,
    Pioneer,
    Historic,
    Brawl,
    None,
    Other(String),
}

impl MoxfieldFormat {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "standard" => Self::Standard,
            "modern" => Self::Modern,
            "commander" | "edh" => Self::Commander,
            "legacy" => Self::Legacy,
            "vintage" => Self::Vintage,
            "pauper" => Self::Pauper,
            "pioneer" => Self::Pioneer,
            "historic" => Self::Historic,
            "brawl" => Self::Brawl,
            "none" => Self::None,
            other => Self::Other(other.to_owned()),
        }
    }
}

impl fmt::Display for MoxfieldFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => write!(f, "Standard"),
            Self::Modern => write!(f, "Modern"),
            Self::Commander => write!(f, "Commander"),
            Self::Legacy => write!(f, "Legacy"),
            Self::Vintage => write!(f, "Vintage"),
            Self::Pauper => write!(f, "Pauper"),
            Self::Pioneer => write!(f, "Pioneer"),
            Self::Historic => write!(f, "Historic"),
            Self::Brawl => write!(f, "Brawl"),
            Self::None => write!(f, "None"),
            Self::Other(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    data: Vec<SearchDeck>,
    #[serde(rename = "totalPages")]
    total_pages: u32,
}

#[derive(Debug, Deserialize)]
struct SearchDeck {
    #[serde(rename = "publicId")]
    public_id: String,
    name: String,
    format: String,
    #[serde(rename = "mainboardCount")]
    mainboard_count: u32,
    #[serde(rename = "sideboardCount")]
    sideboard_count: u32,
    #[serde(default)]
    colors: Vec<String>,
    #[serde(rename = "createdAtUtc")]
    created_at_utc: String,
    #[serde(rename = "lastUpdatedAtUtc")]
    last_updated_at_utc: String,
    #[serde(rename = "viewCount")]
    view_count: u32,
    #[serde(default)]
    authors: Vec<SearchAuthor>,
    #[serde(rename = "createdByUser")]
    created_by_user: Option<SearchAuthor>,
    #[serde(rename = "publicUrl")]
    public_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct SearchAuthor {
    #[serde(rename = "userName")]
    user_name: String,
    #[serde(rename = "displayName")]
    display_name: String,
}


#[derive(Debug, Deserialize)]
struct RawDeckDetail {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    format: String,
    #[serde(rename = "publicId")]
    public_id: String,
    #[serde(rename = "viewCount")]
    view_count: u32,
    boards: Boards,
    #[serde(default)]
    authors: Vec<SearchAuthor>,
    #[serde(rename = "createdByUser")]
    created_by_user: Option<SearchAuthor>,
    #[serde(rename = "createdAtUtc")]
    created_at_utc: String,
    #[serde(rename = "lastUpdatedAtUtc")]
    last_updated_at_utc: String,
}

#[derive(Debug, Deserialize)]
struct Boards {
    #[serde(default)]
    mainboard: Board,
    #[serde(default)]
    sideboard: Board,
    #[serde(default)]
    commanders: Board,
    #[serde(default)]
    companions: Board,
}

#[derive(Debug, Default, Deserialize)]
struct Board {
    #[serde(default)]
    cards: HashMap<String, BoardEntry>,
    #[serde(default)]
    count: u32,
}

#[derive(Debug, Deserialize)]
struct BoardEntry {
    quantity: u32,
    card: BoardCard,
    #[serde(rename = "boardType")]
    board_type: String,
    #[serde(default)]
    finish: String,
    #[serde(rename = "isFoil")]
    is_foil: bool,
}

#[derive(Debug, Deserialize)]
struct BoardCard {
    name: String,
    set: String,
    #[serde(rename = "cn")]
    collector_number: String,
}


// TODO: create shared structs

#[derive(Debug, Clone)]
pub struct Deck {
    pub id: String,
    pub name: String,
    pub format: MoxfieldFormat,
    pub size: u32,
    pub view_count: u32,
    pub owner: String,
    pub created_at: String,
    pub updated_at: String,
    pub public_id: String,
    pub public_url: String,
}

impl fmt::Display for Deck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} [{}] size={} views={} by {}",
            self.id, self.name, self.format, self.size, self.view_count, self.owner,
        )
    }
}

#[derive(Debug, Clone)]
pub struct DeckDetail {
    pub id: String,
    pub name: String,
    pub description: String,
    pub format: MoxfieldFormat,
    pub view_count: u32,
    pub owner: String,
    pub created_at: String,
    pub updated_at: String,
    pub cards: Vec<DeckCard>,
}

impl fmt::Display for DeckDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} [{}] cards={} views={} by {}",
            self.id, self.name, self.format, self.cards.len(), self.view_count, self.owner,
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
}

impl From<&DeckCard> for CardEntry {
    fn from(dc: &DeckCard) -> Self {
        Self::new(
            &dc.name,
            dc.set.to_uppercase(),
            crate::card::clean_collector_number(&dc.cn),
            dc.quantity,
        )
    }
}

pub struct MoxfieldQuery {
    pub filter: Option<String>,
    pub format: Option<String>,
    pub hub_name: Option<String>,
    pub deck_name: Option<String>,
    /// Resolved to commanderCardId via `card_name_to_id` before the request.
    pub commander: Option<String>,
    /// Raw commander card ID (skips name resolution).
    pub commander_card_id: Option<String>,
    /// Raw card ID to filter by (cardId param).
    pub card_id: Option<String>,
    pub limit: Option<u32>,
}

impl Default for MoxfieldQuery {
    fn default() -> Self {
        Self {
            filter: None,
            format: None,
            hub_name: None,
            deck_name: None,
            commander: None,
            commander_card_id: None,
            card_id: None,
            limit: None,
        }
    }
}


pub struct MoxfieldAPI;

impl MoxfieldAPI {
    fn client() -> impersonate_rs::Client {
        impersonate_rs::Client::builder()
            .impersonate(impersonate_rs::Browser::Chrome142)
            .build()
    }

    fn build_req(
        client: &impersonate_rs::Client,
        url: &str,
    ) -> Result<impersonate_rs::client::RequestBuilder, impersonate_rs::Error> {
        client
            .get(url)
            .header("Accept", "application/json, text/plain, */*")?
            .header("Referer", "https://moxfield.com/")?
            .header("x-moxfield-version", "2026.07.20.1")
    }

    fn card_id_cache() -> &'static std::sync::Mutex<HashMap<String, String>> {
        static CACHE: OnceLock<std::sync::Mutex<HashMap<String, String>>> = OnceLock::new();
        CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
    }

    // TODO: get from NTGJSON???
    pub fn card_name_to_id(name: &str) -> Result<String, Box<dyn std::error::Error>> {
        let name = name.trim();
        if let Some(id) = Self::card_id_cache().lock().unwrap().get(name) {
            return Ok(id.clone());
        }
        let client = Self::client();
        let url = format!(
            "https://api2.moxfield.com/v2/cards/search?q={}&size=1",
            urlencoding::encode(name)
        );
        let resp = Self::build_req(&client, &url)?.send()?;
        let body: serde_json::Value = resp.json()?;
        let id = body["data"][0]["id"]
            .as_str()
            .map(|s| s.to_owned())
            .ok_or_else::<Box<dyn std::error::Error>, _>(|| format!("no card found for '{name}'").into())?;
        Self::card_id_cache().lock().unwrap().insert(name.to_owned(), id.clone());
        Ok(id)
    }

    pub fn find_decks(query: &MoxfieldQuery) -> Result<Vec<Deck>, Box<dyn std::error::Error>> {
        let client = Self::client();
        let limit = query.limit.unwrap_or(u32::MAX);
        let mut all = Vec::new();
        let mut page = 1u32;

        let temp_id = if let Some(ref commander) = query.commander {
            Some(Self::card_name_to_id(commander)?)
        } else {
            None
        };

        loop {
            let mut url = format!(
                "https://api2.moxfield.com/v2/decks/search-sfw?pageNumber={page}&pageSize={PAGE_SIZE}&sortType=Updated&sortDirection=Descending"
            );
            if let Some(ref v) = query.filter {
                url += &format!("&filter={}", urlencoding::encode(v));
            }
            if let Some(ref v) = query.format {
                url += &format!("&fmt={}", urlencoding::encode(v));
            }
            if let Some(ref v) = query.hub_name {
                url += &format!("&hubName={}", urlencoding::encode(v));
            }
            if let Some(ref v) = query.deck_name {
                url += &format!("&deckName={}", urlencoding::encode(v));
            }
            if let Some(ref v) = temp_id {
                url += &format!("&commanderCardId={}", urlencoding::encode(&v));
            } else if let Some(ref v) = query.commander_card_id {
                url += &format!("&commanderCardId={}", urlencoding::encode(v));
            }
            if let Some(ref v) = query.card_id {
                url += &format!("&cardId={}", urlencoding::encode(v));
            }

            let req = Self::build_req(&client, &url)?;
            let resp = req.send()?;
            let search: SearchResponse = resp.json()?;

            let remaining = limit.saturating_sub(all.len() as u32) as usize;
            println!("Remaining: {:?}", remaining);
            for sd in search.data.into_iter().take(remaining) {
                let owner = sd
                    .created_by_user
                    .or_else(|| sd.authors.first().cloned())
                    .map(|a| a.user_name)
                    .unwrap_or_default();
                all.push(Deck {
                    id: sd.public_id.clone(),
                    name: sd.name,
                    format: MoxfieldFormat::from_str(&sd.format),
                    size: sd.mainboard_count + sd.sideboard_count,
                    view_count: sd.view_count,
                    owner,
                    created_at: sd.created_at_utc,
                    updated_at: sd.last_updated_at_utc,
                    public_id: sd.public_id,
                    public_url: sd.public_url,
                });
            }

            if all.len() as u32 >= limit || page >= search.total_pages {
                break;
            }
            page += 1;
        }

        Ok(all)
    }

    pub fn fetch_deck(public_id: &str) -> Result<DeckDetail, Box<dyn std::error::Error>> {
        let client = Self::client();
        let url = format!("https://api.moxfield.com/v3/decks/all/{public_id}");

        let resp = Self::build_req(&client, &url)?.send()?;
        let raw: RawDeckDetail = resp.json()?;

        let mut cards = Vec::new();
        for (_key, entry) in &raw.boards.commanders.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: crate::card::clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }
        for (_key, entry) in &raw.boards.companions.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: crate::card::clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }
        for (_key, entry) in &raw.boards.mainboard.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: crate::card::clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }

        let owner = raw
            .created_by_user
            .or_else(|| raw.authors.first().cloned())
            .map(|a| a.user_name)
            .unwrap_or_default();

        Ok(DeckDetail {
            id: raw.id,
            name: raw.name,
            description: raw.description,
            format: MoxfieldFormat::from_str(&raw.format),
            view_count: raw.view_count,
            owner,
            created_at: raw.created_at_utc,
            updated_at: raw.last_updated_at_utc,
            cards,
        })
    }
}
