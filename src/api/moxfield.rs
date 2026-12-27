#![allow(dead_code)]

use impersonate_rs::client::RequestBuilder;
use serde::Deserialize;
use serde_json::{from_str, to_string};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use impersonate_rs::{Browser, Client, Error as IRSError, Response};
use urlencoding::encode;

use crate::card::clean_collector_number;
use crate::db::Db;
use crate::share::{DeckCard, DeckDetail, DeckSource, DeckSummary};

const PAGE_SIZE: u32 = 100;
const MAX_RETRIES: u32 = 8;
const BASE_RETRY_DELAY: Duration = Duration::from_secs(2);
const SEARCH_DELAY: Duration = Duration::from_millis(1100);
const FETCH_DELAY: Duration = Duration::from_millis(100);

static CARD_NAME_CACHE: LazyLock<Mutex<HashMap<String, Vec<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static CARD_ID_CACHE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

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

#[derive(Debug, Clone, PartialEq)]
pub enum MoxfieldFormat {
    Standard,
    Modern,
    Commander,
    Legacy,
    Vintage,
    Pauper,
    Pioneer,
    Historic,
    HistoricBrawl,
    Timeless,
    Brawl,
    Alchemy,
    Explorer,
    None,
    Premodern,
    Oldschool,
    PreDh,
    PauperEdh,
    DanDan,
    DuelCommander,
    DuelCommanderRussian,
    Oathbreaker,
    Gladiator,
    Centurion,
    Conquest,
    PennyDreadful,
    Primordial,
    Archon,
    Leviathan,
    Pendragon,
    TinyLeaders,
    ValueVintage,
    HighlanderAustralian,
    HighlanderCanadian,
    HighlanderEuropean,
    HighlanderGauntlet,
    Alpha40,
    FutureStandard,
    CommanderPrecons,
    CompetitiveBrawl,
    Precons,
    SecretLair,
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
            "historicbrawl" => Self::HistoricBrawl,
            "timeless" => Self::Timeless,
            "brawl" => Self::Brawl,
            "alchemy" => Self::Alchemy,
            "explorer" => Self::Explorer,
            "none" => Self::None,
            "premodern" => Self::Premodern,
            "oldschool" => Self::Oldschool,
            "predh" => Self::PreDh,
            "pauperedh" => Self::PauperEdh,
            "dandan" => Self::DanDan,
            "duelcommander" => Self::DuelCommander,
            "duelcommanderrussian" => Self::DuelCommanderRussian,
            "oathbreaker" => Self::Oathbreaker,
            "gladiator" => Self::Gladiator,
            "centurion" => Self::Centurion,
            "conquest" => Self::Conquest,
            "pennydreadful" => Self::PennyDreadful,
            "primordial" => Self::Primordial,
            "archon" => Self::Archon,
            "leviathan" => Self::Leviathan,
            "pendragon" => Self::Pendragon,
            "tinyleaders" => Self::TinyLeaders,
            "valuevintage" => Self::ValueVintage,
            "highlanderaustralian" => Self::HighlanderAustralian,
            "highlandercanadian" => Self::HighlanderCanadian,
            "highlandereuropean" => Self::HighlanderEuropean,
            "highlandergauntlet" => Self::HighlanderGauntlet,
            "alpha40" => Self::Alpha40,
            "futurestandard" => Self::FutureStandard,
            "commanderprecons" => Self::CommanderPrecons,
            "competitivebrawl" => Self::CompetitiveBrawl,
            "precons" => Self::Precons,
            "secretlair" => Self::SecretLair,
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
            Self::HistoricBrawl => write!(f, "HistoricBrawl"),
            Self::Timeless => write!(f, "Timeless"),
            Self::Brawl => write!(f, "Brawl"),
            Self::Alchemy => write!(f, "Alchemy"),
            Self::Explorer => write!(f, "Explorer"),
            Self::None => write!(f, "None"),
            Self::Premodern => write!(f, "Premodern"),
            Self::Oldschool => write!(f, "Oldschool"),
            Self::PreDh => write!(f, "PreDh"),
            Self::PauperEdh => write!(f, "PauperEdh"),
            Self::DanDan => write!(f, "DanDan"),
            Self::DuelCommander => write!(f, "DuelCommander"),
            Self::DuelCommanderRussian => write!(f, "DuelCommanderRussian"),
            Self::Oathbreaker => write!(f, "Oathbreaker"),
            Self::Gladiator => write!(f, "Gladiator"),
            Self::Centurion => write!(f, "Centurion"),
            Self::Conquest => write!(f, "Conquest"),
            Self::PennyDreadful => write!(f, "PennyDreadful"),
            Self::Primordial => write!(f, "Primordial"),
            Self::Archon => write!(f, "Archon"),
            Self::Leviathan => write!(f, "Leviathan"),
            Self::Pendragon => write!(f, "Pendragon"),
            Self::TinyLeaders => write!(f, "TinyLeaders"),
            Self::ValueVintage => write!(f, "ValueVintage"),
            Self::HighlanderAustralian => write!(f, "HighlanderAustralian"),
            Self::HighlanderCanadian => write!(f, "HighlanderCanadian"),
            Self::HighlanderEuropean => write!(f, "HighlanderEuropean"),
            Self::HighlanderGauntlet => write!(f, "HighlanderGauntlet"),
            Self::Alpha40 => write!(f, "Alpha40"),
            Self::FutureStandard => write!(f, "FutureStandard"),
            Self::CommanderPrecons => write!(f, "CommanderPrecons"),
            Self::CompetitiveBrawl => write!(f, "CompetitiveBrawl"),
            Self::Precons => write!(f, "Precons"),
            Self::SecretLair => write!(f, "SecretLair"),
            Self::Other(s) => write!(f, "{s}"),
        }
    }
}

#[derive(Debug, Deserialize)]
struct MoxApiError {
    status: u16,
    code: String,
    details: String,
}

#[derive(Debug, Deserialize)]
struct CardSearchResponse {
    #[serde(rename = "hasMore")]
    has_more: Option<bool>,
    #[serde(rename = "totalCards", default)]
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
    #[serde(default)]
    rarity: String,
}

pub fn page_delay() {
    static LAST: OnceLock<Mutex<SystemTime>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(SystemTime::now()));
    let mut last = lock.lock().unwrap();
    let elapsed = last.elapsed().unwrap_or_default();
    if elapsed < SEARCH_DELAY {
        sleep(SEARCH_DELAY - elapsed);
    }
    *last = SystemTime::now();
}

pub fn fetch_delay() {
    static LAST: OnceLock<Mutex<SystemTime>> = OnceLock::new();
    let lock = LAST.get_or_init(|| Mutex::new(SystemTime::now()));
    let mut last = lock.lock().unwrap();
    let elapsed = last.elapsed().unwrap_or_default();
    if elapsed < FETCH_DELAY {
        sleep(FETCH_DELAY - elapsed);
    }
    *last = SystemTime::now();
}

#[derive(Debug, Clone)]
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

/// All known `fmt` filter values for deck search, verified against the API
/// (each returned `totalResults > 0`). `commander` is intentionally last so it
/// is only searched after all other formats have not filled the requested limit.
pub const ALL_FORMATS: &[MoxfieldFormat] = &[
    MoxfieldFormat::Standard,
    MoxfieldFormat::Modern,
    MoxfieldFormat::Pioneer,
    MoxfieldFormat::Legacy,
    MoxfieldFormat::Vintage,
    MoxfieldFormat::Pauper,
    MoxfieldFormat::Historic,
    MoxfieldFormat::HistoricBrawl,
    MoxfieldFormat::Timeless,
    MoxfieldFormat::Brawl,
    MoxfieldFormat::Alchemy,
    MoxfieldFormat::Explorer,
    MoxfieldFormat::None,
    MoxfieldFormat::Premodern,
    MoxfieldFormat::Oldschool,
    MoxfieldFormat::PreDh,
    MoxfieldFormat::PauperEdh,
    MoxfieldFormat::DanDan,
    MoxfieldFormat::DuelCommander,
    MoxfieldFormat::DuelCommanderRussian,
    MoxfieldFormat::Oathbreaker,
    MoxfieldFormat::Gladiator,
    MoxfieldFormat::Centurion,
    MoxfieldFormat::Conquest,
    MoxfieldFormat::PennyDreadful,
    MoxfieldFormat::Primordial,
    MoxfieldFormat::Archon,
    MoxfieldFormat::Leviathan,
    MoxfieldFormat::Pendragon,
    MoxfieldFormat::TinyLeaders,
    MoxfieldFormat::ValueVintage,
    MoxfieldFormat::HighlanderAustralian,
    MoxfieldFormat::HighlanderCanadian,
    MoxfieldFormat::HighlanderEuropean,
    MoxfieldFormat::HighlanderGauntlet,
    MoxfieldFormat::Alpha40,
    MoxfieldFormat::FutureStandard,
    MoxfieldFormat::CommanderPrecons,
    MoxfieldFormat::CompetitiveBrawl,
    MoxfieldFormat::Precons,
    MoxfieldFormat::SecretLair,
    MoxfieldFormat::Commander,
];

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
            params.push(format!("filter={}", encode(v)));
        }
        if let Some(ref v) = self.format {
            params.push(format!("fmt={}", encode(&v.to_string().to_lowercase())));
        }
        if let Some(ref v) = self.hub_name {
            params.push(format!("hubName={}", encode(v)));
        }
        if let Some(ref v) = self.deck_name {
            params.push(format!("deckName={}", encode(v)));
        }
        if let Some(id) = commander_id {
            params.push(format!("commanderCardId={}", encode(id)));
        } else if let Some(ref v) = self.commander_card_id {
            params.push(format!("commanderCardId={}", encode(v)));
        }
        if let Some(ref v) = self.card_id {
            params.push(format!("cardId={}", encode(v)));
        }
        params.join("&")
    }
}

pub struct MoxfieldAPI;

impl MoxfieldAPI {
    fn client() -> Client {
        Client::builder().impersonate(Browser::Chrome142).build()
    }

    fn build_req(client: &Client, url: &str) -> Result<RequestBuilder, IRSError> {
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
                            sleep(delay);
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
                // Cloudflare 1015 / Moxfield 429 often needs a longer pause than
                // the normal retry delay; keep the original short delays for
                // transient errors but wait at least 10s on rate limiting.
                let wait_for = if status == 429 {
                    retry_after.max(Duration::from_secs(10))
                } else {
                    retry_after
                };
                if attempt + 1 < MAX_RETRIES {
                    if let Some(w) = wait {
                        w(wait_for);
                    } else {
                        sleep(wait_for);
                    }
                    delay = (delay * 2).min(Duration::from_secs(60));
                    continue;
                }
                let text = resp.text().unwrap_or_default();
                return Err(format!("Moxfield API error {status}: {text:.200}").into());
            }
            return Ok(resp);
        }
        unreachable!()
    }

    fn card_cache_key(name: &str) -> String {
        name.trim().to_lowercase()
    }

    /// Search Moxfield's card search API by name. Results keep the API's
    /// relevance order and populate the card-id cache for all returned names.
    pub fn search_card_names(
        name: &str,
        wait: Option<&dyn Fn(Duration)>,
    ) -> Result<Vec<String>, Box<dyn Error>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(Vec::new());
        }
        let key = Self::card_cache_key(name);
        if let Some(names) = CARD_NAME_CACHE.lock().unwrap().get(&key) {
            return Ok(names.clone());
        }

        let resp = Self::send_with_retry(
            &Self::client(),
            &format!(
                "https://api2.moxfield.com/v2/cards/search?q={}&size=10",
                encode(name)
            ),
            wait,
        )?;
        let status = resp.status();
        if status != 200 {
            let text = resp.text().unwrap_or_default();
            return Err(format!(
                "Moxfield API error {status} on card search '{name}': {text:.200}"
            )
            .into());
        }
        let body = resp.text()?;
        let search: CardSearchResponse = match from_str(&body) {
            Ok(search) => search,
            Err(_) => {
                if let Ok(err) = from_str::<MoxApiError>(&body) {
                    if err.code == "not_found" {
                        return Ok(Vec::new());
                    }
                }
                eprintln!("[card search] failed to parse response for '{name}':\n{body}");
                return Err(format!(
                    "Moxfield API error parsing card search for '{name}': {body:.200}"
                )
                .into());
            }
        };
        if search.has_more.is_none() {
            eprintln!("[card search] response missing `hasMore` for '{name}':\n{body}");
        }

        let mut id_cache = CARD_ID_CACHE.lock().unwrap();
        let names: Vec<String> = search
            .data
            .into_iter()
            .map(|entry| {
                id_cache.insert(Self::card_cache_key(&entry.name), entry.id);
                entry.name
            })
            .collect();
        drop(id_cache);
        CARD_NAME_CACHE.lock().unwrap().insert(key, names.clone());
        Ok(names)
    }

    pub fn card_name_to_id(
        name: &str,
        wait: Option<&dyn Fn(Duration)>,
    ) -> Result<Option<String>, Box<dyn Error>> {
        let name = name.trim();
        if name.is_empty() {
            return Ok(None);
        }
        let key = Self::card_cache_key(name);
        if let Some(id) = CARD_ID_CACHE.lock().unwrap().get(&key) {
            return Ok(Some(id.clone()));
        }
        // Populate the id cache via the provider's card-search API.
        let _ = Self::search_card_names(name, wait)?;
        Ok(CARD_ID_CACHE.lock().unwrap().get(&key).cloned())
    }

    pub fn find_decks(
        query: &MoxfieldQuery,
        wait: Option<&dyn Fn(Duration)>,
        progress: Option<&dyn Fn(&str, u32, Option<u32>)>,
        cache: Option<&Db>,
    ) -> Result<Vec<DeckSummary>, Box<dyn Error>> {
        let client = Self::client();
        let limit = query.limit.unwrap_or(u32::MAX);
        let commander_id = query
            .commander
            .as_ref()
            .map(|c| Self::card_name_to_id(c, wait))
            .transpose()?
            .flatten();

        let mut all: Vec<DeckSummary> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        match &query.format {
            Some(f) => {
                let mut fmt_query = query.clone();
                fmt_query.format = Some(f.clone());
                Self::search_format(
                    &client,
                    &fmt_query,
                    commander_id.as_deref(),
                    wait,
                    progress,
                    cache,
                    &mut all,
                    &mut seen,
                    limit,
                )?;
            }
            None => {
                for fmt in ALL_FORMATS {
                    if all.len() as u32 >= limit {
                        break;
                    }
                    let mut fmt_query = query.clone();
                    fmt_query.format = Some(fmt.clone());
                    Self::search_format(
                        &client,
                        &fmt_query,
                        commander_id.as_deref(),
                        wait,
                        progress,
                        cache,
                        &mut all,
                        &mut seen,
                        limit,
                    )?;
                }
            }
        }

        Ok(all)
    }

    fn search_format(
        client: &Client,
        query: &MoxfieldQuery,
        commander_id: Option<&str>,
        wait: Option<&dyn Fn(Duration)>,
        progress: Option<&dyn Fn(&str, u32, Option<u32>)>,
        cache: Option<&Db>,
        all: &mut Vec<DeckSummary>,
        seen: &mut HashSet<String>,
        limit: u32,
    ) -> Result<(), Box<dyn Error>> {
        let fmt_name = query
            .format
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default();

        let search_query = query.search_params(commander_id);
        let fp = cache.map(|_| search_query.clone());
        let total_pages: Option<u32> = if let Some(ref fp) = fp {
            cache.unwrap().get_cached_search(fp).unwrap_or(None)
        } else {
            None
        };
        let pages_cached: HashSet<u32> = if let Some(ref fp) = fp {
            cache
                .unwrap()
                .get_fetched_page_ids(fp)
                .unwrap_or_default()
                .into_iter()
                .filter(|p| total_pages.map_or(true, |tp| *p <= tp))
                .collect()
        } else {
            HashSet::new()
        };

        let mut page = 1u32;
        let mut total_pages = total_pages;

        loop {
            if all.len() as u32 >= limit {
                break;
            }
            if let Some(tp) = total_pages {
                if page > tp {
                    break;
                }
            }
            if let Some(p) = progress {
                p(&fmt_name, page, total_pages);
            }

            if pages_cached.contains(&page) {
                if let Some(db) = cache {
                    if let Ok(Some(json)) = db.get_cached_page(fp.as_ref().unwrap(), page) {
                        if let Ok(decks) = from_str::<Vec<DeckSummary>>(&json) {
                            if !decks.is_empty() {
                                let remaining = limit.saturating_sub(all.len() as u32) as usize;
                                for deck in decks.into_iter().take(remaining) {
                                    if seen.insert(deck.id.clone()) {
                                        all.push(deck);
                                    }
                                }
                                page += 1;
                                continue;
                            }
                        }
                    }
                }
            }

            page_delay();
            let url = format!(
                "https://api2.moxfield.com/v2/decks/search?pageNumber={page}&pageSize={PAGE_SIZE}&{search_query}"
            );

            let resp = Self::send_with_retry(client, &url, wait)?;
            let status = resp.status();
            if status != 200 {
                let text = resp.text().unwrap_or_default();
                return Err(
                    format!("Moxfield API error {status} on page {page}: {text:.200}").into(),
                );
            }
            let search: MoxSearchResponse = resp.json()?;
            total_pages = Some(search.total_pages);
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
                if seen.insert(deck.id.clone()) {
                    all.push(deck.clone());
                    page_decks.push(deck);
                }
            }

            if let Some(ref fp) = fp {
                if let Some(db) = cache {
                    if let Ok(summaries_json) = to_string(&page_decks) {
                        if let Some(tp) = total_pages {
                            let _ = db.save_search_query(fp, tp);
                        }
                        let _ = db.save_cached_page(fp, page, &summaries_json);
                    }
                }
            }

            if all.len() as u32 >= limit || page >= search.total_pages {
                break;
            }
            page += 1;
        }
        Ok(())
    }

    pub fn fetch_deck(
        public_id: &str,
        wait: Option<&dyn Fn(Duration)>,
    ) -> Result<DeckDetail, Box<dyn Error>> {
        fetch_delay();
        let resp = Self::send_with_retry(
            &Self::client(),
            &format!("https://api.moxfield.com/v3/decks/all/{public_id}"),
            wait,
        )?;
        let status = resp.status();
        if status != 200 {
            let text = resp.text().unwrap_or_default();
            return Err(format!(
                "Moxfield API error {status} fetching deck '{public_id}': {text:.200}"
            )
            .into());
        }
        let raw: MoxRawDeckDetail = resp.json()?;

        let mut cards = Vec::new();
        for (_key, entry) in &raw.boards.commanders.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
                rarity: entry.card.rarity.clone(),
            });
        }
        for (_key, entry) in &raw.boards.companions.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
                rarity: entry.card.rarity.clone(),
            });
        }
        for (_key, entry) in &raw.boards.mainboard.cards {
            cards.push(DeckCard {
                name: entry.card.name.clone(),
                set: entry.card.set.to_uppercase(),
                cn: clean_collector_number(&entry.card.collector_number),
                quantity: entry.quantity,
                rarity: entry.card.rarity.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fmt_roundtrip_matches_api_values() {
        for fmt in ALL_FORMATS {
            let slug = fmt.to_string().to_lowercase();
            let back = MoxfieldFormat::from_str(&slug);
            assert_eq!(back.to_string().to_lowercase(), slug, "fmt {slug}");
            assert!(!slug.contains(' '), "fmt {slug} must not contain spaces");
            assert!(!slug.is_empty());
        }
    }

    #[test]
    fn commander_is_last() {
        assert_eq!(ALL_FORMATS.last(), Some(&MoxfieldFormat::Commander));
        assert!(
            ALL_FORMATS
                .windows(2)
                .all(|w| w[0] != MoxfieldFormat::Commander)
        );
    }
}
