use std::collections::HashMap;
use std::error::Error;
use std::fs::read_to_string;
use std::mem::take;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::spawn;

use rayon::prelude::*;
use rusqlite::{Row, ToSql};
use serde::{Deserialize, Serialize};

use crate::arena_legal::{ArenaFormat, ArenaLegal, LegalityStatus};
use crate::card::{CardEntry, is_basic_land_name, normalize_name};
use crate::db::{Db, DeckInfo};

pub const COLLECTION_PATH: &str =
    r"C:\dev\mtga-collection-extractor\data\output\mtga_collection.json";

type SetCnMap = HashMap<(String, String), u32>;
type NameMap = HashMap<String, u32>;

// ── Collection ───────────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct Collection {
    pub path: String,
    set_cn: SetCnMap,
    by_name: NameMap,
    pub unique_entries: usize,
    pub total_cards: u32,
    pub cards: Vec<CardEntry>,
}

impl Collection {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, Box<dyn Error>> {
        let path_str = path.as_ref().display().to_string();
        let data = read_to_string(path.as_ref())?;
        Ok(Self::from_json(path_str, &data)?)
    }

    pub fn from_json(path: String, data: &str) -> Result<Self, Box<dyn Error>> {
        let cards = CardEntry::from_collection_json(data)?;
        let mut set_cn = SetCnMap::new();
        let mut by_name = NameMap::new();
        let mut total_cards = 0u32;
        let unique_entries = cards.len();
        for entry in &cards {
            let key = (entry.set.to_uppercase(), entry.cn.clone());
            *set_cn.entry(key).or_insert(0) += entry.count;
            let norm = normalize_name(&entry.name);
            *by_name.entry(norm).or_insert(0) += entry.count;
            total_cards = total_cards.saturating_add(entry.count);
        }
        Ok(Self {
            path,
            set_cn,
            by_name,
            unique_entries,
            total_cards,
            cards,
        })
    }

    pub fn owned(&self, card: &CardEntry) -> OwnedInfo {
        let norm = normalize_name(&card.name);
        self.owned_norm(card, &norm)
    }

    pub fn owned_norm(&self, card: &CardEntry, norm: &str) -> OwnedInfo {
        let key = (card.set.to_uppercase(), card.cn.clone());
        let from_set = self.set_cn.get(&key).copied().unwrap_or(0);
        let from_name = self.by_name.get(norm).copied().unwrap_or(0);
        let avail = from_set.max(from_name);
        let owned = avail.min(card.count);
        let via = if from_set > 0 && from_set >= from_name {
            "set"
        } else if from_name > 0 {
            "name"
        } else {
            ""
        };
        OwnedInfo {
            from_set,
            from_name,
            owned,
            avail,
            via,
        }
    }
}

pub struct OwnedInfo {
    pub from_set: u32,
    pub from_name: u32,
    pub owned: u32,
    pub avail: u32,
    pub via: &'static str,
}

// ── Scan parameters & results ────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanParams {
    pub db_path: String,
    pub collection_path: String,
    pub min: f64,
    pub min_size: Option<u32>,
    pub name: Option<String>,
    pub cards: Vec<String>,
    pub allow_errors: bool,
    pub skip_arena: bool,
}

impl ScanParams {
    pub fn new(db_path: impl Into<String>, collection_path: impl Into<String>) -> Self {
        Self {
            db_path: db_path.into(),
            collection_path: collection_path.into(),
            min: 0.75,
            min_size: None,
            name: None,
            cards: Vec::new(),
            allow_errors: true,
            skip_arena: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaCompat {
    pub historic_legal: bool,
    pub timeless_legal: bool,
    pub brawl_legal: bool,
    pub not_in_arena: u32,
    pub banned: u32,
    pub not_legal: u32,
}

impl Default for ArenaCompat {
    fn default() -> Self {
        Self {
            historic_legal: true,
            timeless_legal: true,
            brawl_legal: true,
            not_in_arena: 0,
            banned: 0,
            not_legal: 0,
        }
    }
}

impl ArenaCompat {
    pub fn has_errors(&self) -> bool {
        self.not_in_arena > 0 || self.banned > 0 || self.not_legal > 0
    }

    pub fn issues_text(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.not_in_arena > 0 {
            parts.push(format!("{} not in arena", self.not_in_arena));
        }
        if self.banned > 0 {
            parts.push(format!("{} banned", self.banned));
        }
        if self.not_legal > 0 {
            parts.push(format!("{} not legal", self.not_legal));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(", "))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckMatch {
    pub provider_id: String,
    pub name: String,
    pub format: String,
    pub url: String,
    pub source: Option<String>,
    pub owned: u32,
    pub total: u32,
    pub unique_names: u32,
    pub arena: ArenaCompat,
    #[serde(default)]
    pub arena_checked: bool,
}

impl DeckMatch {
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.owned as f64 / self.total as f64
        }
    }

    pub fn is_mana_deck(&self) -> bool {
        self.unique_names > 0
            && (self.total as f64 / self.unique_names as f64) >= 6.0
            && self.total >= 60
    }

    pub fn is_small(&self) -> bool {
        self.total < 60
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ScanEvent {
    Progress {
        phase: String,
        processed: u64,
        total: u64,
    },
    Batch {
        matches: Vec<DeckMatch>,
    },
    Warning {
        message: String,
    },
    Error {
        message: String,
    },
    Done {
        total_matches: u64,
    },
    Cancelled,
}

// ── Arena checks ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardArenaInfo {
    pub name: String,
    pub status: String,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckArenaResult {
    pub compat: ArenaCompat,
    pub cards: Vec<CardArenaInfo>,
}

/// Check a set of deck cards across Historic / Timeless / Brawl in one pass.
pub fn check_cards_arena_detailed(engine: &ArenaLegal, cards: &[CardEntry]) -> DeckArenaResult {
    let formats = [
        ArenaFormat::Historic,
        ArenaFormat::Timeless,
        ArenaFormat::Brawl,
    ];

    let mut card_worst: HashMap<String, (u32, LegalityStatus, bool)> = HashMap::new();
    let mut historic_legal = true;
    let mut timeless_legal = true;
    let mut brawl_legal = true;

    for card in cards {
        let checks = engine.check_card_all_formats(&card.name, card.count, &formats);
        for (fmt_idx, check) in checks.iter().enumerate() {
            match fmt_idx {
                0 => {
                    historic_legal =
                        historic_legal && matches!(check.legality, LegalityStatus::Legal)
                }
                1 => {
                    timeless_legal =
                        timeless_legal && matches!(check.legality, LegalityStatus::Legal)
                }
                2 => brawl_legal = brawl_legal && matches!(check.legality, LegalityStatus::Legal),
                _ => {}
            }

            let entry = card_worst.entry(check.name.clone()).or_insert((
                check.count,
                check.legality.clone(),
                check.available_on_arena,
            ));
            let worse = worse_status(&entry.1, &check.legality);
            entry.1 = worse;
            entry.2 = entry.2 && check.available_on_arena;
        }
    }

    let mut not_in_arena = 0u32;
    let mut banned = 0u32;
    let mut not_legal = 0u32;
    let mut info: Vec<CardArenaInfo> = Vec::with_capacity(card_worst.len());
    for (name, (_, status, available)) in &card_worst {
        match status {
            LegalityStatus::NotFound => not_in_arena += 1,
            LegalityStatus::NotLegal if !available => not_in_arena += 1,
            LegalityStatus::NotLegal => not_legal += 1,
            LegalityStatus::Banned => banned += 1,
            _ => {}
        }
        let status_text = if !available && matches!(status, LegalityStatus::NotFound) {
            "Not on Arena".to_string()
        } else {
            status.to_string()
        };
        info.push(CardArenaInfo {
            name: name.clone(),
            status: status_text,
            available: *available,
        });
    }
    info.sort_by(|a, b| a.name.cmp(&b.name));

    DeckArenaResult {
        compat: ArenaCompat {
            historic_legal,
            timeless_legal,
            brawl_legal,
            not_in_arena,
            banned,
            not_legal,
        },
        cards: info,
    }
}

fn worse_status(current: &LegalityStatus, next: &LegalityStatus) -> LegalityStatus {
    use LegalityStatus::*;
    match (current, next) {
        (_, Banned) => Banned,
        (Banned, _) => Banned,
        (_, NotFound) => NotFound,
        (NotFound, _) => NotFound,
        (_, NotLegal) => NotLegal,
        (NotLegal, _) => NotLegal,
        _ => Legal,
    }
}

pub fn check_cards_arena(engine: &ArenaLegal, cards: &[CardEntry]) -> ArenaCompat {
    check_cards_arena_detailed(engine, cards).compat
}

// ── Deck detail ──────────────────────────────────────────────────────────────

fn rarity_bucket(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "common" | "c" => Some("common"),
        "uncommon" | "u" => Some("uncommon"),
        "rare" | "r" => Some("rare"),
        "mythic" | "mythic rare" | "mythic_rare" | "m" => Some("mythic"),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckCardRow {
    pub name: String,
    pub set: String,
    pub cn: String,
    pub need: u32,
    pub owned: u32,
    pub via: String,
    pub complete: bool,
    #[serde(default)]
    pub rarity: String,
}

/// Arena wildcards needed to craft missing non-basic cards, split by Arena rarity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WildcardNeeds {
    pub common: u32,
    pub uncommon: u32,
    pub rare: u32,
    pub mythic: u32,
    pub unknown: u32,
}

impl WildcardNeeds {
    pub fn total(&self) -> u32 {
        self.common + self.uncommon + self.rare + self.mythic + self.unknown
    }

    fn add(&mut self, rarity: &str, count: u32) {
        match rarity.trim().to_ascii_lowercase().as_str() {
            "common" | "c" => self.common += count,
            "uncommon" | "u" => self.uncommon += count,
            "rare" | "r" => self.rare += count,
            "mythic" | "mythic rare" | "mythic_rare" | "m" => self.mythic += count,
            _ => self.unknown += count,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeckOwnership {
    pub provider_id: String,
    pub name: String,
    pub format: String,
    pub url: String,
    pub source: Option<String>,
    pub cards: Vec<DeckCardRow>,
    pub owned_total: u32,
    pub need_total: u32,
}

impl DeckOwnership {
    pub fn ratio(&self) -> f64 {
        if self.need_total == 0 {
            0.0
        } else {
            self.owned_total as f64 / self.need_total as f64
        }
    }

    pub fn wildcard_needs(&self) -> WildcardNeeds {
        let mut needs = WildcardNeeds::default();
        for card in &self.cards {
            let missing = card.need.saturating_sub(card.owned);
            if missing == 0 || is_basic_land_name(&card.name) {
                continue;
            }
            needs.add(&card.rarity, missing);
        }
        needs
    }

    pub fn has_missing_rarities(&self) -> bool {
        self.cards.iter().any(|card| {
            card.need > card.owned
                && !is_basic_land_name(&card.name)
                && rarity_bucket(&card.rarity).is_none()
        })
    }

    pub fn build(deck: &DeckInfo, cards: &[CardEntry], collection: &Collection) -> Self {
        let mut rows = Vec::with_capacity(cards.len());
        let mut owned_total = 0u32;
        let mut need_total = 0u32;
        for card in cards {
            let info = collection.owned(card);
            owned_total += info.owned;
            need_total += card.count;
            rows.push(DeckCardRow {
                name: card.name.clone(),
                set: card.set.clone(),
                cn: card.cn.clone(),
                need: card.count,
                owned: info.owned,
                via: info.via.to_string(),
                complete: info.owned >= card.count,
                rarity: card.rarity.trim().to_ascii_lowercase(),
            });
        }
        Self {
            provider_id: deck.provider_id.clone(),
            name: deck.name.clone(),
            format: deck.format.clone(),
            url: deck.url(),
            source: deck.source.clone(),
            cards: rows,
            owned_total,
            need_total,
        }
    }
}

// ── Scan ─────────────────────────────────────────────────────────────────────

struct ScoreInput<'a> {
    provider_id: &'a str,
    cards: &'a [CardEntry],
    collection: &'a Collection,
    norm_cache: &'a HashMap<String, String>,
    normalized_card_filters: &'a [String],
    name_filter: &'a Option<String>,
    min_size: Option<u32>,
    decks_by_id: &'a HashMap<&'a str, &'a DeckInfo>,
}

fn score_deck(input: ScoreInput<'_>) -> Option<DeckMatch> {
    let deck = input.decks_by_id.get(input.provider_id)?;

    if let Some(n) = input.name_filter {
        if !deck.name.to_lowercase().contains(&n.to_lowercase()) {
            return None;
        }
    }

    if !input.normalized_card_filters.is_empty() {
        for nf in input.normalized_card_filters {
            let found = input.cards.iter().any(|c| {
                let norm = input
                    .norm_cache
                    .get(&c.name)
                    .map(|s| s.as_str())
                    .unwrap_or(&c.name);
                norm.contains(nf.as_str())
            });
            if !found {
                return None;
            }
        }
    }

    let total: u32 = input
        .cards
        .iter()
        .map(|c| c.count)
        .fold(0u32, |a, b| a.saturating_add(b));
    if total < 30 {
        return None;
    }
    if let Some(ms) = input.min_size {
        if total < ms {
            return None;
        }
    }

    let unique_names = input.cards.len() as u32;
    let url = deck.url();
    let owned: u32 = input
        .cards
        .iter()
        .map(|c| {
            let norm = input
                .norm_cache
                .get(&c.name)
                .map(|s| s.as_str())
                .unwrap_or(&c.name);
            input.collection.owned_norm(c, norm).owned
        })
        .fold(0u32, |a, b| a.saturating_add(b));

    Some(DeckMatch {
        provider_id: input.provider_id.to_string(),
        name: deck.name.clone(),
        format: deck.format.clone(),
        url,
        source: deck.source.clone(),
        owned,
        total,
        unique_names,
        arena: ArenaCompat::default(),
        arena_checked: false,
    })
}

/// Full scan of the deck database against a collection.
///
/// Emits progress, candidate batches (fast pass, `arena_checked = false`) and
/// then arena-legality update batches (`arena_checked = true`) unless
/// `params.skip_arena` is set. Checks `cancel` regularly; never blocks on a
/// single huge result set.
pub fn run_scan(
    params: &ScanParams,
    cancel: std::sync::Arc<AtomicBool>,
    emit: &(dyn Fn(ScanEvent) + Send + Sync),
) -> Result<(), String> {
    let collection = Collection::load(&params.collection_path).map_err(|e| {
        format!(
            "Failed to load collection '{}': {e}",
            params.collection_path
        )
    })?;

    let db = Db::open_readonly(&params.db_path).map_err(|e| e.to_string())?;

    let decks = db.get_all_decks().map_err(|e| e.to_string())?;
    let total_decks = decks.len() as u64;
    emit(ScanEvent::Progress {
        phase: "Scoring".into(),
        processed: 0,
        total: total_decks,
    });

    let norm_cache = db.load_normalized_names().map_err(|e| e.to_string())?;
    let normalized_card_filters: Vec<String> =
        params.cards.iter().map(|c| normalize_name(c)).collect();

    let mut card_filter_ids: Vec<Vec<i64>> = Vec::new();
    for nf in &normalized_card_filters {
        let ids = db.card_ids_matching_name(nf).map_err(|e| e.to_string())?;
        if ids.is_empty() {
            emit(ScanEvent::Batch { matches: vec![] });
            emit(ScanEvent::Done { total_matches: 0 });
            return Ok(());
        }
        card_filter_ids.push(ids);
    }

    // Build the deck filter once, both for the progress denominator and for
    // the producer query, so the scoring gauge reaches 100% even when a name,
    // size or required-card filter is active.
    let mut count_parts: Vec<String> = Vec::new();
    let mut count_params: Vec<Box<dyn ToSql>> = Vec::new();
    if card_filter_ids.is_empty() {
        if let Some(n) = &params.name {
            count_parts.push(
                "dc.deck_id IN (SELECT provider_id FROM decks WHERE lower(name) LIKE lower(?))"
                    .to_string(),
            );
            count_params.push(Box::new(format!("%{}%", n)));
        }
        if let Some(ms) = params.min_size {
            count_parts.push(
                "dc.deck_id IN (SELECT provider_id FROM decks WHERE total_cards >= ?)".to_string(),
            );
            count_params.push(Box::new(ms as i64));
        }
    }
    for ids in &card_filter_ids {
        let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        count_parts.push(format!(
            "dc.deck_id IN (SELECT DISTINCT deck_id FROM deck_cards WHERE card_id IN ({}))",
            placeholders
        ));
        for id in ids {
            count_params.push(Box::new(*id));
        }
    }

    let scored_total = if count_parts.is_empty() {
        decks.len() as u64
    } else {
        let mut count_sql = String::from(
            "SELECT COUNT(DISTINCT dc.deck_id) FROM deck_cards dc JOIN cards c ON c.id = dc.card_id",
        );
        count_sql.push_str(" WHERE ");
        count_sql.push_str(&count_parts.join(" AND "));
        let refs: Vec<&dyn ToSql> = count_params.iter().map(|p| p.as_ref()).collect();
        db.connection()
            .query_row(&count_sql, refs.as_slice(), |r| r.get::<_, i64>(0))
            .map(|n| n.max(0) as u64)
            .unwrap_or(0)
    };

    let total_decks = if scored_total > 0 {
        scored_total
    } else {
        decks.len() as u64
    };

    let decks_by_id: HashMap<&str, &DeckInfo> =
        decks.iter().map(|d| (d.provider_id.as_str(), d)).collect();

    let (tx, rx) = sync_channel::<(String, Vec<CardEntry>)>(100);

    let producer_path = params.db_path.clone();
    let producer_cancel = cancel.clone();
    let params_name = params.name.clone();
    let params_min_size = params.min_size;
    let producer = spawn(move || -> Result<(), String> {
        let pdb = Db::open_readonly(&producer_path).map_err(|e| e.to_string())?;

        // Rebuild the same filter inside the worker thread; boxed SQL params are
        // not Send, so they cannot be moved across the thread boundary.
        let mut filter_parts: Vec<String> = Vec::new();
        let mut filter_params: Vec<Box<dyn ToSql>> = Vec::new();
        if card_filter_ids.is_empty() {
            if let Some(n) = &params_name {
                filter_parts.push(
                    "dc.deck_id IN (SELECT provider_id FROM decks WHERE lower(name) LIKE lower(?))"
                        .to_string(),
                );
                filter_params.push(Box::new(format!("%{}%", n)));
            }
            if let Some(ms) = params_min_size {
                filter_parts.push(
                    "dc.deck_id IN (SELECT provider_id FROM decks WHERE total_cards >= ?)"
                        .to_string(),
                );
                filter_params.push(Box::new(ms as i64));
            }
        }
        for ids in &card_filter_ids {
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            filter_parts.push(format!(
                "dc.deck_id IN (SELECT DISTINCT deck_id FROM deck_cards WHERE card_id IN ({}))",
                placeholders
            ));
            for id in ids {
                filter_params.push(Box::new(*id));
            }
        }

        let mut sql = String::from(
            "SELECT dc.deck_id, c.name, c.\"set\", c.cn, dc.count FROM deck_cards dc
             JOIN cards c ON c.id = dc.card_id",
        );
        if !filter_parts.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&filter_parts.join(" AND "));
        }
        sql.push_str(" ORDER BY dc.deck_id");

        let param_refs: Vec<&dyn ToSql> = filter_params.iter().map(|p| p.as_ref()).collect();

        let mut stmt = pdb.connection().prepare(&sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(param_refs.as_slice(), |row: &Row<'_>| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i32>(4)?.max(0) as u32,
                ))
            })
            .map_err(|e| e.to_string())?;

        let mut cur_id = String::new();
        let mut cur_cards: Vec<CardEntry> = Vec::new();

        for row in rows {
            if producer_cancel.load(Ordering::Relaxed) {
                break;
            }
            let (deck_id, name, set_code, cn, count) = row.map_err(|e| e.to_string())?;
            if deck_id == cur_id {
                cur_cards.push(CardEntry::new(name, set_code, cn, count));
            } else {
                if !cur_cards.is_empty() {
                    let prev_id = take(&mut cur_id);
                    let cards = take(&mut cur_cards);
                    if tx.send((prev_id, cards)).is_err() {
                        break;
                    }
                }
                cur_id = deck_id;
                cur_cards.push(CardEntry::new(name, set_code, cn, count));
            }
        }

        if !cur_cards.is_empty() && !producer_cancel.load(Ordering::Relaxed) {
            tx.send((cur_id, cur_cards)).ok();
        }

        Ok(())
    });

    let processed = AtomicU64::new(0);
    let last_progress_percent = AtomicU64::new(0);
    let filter_cancel = cancel.clone();
    let mut candidates: Vec<DeckMatch> = rx
        .into_iter()
        .par_bridge()
        .filter_map(|(deck_id, cards)| {
            if filter_cancel.load(Ordering::Relaxed) {
                return None;
            }
            let done = processed.fetch_add(1, Ordering::Relaxed) + 1;
            let percent = if total_decks == 0 {
                100
            } else {
                ((done as u128 * 100) / total_decks as u128).min(100) as u64
            };
            let prev = last_progress_percent.load(Ordering::Relaxed);
            if percent > prev
                && last_progress_percent
                    .compare_exchange(prev, percent, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                emit(ScanEvent::Progress {
                    phase: "Scoring".into(),
                    processed: done,
                    total: total_decks,
                });
            }
            score_deck(ScoreInput {
                provider_id: &deck_id,
                cards: &cards,
                collection: &collection,
                norm_cache: &norm_cache,
                normalized_card_filters: &normalized_card_filters,
                name_filter: &params.name,
                min_size: params.min_size,
                decks_by_id: &decks_by_id,
            })
        })
        .collect();

    match producer.join() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => return Err("producer thread panicked".into()),
    }

    if cancel.load(Ordering::Relaxed) {
        emit(ScanEvent::Cancelled);
        return Ok(());
    }

    emit(ScanEvent::Progress {
        phase: "Scoring".into(),
        processed: processed.load(Ordering::Relaxed),
        total: total_decks,
    });

    candidates.sort_by(|a, b| {
        b.ratio()
            .partial_cmp(&a.ratio())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    candidates.retain(|m| m.ratio() >= params.min);
    let match_count = candidates.len() as u64;

    for chunk in candidates.chunks(250) {
        emit(ScanEvent::Batch {
            matches: chunk.to_vec(),
        });
    }

    if candidates.is_empty() || params.skip_arena {
        emit(ScanEvent::Done {
            total_matches: match_count,
        });
        return Ok(());
    }

    emit(ScanEvent::Progress {
        phase: "Arena".into(),
        processed: 0,
        total: match_count,
    });

    let engine = match ArenaLegal::load(false) {
        Ok(engine) => engine,
        Err(e) => {
            emit(ScanEvent::Warning {
                message: format!("Arena check unavailable: {e}"),
            });
            emit(ScanEvent::Done {
                total_matches: match_count,
            });
            return Ok(());
        }
    };

    let mut arena_processed = 0u64;
    let chunk_size = 1000usize;
    for chunk in candidates.chunks(chunk_size) {
        if cancel.load(Ordering::Relaxed) {
            emit(ScanEvent::Cancelled);
            return Ok(());
        }
        let ids: Vec<&str> = chunk.iter().map(|c| c.provider_id.as_str()).collect();
        let cards_for_arena = db.deck_cards_by_ids(&ids).map_err(|e| e.to_string())?;

        let updated: Vec<DeckMatch> = chunk
            .par_iter()
            .filter_map(|c| {
                if cancel.load(Ordering::Relaxed) {
                    return None;
                }
                let cards = cards_for_arena.get(&c.provider_id)?;
                let compat = check_cards_arena(&engine, cards);
                let mut m = c.clone();
                m.arena = compat;
                m.arena_checked = true;
                Some(m)
            })
            .collect();

        arena_processed += chunk.len() as u64;
        if !updated.is_empty() {
            emit(ScanEvent::Batch { matches: updated });
        }
        emit(ScanEvent::Progress {
            phase: "Arena".into(),
            processed: arena_processed,
            total: match_count,
        });
    }

    if cancel.load(Ordering::Relaxed) {
        emit(ScanEvent::Cancelled);
        return Ok(());
    }

    emit(ScanEvent::Done {
        total_matches: match_count,
    });
    Ok(())
}

/// Spawn a scan on a background thread, forwarding events to `tx`.
/// Returns a cancellation flag for the scan.
pub fn spawn_scan(
    params: ScanParams,
    tx: std::sync::mpsc::Sender<ScanEvent>,
) -> std::sync::Arc<AtomicBool> {
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let cancel_clone = cancel.clone();
    spawn(move || {
        let emit_tx = std::sync::Mutex::new(tx.clone());
        let emit = move |event: ScanEvent| {
            let _ = emit_tx.lock().unwrap().send(event);
        };
        if let Err(e) = run_scan(&params, cancel_clone, &emit) {
            let _ = tx.send(ScanEvent::Error { message: e });
        }
    });
    cancel
}

/// Helper used by tests: quick synthetic collection.
#[cfg(test)]
pub fn test_collection(cards: &[CardEntry]) -> Collection {
    let mut set_cn = SetCnMap::new();
    let mut by_name = NameMap::new();
    let mut total_cards = 0;
    for entry in cards {
        let key = (entry.set.to_uppercase(), entry.cn.clone());
        *set_cn.entry(key).or_insert(0) += entry.count;
        *by_name.entry(normalize_name(&entry.name)).or_insert(0) += entry.count;
        total_cards += entry.count;
    }
    Collection {
        path: String::new(),
        set_cn,
        by_name,
        unique_entries: cards.len(),
        total_cards,
        cards: cards.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deck() -> DeckInfo {
        DeckInfo {
            provider_id: "d1".into(),
            name: "Test Deck".into(),
            format: "Standard".into(),
            source: Some("Moxfield".into()),
            total_cards: Some(20),
        }
    }

    #[test]
    fn wildcard_needs_counts_missing_cards_by_rarity_and_skips_basics() {
        let cards = vec![
            CardEntry::new("Lightning Bolt", "M10", "1", 4).with_rarity("common"),
            CardEntry::new("Counterspell", "MH2", "2", 4).with_rarity("uncommon"),
            CardEntry::new("Sol Ring", "CMD", "3", 2).with_rarity("rare"),
            CardEntry::new("Jace, the Mind Sculptor", "WWK", "4", 1).with_rarity("mythic"),
            CardEntry::new("Island", "WAR", "5", 10).with_rarity("common"),
            CardEntry::new("Complete Card", "SET", "6", 1).with_rarity("common"),
            CardEntry::new("Unknown Rarity", "SET", "7", 1),
        ];
        let collection = test_collection(&[
            CardEntry::new("Lightning Bolt", "M10", "1", 1),
            CardEntry::new("Complete Card", "SET", "6", 1),
        ]);
        let ownership = DeckOwnership::build(&deck(), &cards, &collection);
        let needs = ownership.wildcard_needs();
        assert_eq!(needs.common, 3);
        assert_eq!(needs.uncommon, 4);
        assert_eq!(needs.rare, 2);
        assert_eq!(needs.mythic, 1);
        assert_eq!(needs.unknown, 1);
        assert_eq!(needs.total(), 11);
        assert!(ownership.has_missing_rarities());
    }
}
