#![allow(dead_code)]

use serde::{Deserialize, Deserializer};
use serde_json::{Value, from_str};
use std::error::Error;
use std::fmt::{self, Display, Formatter};
use ureq::Agent;
use urlencoding::encode;

use crate::card::clean_collector_number;
use crate::share::{DeckCard, DeckDetail, DeckSource, DeckSummary};

fn null_as_empty<'de, D>(d: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct Delta {
    #[serde(default)]
    ops: Vec<DeltaOp>,
}

#[derive(Deserialize)]
struct DeltaOp {
    insert: DeltaInsert,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DeltaInsert {
    Text(String),
    Embed(DeltaEmbed),
}

#[derive(Deserialize)]
struct DeltaEmbed {
    image: Option<String>,
    video: Option<String>,
    formula: Option<String>,
}

#[derive(Debug)]
pub struct DeltaText(String);

impl<'de> Deserialize<'de> for DeltaText {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(d)?;
        let Ok(delta) = from_str::<Delta>(&raw) else {
            return Ok(DeltaText(raw));
        };
        let text: String = delta
            .ops
            .into_iter()
            .filter_map(|op| match op.insert {
                DeltaInsert::Text(s) => Some(s),
                _ => None,
            })
            .collect();
        Ok(DeltaText(text.trim().to_owned()))
    }
}

impl Display for DeltaText {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

const BASE_URL: &str = "https://archidekt.com/api/decks/v3/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeckFormat {
    Standard,
    Modern,
    Commander,
    Legacy,
    Vintage,
    Pauper,
    Custom,
    Pioneer,
    TinyLeaders,
    Oathbreaker,
    Peasant,
    Historic,
    Other(i32),
}

impl DeckFormat {
    pub fn id(self) -> i32 {
        match self {
            Self::Standard => 1,
            Self::Modern => 2,
            Self::Commander => 3,
            Self::Legacy => 4,
            Self::Vintage => 5,
            Self::Pauper => 6,
            Self::Custom => 7,
            Self::Pioneer => 8,
            Self::TinyLeaders => 9,
            Self::Oathbreaker => 10,
            Self::Peasant => 11,
            Self::Historic => 16,
            Self::Other(id) => id,
        }
    }

    pub fn from_id(id: i32) -> Self {
        match id {
            1 => Self::Standard,
            2 => Self::Modern,
            3 => Self::Commander,
            4 => Self::Legacy,
            5 => Self::Vintage,
            6 => Self::Pauper,
            7 => Self::Custom,
            8 => Self::Pioneer,
            9 => Self::TinyLeaders,
            10 => Self::Oathbreaker,
            11 => Self::Peasant,
            16 => Self::Historic,
            other => Self::Other(other),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "modern" => Some(Self::Modern),
            "commander" | "edh" => Some(Self::Commander),
            "legacy" => Some(Self::Legacy),
            "vintage" => Some(Self::Vintage),
            "pauper" => Some(Self::Pauper),
            "custom" | "no format" => Some(Self::Custom),
            "pioneer" => Some(Self::Pioneer),
            "tiny leaders" | "tinyleaders" => Some(Self::TinyLeaders),
            "oathbreaker" => Some(Self::Oathbreaker),
            "peasant" => Some(Self::Peasant),
            "historic" => Some(Self::Historic),
            _ => None,
        }
    }
}

impl Display for DeckFormat {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Standard => write!(f, "Standard"),
            Self::Modern => write!(f, "Modern"),
            Self::Commander => write!(f, "Commander"),
            Self::Legacy => write!(f, "Legacy"),
            Self::Vintage => write!(f, "Vintage"),
            Self::Pauper => write!(f, "Pauper"),
            Self::Custom => write!(f, "Custom"),
            Self::Pioneer => write!(f, "Pioneer"),
            Self::TinyLeaders => write!(f, "Tiny Leaders"),
            Self::Oathbreaker => write!(f, "Oathbreaker"),
            Self::Peasant => write!(f, "Peasant"),
            Self::Historic => write!(f, "Historic"),
            Self::Other(id) => write!(f, "Format({id})"),
        }
    }
}

impl<'de> Deserialize<'de> for DeckFormat {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        Ok(Self::from_id(i32::deserialize(d)?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "camelCase")]
pub enum OrderBy {
    CreatedAt,
    UpdatedAt,
    Name,
    Size,
    ViewCount,
}

impl OrderBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreatedAt => "createdAt",
            Self::UpdatedAt => "updatedAt",
            Self::Name => "name",
            Self::Size => "size",
            Self::ViewCount => "viewCount",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdhBracket {
    Low,
    Mid,
    High,
    Max,
    CeHp,
}

impl EdhBracket {
    pub fn id(self) -> u32 {
        match self {
            Self::Low => 1,
            Self::Mid => 2,
            Self::High => 3,
            Self::Max => 4,
            Self::CeHp => 5,
        }
    }

    pub fn from_id(id: u32) -> Option<Self> {
        match id {
            1 => Some(Self::Low),
            2 => Some(Self::Mid),
            3 => Some(Self::High),
            4 => Some(Self::Max),
            5 => Some(Self::CeHp),
            _ => None,
        }
    }
}

impl Display for EdhBracket {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Low => write!(f, "Low (1)"),
            Self::Mid => write!(f, "Mid (2)"),
            Self::High => write!(f, "High (3)"),
            Self::Max => write!(f, "Max (4)"),
            Self::CeHp => write!(f, "cEDH (5)"),
        }
    }
}

// raw API types (private — never exported)

#[derive(Debug, Deserialize)]
pub struct Owner {
    pub id: u64,
    pub username: String,
    pub avatar: String,
    #[serde(default)]
    pub moderator: bool,
    #[serde(rename = "pledgeLevel")]
    pub pledge_level: Option<u32>,
    #[serde(default)]
    pub roles: Vec<u32>,
}

#[derive(Debug, Deserialize)]
pub struct Colors {
    #[serde(rename = "W")]
    pub w: i32,
    #[serde(rename = "U")]
    pub u: i32,
    #[serde(rename = "B")]
    pub b: i32,
    #[serde(rename = "R")]
    pub r: i32,
    #[serde(rename = "G")]
    pub g: i32,
}

#[derive(Debug, Deserialize)]
pub struct Tag {
    pub id: u64,
    pub tag: u64,
    pub deck: u64,
    pub name: String,
    pub position: String,
}

#[derive(Debug, Deserialize)]
pub struct ArchDeck {
    pub id: i64,
    pub name: String,
    pub size: i32,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "deckFormat")]
    pub deck_format: DeckFormat,
    #[serde(rename = "edhBracket")]
    pub edh_bracket: Option<i32>,
    #[serde(default)]
    pub featured: String,
    #[serde(rename = "customFeatured", default)]
    pub custom_featured: String,
    #[serde(rename = "viewCount", default)]
    pub view_count: i32,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub unlisted: bool,
    #[serde(default)]
    pub theorycrafted: bool,
    pub game: Option<i32>,
    #[serde(default)]
    pub tags: Vec<Tag>,
    #[serde(rename = "parentFolderId")]
    pub parent_folder_id: Option<u64>,
    #[serde(rename = "parentFolderName")]
    pub parent_folder_name: Option<String>,
    #[serde(rename = "parentFolderCreatedAt")]
    pub parent_folder_created_at: Option<String>,
    #[serde(rename = "hasPrimer", default)]
    pub has_primer: bool,
    pub description: Option<String>,
    pub owner: Owner,
    pub colors: Colors,
    #[serde(rename = "cardPackage")]
    pub card_package: Option<String>,
    pub contest: Option<String>,
}

impl Display for ArchDeck {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "#{} {} [{}] size={} views={} by {}",
            self.id, self.name, self.deck_format, self.size, self.view_count, self.owner.username,
        )
    }
}

#[derive(Debug, Deserialize)]
struct ArchCardAutoResponse {
    #[serde(default)]
    results: Vec<ArchCardAutoEntry>,
}

#[derive(Debug, Deserialize)]
struct ArchCardAutoEntry {
    name: String,
}

#[derive(Debug, Deserialize)]
pub struct ArchDeckListResponse {
    pub count: i64,
    pub next: Option<String>,
    pub results: Vec<ArchDeck>,
}

#[derive(Debug, Deserialize)]
pub struct ArchDeckDetail {
    pub id: i64,
    pub name: String,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(rename = "deckFormat")]
    pub deck_format: DeckFormat,
    #[serde(rename = "edhBracket")]
    pub edh_bracket: Option<i32>,
    #[serde(default)]
    pub game: Option<i32>,
    pub description: DeltaText,
    #[serde(rename = "viewCount")]
    pub view_count: i64,
    pub featured: String,
    #[serde(rename = "customFeatured")]
    pub custom_featured: String,
    #[serde(rename = "hasPrimer")]
    pub has_primer: bool,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub unlisted: bool,
    #[serde(default)]
    pub theorycrafted: bool,
    pub points: i64,
    #[serde(rename = "userInput")]
    pub user_input: i64,
    pub owner: DeckOwner,
    #[serde(rename = "commentRoot")]
    pub comment_root: i64,
    pub editors: Option<Value>,
    #[serde(rename = "parentFolder")]
    pub parent_folder: i64,
    #[serde(default)]
    pub bookmarked: bool,
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(rename = "deckTags", default)]
    pub deck_tags: Vec<Value>,
    #[serde(rename = "playgroupDeckUrl")]
    pub playgroup_deck_url: Option<String>,
    #[serde(rename = "cardPackage")]
    pub card_package: Option<Value>,
    #[serde(default)]
    pub cards: Vec<ArchDeckCard>,
    #[serde(rename = "customCards", default)]
    pub custom_cards: Vec<Value>,
    #[serde(rename = "intentionallySkippedCardData", default)]
    pub intentionally_skipped_card_data: bool,
}

impl Display for ArchDeckDetail {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let short = if self.description.0.len() > 80 {
            format!("{}...", &self.description.0[..80])
        } else {
            self.description.0.clone()
        };
        write!(
            f,
            "#{} {} [{}] cards={} views={} by {}\n   {short}",
            self.id,
            self.name,
            self.deck_format,
            self.cards.len(),
            self.view_count,
            self.owner.username,
        )
    }
}

#[derive(Debug, Deserialize)]
pub struct DeckOwner {
    pub id: i64,
    pub username: String,
    pub avatar: String,
    pub frame: Option<String>,
    #[serde(rename = "ckAffiliate", default)]
    pub ck_affiliate: String,
    #[serde(rename = "tcgAffiliate", default)]
    pub tcg_affiliate: String,
    #[serde(rename = "referrerEnum")]
    pub referrer_enum: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Category {
    pub id: i64,
    pub name: String,
    #[serde(rename = "isPremier")]
    pub is_premier: bool,
    #[serde(rename = "includedInDeck")]
    pub included_in_deck: bool,
    #[serde(rename = "includedInPrice")]
    pub included_in_price: bool,
}

#[derive(Debug, Deserialize)]
pub struct ArchDeckCard {
    pub id: i64,
    #[serde(default)]
    pub categories: Option<Vec<String>>,
    pub companion: Option<bool>,
    #[serde(rename = "flippedDefault")]
    pub flipped_default: Option<bool>,
    pub label: String,
    pub modifier: String,
    pub quantity: i32,
    #[serde(rename = "customCmc")]
    pub custom_cmc: Option<f64>,
    #[serde(rename = "removedCategories")]
    pub removed_categories: Option<Vec<String>>,
    #[serde(rename = "createdAt")]
    pub created_at: String,
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
    #[serde(rename = "deletedAt")]
    pub deleted_at: Option<String>,
    pub notes: Option<String>,
    pub card: ArchCard,
}

#[derive(Debug, Deserialize)]
pub struct ArchCard {
    pub id: i64,
    pub artist: String,
    #[serde(rename = "tcgProductId")]
    pub tcg_product_id: i64,
    #[serde(rename = "ckFoilId")]
    pub ck_foil_id: Option<i64>,
    #[serde(rename = "ckNormalId")]
    pub ck_normal_id: Option<i64>,
    #[serde(rename = "cmEd")]
    pub cm_ed: Option<String>,
    #[serde(rename = "scgSku")]
    pub scg_sku: Option<String>,
    #[serde(rename = "scgFoilSku")]
    pub scg_foil_sku: Option<String>,
    #[serde(rename = "cardTraderSku")]
    pub card_trader_sku: Option<String>,
    #[serde(rename = "collectorNumber")]
    pub collector_number: String,
    pub multiverseid: i64,
    #[serde(rename = "mtgoFoilId")]
    pub mtgo_foil_id: i64,
    #[serde(rename = "mtgoNormalId")]
    pub mtgo_normal_id: i64,
    pub uid: String,
    #[serde(rename = "displayName")]
    pub display_name: Option<String>,
    #[serde(rename = "releasedAt")]
    pub released_at: Option<String>,
    #[serde(rename = "contentWarning")]
    pub content_warning: bool,
    pub edition: ArchEdition,
    #[serde(default)]
    pub flavor: String,
    #[serde(default)]
    pub games: Vec<Value>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(rename = "scryfallImageHash", default)]
    pub scryfall_image_hash: Option<String>,
    #[serde(default)]
    pub rarity: String,
    #[serde(rename = "oracleCard")]
    pub oracle_card: ArchOracleCard,
}

#[derive(Debug, Deserialize)]
pub struct ArchEdition {
    #[serde(rename = "editioncode")]
    pub code: String,
    #[serde(rename = "editionname")]
    pub name: String,
    #[serde(rename = "editiondate")]
    pub date: String,
    #[serde(rename = "editiontype")]
    pub edition_type: String,
    #[serde(rename = "mtgoCode")]
    pub mtgo_code: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ArchOracleCard {
    pub id: i64,
    pub cmc: f64,
    #[serde(rename = "colorIdentity", default)]
    pub color_identity: Vec<String>,
    #[serde(default)]
    pub colors: Vec<String>,
    #[serde(rename = "edhrecRank")]
    pub edhrec_rank: Option<i64>,
    #[serde(default)]
    pub faces: Vec<Value>,
    pub layout: String,
    pub uid: String,
    pub legalities: ArchLegalities,
    #[serde(rename = "manaCost", default)]
    pub mana_cost: String,
    #[serde(rename = "manaProduction", default)]
    pub mana_production: ArchManaProduction,
    pub name: String,
    #[serde(default)]
    pub power: String,
    pub salt: Option<f64>,
    #[serde(rename = "subTypes", default)]
    pub sub_types: Vec<String>,
    #[serde(rename = "superTypes", default)]
    pub super_types: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub tokens: Vec<Value>,
    #[serde(default)]
    pub toughness: String,
    pub types: Vec<String>,
    pub loyalty: Option<String>,
    #[serde(rename = "canlanderPoints")]
    pub canlander_points: Option<i64>,
    #[serde(rename = "isPDHCommander")]
    pub is_pdh_commander: bool,
    #[serde(rename = "defaultCategory")]
    pub default_category: Option<String>,
    #[serde(rename = "gameChanger")]
    pub game_changer: bool,
    #[serde(rename = "extraTurns")]
    pub extra_turns: bool,
    pub tutor: bool,
    #[serde(rename = "massLandDenial")]
    pub mass_land_denial: bool,
    #[serde(rename = "twoCardComboSingelton")]
    pub two_card_combo_singelton: bool,
    #[serde(rename = "twoCardComboIds", default)]
    pub two_card_combo_ids: Vec<Value>,
    #[serde(rename = "atomicCombos", default)]
    pub atomic_combos: Vec<Value>,
    #[serde(rename = "potentialCombos", default)]
    pub potential_combos: Vec<Value>,
    #[serde(default)]
    pub lang: String,
}

#[derive(Debug, Deserialize)]
pub struct ArchLegalities {
    #[serde(default)]
    pub alchemy: String,
    #[serde(default)]
    pub legacy: String,
    #[serde(rename = "oldschool", default)]
    pub old_school: String,
    #[serde(default)]
    pub modern: String,
    #[serde(default)]
    pub vintage: String,
    #[serde(default)]
    pub oathbreaker: String,
    #[serde(rename = "1v1", default)]
    pub v1v1: String,
    #[serde(rename = "historicbrawl", default)]
    pub historic_brawl: String,
    #[serde(
        rename = "competitivebrawl",
        default,
        deserialize_with = "null_as_empty"
    )]
    pub competitive_brawl: String,
    #[serde(default)]
    pub premodern: String,
    #[serde(default)]
    pub historic: String,
    #[serde(default)]
    pub commander: String,
    #[serde(rename = "paupercommander", default)]
    pub pauper_commander: String,
    #[serde(default)]
    pub gladiator: String,
    pub explorer: Option<String>,
    #[serde(default)]
    pub brawl: String,
    #[serde(default)]
    pub penny: String,
    #[serde(default)]
    pub pioneer: String,
    #[serde(default)]
    pub duel: String,
    #[serde(default)]
    pub pauper: String,
    #[serde(default)]
    pub standard: String,
    #[serde(default)]
    pub future: String,
    #[serde(default)]
    pub predh: String,
    #[serde(default)]
    pub timeless: String,
    #[serde(default)]
    pub canlander: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ArchManaProduction {
    #[serde(rename = "W")]
    pub w: Option<i32>,
    #[serde(rename = "U")]
    pub u: Option<i32>,
    #[serde(rename = "B")]
    pub b: Option<i32>,
    #[serde(rename = "R")]
    pub r: Option<i32>,
    #[serde(rename = "G")]
    pub g: Option<i32>,
    #[serde(rename = "C")]
    pub c: Option<i32>,
}

pub struct DeckQuery {
    pub card_name: Option<String>,
    pub deck_name: Option<String>,
    pub format: Option<DeckFormat>,
    pub order_by: Option<OrderBy>,
    pub limit: Option<u32>,
}

impl Default for DeckQuery {
    fn default() -> Self {
        Self {
            card_name: None,
            deck_name: None,
            format: None,
            order_by: None,
            limit: None,
        }
    }
}

pub struct ArchidektAPI;

impl ArchidektAPI {
    /// Search Archidekt's own card-name autocomplete endpoint.
    pub fn search_card_names(query: &str) -> Result<Vec<String>, Box<dyn Error>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!(
            "https://archidekt.com/api/cards/auto/?string={}",
            encode(query)
        );
        let body = Agent::new_with_defaults()
            .get(&url)
            .header("Accept", "application/json")
            .call()?
            .body_mut()
            .read_to_string()?;
        let response: ArchCardAutoResponse = from_str(&body)?;
        Ok(response
            .results
            .into_iter()
            .map(|entry| entry.name)
            .collect())
    }

    pub fn find_decks(query: &DeckQuery) -> Result<Vec<DeckSummary>, Box<dyn Error>> {
        let agent = Agent::new_with_defaults();
        let mut url = BASE_URL.to_owned();
        let mut decks = Vec::new();
        let limit = query.limit.unwrap_or(u32::MAX) as usize;

        loop {
            let mut request = agent.get(&*url);
            if decks.is_empty() {
                if let Some(ref name) = query.card_name {
                    request = request.query("cardName", name);
                }
                if let Some(ref name) = query.deck_name {
                    request = request.query("name", name);
                }
                if let Some(fmt) = query.format {
                    request = request.query("deckFormat", &fmt.id().to_string());
                }
                if let Some(order) = query.order_by {
                    request = request.query("orderBy", order.as_str());
                }
            }

            let body = request
                .header("Accept", "application/json")
                .call()?
                .body_mut()
                .read_to_string()?;
            let page: ArchDeckListResponse = from_str(&body)?;
            let remaining = limit - decks.len();
            if remaining == 0 || page.results.is_empty() {
                break;
            }
            decks.extend(
                page.results
                    .into_iter()
                    .take(remaining)
                    .map(|d| DeckSummary {
                        id: d.id.to_string(),
                        name: d.name,
                        format: d.deck_format.to_string(),
                        size: d.size as u32,
                        view_count: d.view_count as u32,
                        owner: d.owner.username,
                        created_at: d.created_at,
                        updated_at: d.updated_at,
                        public_url: format!("https://archidekt.com/decks/{}", d.id),
                    }),
            );

            match page.next {
                Some(next_url) if decks.len() < limit => url = next_url,
                _ => break,
            }
        }
        Ok(decks)
    }

    pub fn fetch_deck(id: i64) -> Result<DeckDetail, Box<dyn Error>> {
        let body = Agent::new_with_defaults()
            .get(&format!("https://archidekt.com/api/decks/{id}/"))
            .header("Accept", "application/json")
            .call()?
            .body_mut()
            .read_to_string()?;
        let deck: ArchDeckDetail = from_str(&body)?;
        let cards: Vec<DeckCard> = deck
            .cards
            .iter()
            .map(|c| DeckCard {
                name: c.card.oracle_card.name.clone(),
                set: c.card.edition.code.to_uppercase(),
                cn: clean_collector_number(&c.card.collector_number),
                quantity: c.quantity.max(0) as u32,
                rarity: c.card.rarity.clone(),
            })
            .collect();

        Ok(DeckDetail {
            provider_id: deck.id.to_string(),
            name: deck.name,
            description: deck.description.to_string(),
            format: deck.deck_format.to_string(),
            view_count: deck.view_count as u32,
            owner: deck.owner.username,
            created_at: deck.created_at,
            updated_at: deck.updated_at,
            source: DeckSource::Arch,
            cards,
        })
    }
}
