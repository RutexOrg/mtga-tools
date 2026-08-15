#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, SystemTime};
use impersonate_rs::client::RequestBuilder;
use serde::Deserialize;

use impersonate_rs::{Browser, Client, Response, Error as IRSError};

use crate::card::clean_collector_number;
use crate::db::Db;
use crate::share::{DeckCard, DeckDetail, DeckSource, DeckSummary};

const PAGE_SIZE: u32 = 100;
const MAX_RETRIES: u32 = 5;
const BASE_RETRY_DELAY: Duration = Duration::from_secs(2);
const SEARCH_DELAY: Duration = Duration::from_millis(1112);
const FETCH_DELAY: Duration = Duration::from_millis(667);

fn moxfield_version() -> String {
    let epoch = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = epoch / 86400;
    let year = 1970 + (days as f64 / 365.25) as u64;
    let month = ((days as f64 / 30.44) as u64 % 12).max(1);
    let day = {
        let d = days - ((year - 1970) as f64 * 365.25) as u64;
        (d - ((month - 1) as f64 * 30.44) as u64).max(1).min(31)
    };
    format!("{year}.{month:02}.{day:02}.1")
}

#[derive(Debug, Clone, Copy, strum::Display)]
pub enum SortDirection {
    Ascending,
    Descending,
}

impl SortDirection {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "asc" | "ascending" => Self::Ascending,
            _ => Self::Descending,
        }
    }
}

#[derive(Debug, Clone, Copy, strum::Display)]
pub enum SortType {
    Colors,
    Format,
    DeckBracket,
    Updated,
    Created,
    Views,
    Likes,
    Comments,
}

impl SortType {
    pub fn from_str(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "colors" => Self::Colors,
            "format" => Self::Format,
            "deckbracket" | "deck_bracket" => Self::DeckBracket,
            "updated" => Self::Updated,
            "created" => Self::Created,
            "views" => Self::Views,
            "likes" => Self::Likes,
            "comments" => Self::Comments,
            _ => Self::Updated,
        }
    }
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

impl Display for MoxfieldFormat {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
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
struct CardSearchResponse {
    #[serde(rename = "hasMore")]
    has_more: bool,
    #[serde(rename = "totalCards")]
    total_cards: u64,
    data: Vec<CardSearchEntry>,
}

#[derive(Debug, Deserialize)]
struct CardSearchEntry {
    id: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct MoxSearchResponse {
    data: Vec<MoxSearchDeck>,
    #[serde(rename = "totalPages")]
    total_pages: u32,
}

#[derive(Debug, Deserialize)]
struct MoxSearchDeck {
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
    authors: Vec<MoxSearchAuthor>,
    #[serde(rename = "createdByUser")]
    created_by_user: Option<MoxSearchAuthor>,
    #[serde(rename = "publicUrl")]
    public_url: String,
}

#[derive(Debug, Clone, Deserialize)]
struct MoxSearchAuthor {
    #[serde(rename = "userName")]
    user_name: String,
    #[serde(rename = "displayName")]
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct MoxRawDeckDetail {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    format: String,
    #[serde(rename = "publicId")]
    public_id: String,
    #[serde(rename = "viewCount")]
    view_count: u32,
    boards: MoxBoards,
    #[serde(default)]
    authors: Vec<MoxSearchAuthor>,
    #[serde(rename = "createdByUser")]
    created_by_user: Option<MoxSearchAuthor>,
    #[serde(rename = "createdAtUtc")]
    created_at_utc: String,
    #[serde(rename = "lastUpdatedAtUtc")]
    last_updated_at_utc: String,
}

#[derive(Debug, Deserialize)]
struct MoxBoards {
    #[serde(default)]
    mainboard: MoxBoard,
    #[serde(default)]
    sideboard: MoxBoard,
    #[serde(default)]
    commanders: MoxBoard,
    #[serde(default)]
    companions: MoxBoard,
}

#[derive(Debug, Default, Deserialize)]
struct MoxBoard {
    #[serde(default)]
    cards: HashMap<String, MoxBoardEntry>,
    #[serde(default)]
    count: u32,
}

#[derive(Debug, Deserialize)]
struct MoxBoardEntry {
    quantity: u32,
    card: MoxBoardCard,
    #[serde(rename = "boardType")]
    board_type: String,
    #[serde(default)]
    finish: String,
    #[serde(rename = "isFoil")]
    is_foil: bool,
}

#[derive(Debug, Deserialize)]
struct MoxBoardCard {
    name: String,
    set: String,
    #[serde(rename = "cn")]
    collector_number: String,
}


pub fn page_delay() {
    static LAST: OnceLock<Mutex<SystemTime>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(SystemTime::now()));
    let mut last = lock.lock().unwrap();
    let elapsed = last.elapsed().unwrap_or_default();
    if elapsed < SEARCH_DELAY {
        thread::sleep(SEARCH_DELAY - elapsed);
    }
    *last = SystemTime::now();
}

pub fn fetch_delay() {
    static LAST: OnceLock<Mutex<SystemTime>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(SystemTime::now()));
    let mut last = lock.lock().unwrap();
    let elapsed = last.elapsed().unwrap_or_default();
    if elapsed < FETCH_DELAY {
        thread::sleep(FETCH_DELAY - elapsed);
    }
    *last = SystemTime::now();
}

pub struct MoxfieldQuery {
    pub filter: Option<String>,
    pub format: Option<MoxfieldFormat>,
    pub hub_name: Option<String>,
    pub deck_name: Option<String>,
    pub commander: Option<String>,
    pub commander_card_id: Option<String>,
    pub card_id: Option<String>,
    pub limit: Option<u32>,
    pub sort_type: SortType,
    pub sort_direction: SortDirection,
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
            sort_type: SortType::Updated,
            sort_direction: SortDirection::Descending,
        }
    }
}

impl MoxfieldQuery {
    /// Canonical encoding of the raw search parameters, exactly as they are
    /// sent to the API (paginating parameters excluded). Used both to build
    /// the request URL and as the cache fingerprint.
    pub fn search_params(&self, commander_id: Option<&str>) -> String {
        let mut params = vec![
            format!("sortType={}", self.sort_type),
            format!("sortDirection={}", self.sort_direction),
        ];
        if let Some(ref v) = self.filter {
            params.push(format!("filter={}", urlencoding::encode(v)));
        }
        if let Some(ref v) = self.format {
            params.push(format!("fmt={}", urlencoding::encode(&v.to_string().to_lowercase())));
        }
        if let Some(ref v) = self.hub_name {
            params.push(format!("hubName={}", urlencoding::encode(v)));
        }
        if let Some(ref v) = self.deck_name {
            params.push(format!("deckName={}", urlencoding::encode(v)));
        }
        if let Some(id) = commander_id {
            params.push(format!("commanderCardId={}", urlencoding::encode(id)));
        } else if let Some(ref v) = self.commander_card_id {
            params.push(format!("commanderCardId={}", urlencoding::encode(v)));
        }
        if let Some(ref v) = self.card_id {
            params.push(format!("cardId={}", urlencoding::encode(v)));
        }
        params.join("&")
    }
}

pub struct MoxfieldAPI;

impl MoxfieldAPI {
    fn client() -> Client {
        Client::builder()
            .impersonate(Browser::Chrome142)
            .build()
    }

    fn build_req(
        client: &Client,
        url: &str,
    ) -> Result<RequestBuilder, IRSError> {
        client
            .get(url)
            .header("Accept", "application/json, text/plain, */*")?
            .header("Referer", "https://moxfield.com/")?
            .header("x-moxfield-version", &moxfield_version())
    }

    fn send_with_retry(
        client: &Client,
        url: &str,
        wait: Option<&dyn Fn(Duration)>,
    ) -> Result<Response, Box<dyn Error>> {
        let mut delay = BASE_RETRY_DELAY;
        for attempt in 0..MAX_RETRIES {
            let resp = match Self::build_req(client, url)?.send() {
                Ok(r) => r,
                Err(e) => {
                    let msg = e.to_string();
                    if attempt + 1 < MAX_RETRIES {
                        if let Some(w) = wait {
                            w(delay);
                        } else {
                            thread::sleep(delay);
                        }
                        delay = delay.checked_mul(2).unwrap_or(Duration::from_secs(60));
                        continue;
                    }
                    return Err(msg.into());
                }
            };
            let status = resp.status();
            if status == 429 || status >= 500 {
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.parse::<f64>().ok())
                    .map(Duration::from_secs_f64)
                    .unwrap_or(delay);
                if attempt + 1 < MAX_RETRIES {
                    if let Some(w) = wait {
                        w(retry_after);
                    } else {
                        thread::sleep(retry_after);
                    }
                    delay = delay.checked_mul(2).unwrap_or(Duration::from_secs(60));
                    continue;
                }
                let text = resp.text().unwrap_or_default();
                return Err(format!("Moxfield API error {status}: {text:.200}").into());
            }
            return Ok(resp);
        }
        unreachable!()
    }

    pub fn card_name_to_id(name: &str, wait: Option<&dyn Fn(Duration)>) -> Result<Option<String>, Box<dyn Error>> {
        static CARD_ID_CACHE: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

        let name = name.trim();
        if let Some(id) = CARD_ID_CACHE.lock().unwrap().get(name) {
            return Ok(Some(id.clone()));
        }

        let resp = Self::send_with_retry(
            &Self::client(),
            &format!(
                "https://api2.moxfield.com/v2/cards/search?q={}&size=10",
                urlencoding::encode(name)
            ),
            wait,
        )?;
        let status = resp.status();
        if status != 200 {
            let text = resp.text().unwrap_or_default();
            return Err(format!("Moxfield API error {status} on card search '{name}': {text:.200}").into());
        }
        let body: CardSearchResponse = resp.json()?;
        let lower = name.to_lowercase();
        let id = body
            .data
            .into_iter()
            .find(|entry| entry.name.to_lowercase() == lower)
            .map(|entry| entry.id);
        if let Some(ref id) = id {
            CARD_ID_CACHE.lock().unwrap().insert(name.to_owned(), id.clone());
        }
        Ok(id)
    }

    pub fn find_decks(
        query: &MoxfieldQuery,
        wait: Option<&dyn Fn(Duration)>,
        progress: Option<&dyn Fn(u32, u32)>,
        cache: Option<&Db>,
    ) -> Result<Vec<DeckSummary>, Box<dyn Error>> {
        let client = Self::client();
        let limit = query.limit.unwrap_or(u32::MAX);
        let mut all = Vec::new();
        let mut page = 1u32;
        let mut total_pages = u32::MAX;
        let commander_id = query
            .commander
            .as_ref()
            .map(|c| Self::card_name_to_id(c, wait))
            .transpose()?
            .flatten();

        let search_query = query.search_params(commander_id.as_deref());
        let fp = cache.map(|_| search_query.clone());
        let pages_cached: HashSet<u32> = if let Some(ref fp) = fp {
            cache.unwrap().get_fetched_page_ids(fp).unwrap_or_default().into_iter().collect()
        } else {
            HashSet::new()
        };

        loop {
            if all.len() as u32 >= limit {
                break;
            }
            if let Some(p) = progress {
                p(page, total_pages);
            }

            if pages_cached.contains(&page) {
                if let Some(db) = cache {
                    if let Ok(Some(json)) = db.get_cached_page(fp.as_ref().unwrap(), page) {
                        if let Ok(decks) = serde_json::from_str::<Vec<DeckSummary>>(&json) {
                            let remaining = limit.saturating_sub(all.len() as u32) as usize;
                            all.extend(decks.into_iter().take(remaining));
                            page += 1;
                            continue;
                        }
                    }
                }
            }

            page_delay();
            let url = format!(
                "https://api2.moxfield.com/v2/decks/search?pageNumber={page}&pageSize={PAGE_SIZE}&{search_query}"
            );

            let resp = Self::send_with_retry(&client, &url, wait)?;
            let status = resp.status();
            if status != 200 {
                let text = resp.text().unwrap_or_default();
                return Err(format!("Moxfield API error {status} on page {page}: {text:.200}").into());
            }
            let search: MoxSearchResponse = resp.json()?;
            total_pages = search.total_pages;
            let remaining = limit.saturating_sub(all.len() as u32) as usize;
            let mut page_decks = Vec::new();
            for sd in search.data.into_iter().take(remaining) {
                let owner = sd
                    .created_by_user
                    .or_else(|| sd.authors.first().cloned())
                    .map(|a| a.user_name)
                    .unwrap_or_default();
                let deck = DeckSummary {
                    id: sd.public_id.clone(),
                    name: sd.name,
                    format: MoxfieldFormat::from_str(&sd.format).to_string(),
                    size: sd.mainboard_count + sd.sideboard_count,
                    view_count: sd.view_count,
                    owner,
                    created_at: sd.created_at_utc,
                    updated_at: sd.last_updated_at_utc,
                    public_url: sd.public_url,
                };
                all.push(deck.clone());
                page_decks.push(deck);
            }

            if let Some(ref fp) = fp {
                if let Some(db) = cache {
                    if let Ok(summaries_json) = serde_json::to_string(&page_decks) {
                        let _ = db.save_search_query(fp, total_pages);
                        let _ = db.save_cached_page(fp, page, &summaries_json);
                    }
                }
            }

            if all.len() as u32 >= limit || page >= search.total_pages {
                break;
            }
            page += 1;
        }
        Ok(all)
    }

    pub fn fetch_deck(public_id: &str, wait: Option<&dyn Fn(Duration)>) -> Result<DeckDetail, Box<dyn Error>> {
        fetch_delay();
        let resp = Self::send_with_retry(
            &Self::client(),
            &format!("https://api.moxfield.com/v3/decks/all/{public_id}"),
            wait,
        )?;
        let status = resp.status();
        if status != 200 {
            let text = resp.text().unwrap_or_default();
            return Err(format!("Moxfield API error {status} fetching deck '{public_id}': {text:.200}").into());
        }
        let raw: MoxRawDeckDetail = resp.json()?;

        let mut cards = Vec::new();
        for (_key, entry) in &raw.boards.commanders.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }
        for (_key, entry) in &raw.boards.companions.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }
        for (_key, entry) in &raw.boards.mainboard.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
            });
        }

        let owner = raw
            .created_by_user
            .or_else(|| raw.authors.first().cloned())
            .map(|a| a.user_name)
            .unwrap_or_default();
        Ok(DeckDetail {
            provider_id: raw.public_id,
            name: raw.name,
            description: raw.description,
            format: MoxfieldFormat::from_str(&raw.format).to_string(),
            view_count: raw.view_count,
            owner,
            created_at: raw.created_at_utc,
            updated_at: raw.last_updated_at_utc,
            source: DeckSource::Moxfield,
            cards,
        })
    }
}
