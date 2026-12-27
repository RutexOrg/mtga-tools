use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::api::archidekt::{ArchidektAPI, DeckFormat, DeckQuery, OrderBy};
use crate::api::moxfield::{
    MoxfieldAPI, MoxfieldFormat, MoxfieldQuery, MoxfieldRandomSampler, SortDirection, SortType,
};
use crate::db::Db;
use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchSource {
    Archidekt,
    Moxfield,
}

impl SearchSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Archidekt => "Archidekt",
            Self::Moxfield => "Moxfield",
        }
    }

    pub fn other(self) -> Self {
        match self {
            Self::Archidekt => Self::Moxfield,
            Self::Moxfield => Self::Archidekt,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchDeckStatus {
    Pending,
    Fetching,
    Saved,
    Skipped,
    Error(String),
}

impl SearchDeckStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Pending => "pending".into(),
            Self::Fetching => "fetching".into(),
            Self::Saved => "saved".into(),
            Self::Skipped => "in db".into(),
            Self::Error(_) => "error".into(),
        }
    }

    pub fn color(&self) -> Color {
        match self {
            Self::Pending => Color::Rgb(150, 150, 150),
            Self::Fetching => Color::Rgb(255, 200, 80),
            Self::Saved => Color::Rgb(120, 220, 120),
            Self::Skipped => Color::Rgb(120, 180, 255),
            Self::Error(_) => Color::Rgb(255, 100, 100),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDeckItem {
    pub id: String,
    pub name: String,
    pub format: String,
    pub size: u32,
    pub source: SearchSource,
    pub status: SearchDeckStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SearchEvent {
    Progress {
        found: u32,
        total: u32,
        fetched: u32,
        skipped: u32,
        message: String,
    },
    Waiting {
        remaining: u64,
        total: u64,
    },
    Found {
        decks: Vec<SearchDeckItem>,
    },
    DeckStatus {
        id: String,
        status: SearchDeckStatus,
    },
    Done {
        found: u32,
        fetched: u32,
        skipped: u32,
        cancelled: bool,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchJobParams {
    pub db_path: String,
    pub source: SearchSource,
    pub card_name: Option<String>,
    pub deck_name: Option<String>,
    pub formats: Vec<String>,
    pub limit: u32,
    pub force: bool,
    #[serde(default)]
    pub random: bool,
}


pub fn format_options(source: SearchSource) -> Vec<(&'static str, &'static str)> {
    let common: &[(&str, &str)] = &[
        ("standard", "Standard"), ("modern", "Modern"), ("commander", "Commander"),
        ("legacy", "Legacy"), ("vintage", "Vintage"), ("pauper", "Pauper"),
        ("pioneer", "Pioneer"), ("historic", "Historic"), ("oathbreaker", "Oathbreaker"),
    ];
    let extra: &[(&str, &str)] = match source {
        SearchSource::Archidekt => &[("tiny leaders", "Tiny Leaders"), ("peasant", "Peasant"), ("custom", "Custom")],
        SearchSource::Moxfield => &[("tinyleaders", "Tiny Leaders"), ("timeless", "Timeless"), ("historicbrawl", "Historic Brawl"), ("brawl", "Brawl"), ("alchemy", "Alchemy"), ("explorer", "Explorer"), ("premodern", "Premodern"), ("oldschool", "Oldschool"), ("pauperedh", "Pauper EDH"), ("gladiator", "Gladiator"), ("duelcommander", "Duel Commander"), ("conquest", "Conquest"), ("pennydreadful", "Penny Dreadful")],
    };
    common.iter().chain(extra.iter()).copied().collect()
}

pub fn format_label(source: SearchSource, key: &str) -> String {
    format_options(source).into_iter().find(|(k, _)| *k == key).map(|(_, l)| l.to_string()).unwrap_or_else(|| key.to_string())
}



pub fn run_search_job(
    params: SearchJobParams,
    cancel: Arc<AtomicBool>,
    generation: u64,
    tx: Sender<(u64, SearchEvent)>,
) {
    let send = |event: SearchEvent| {
        let _ = tx.send((generation, event));
    };

    let result = (|| -> Result<(u32, u32, u32, bool), String> {
        // Moxfield is rate-limited; pace card searches like the original CLI.
        if params.source == SearchSource::Moxfield {
            thread::sleep(Duration::from_millis(1100));
        }
        let db = Db::open(&params.db_path).map_err(|e| format!("Failed to open database: {e}"))?;

        let formats: Vec<Option<String>> = if params.formats.is_empty() {
            vec![None]
        } else {
            params.formats.iter().cloned().map(Some).collect()
        };
        if params.source == SearchSource::Archidekt {
            for format in formats.iter().flatten() {
                if DeckFormat::from_name(format).is_none() {
                    return Err(format!("Unknown Archidekt format '{format}'"));
                }
            }
        }

        let wait_cb = |d: Duration| {
            let mut remaining = d;
            while remaining > Duration::ZERO {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let secs_left = remaining.as_secs().max(1);
                let total_wait = d.as_secs().max(1);
                send(SearchEvent::Waiting {
                    remaining: secs_left,
                    total: total_wait,
                });
                let step = remaining.min(Duration::from_secs(1));
                thread::sleep(step);
                remaining = remaining.saturating_sub(step);
            }
        };

        let mox_card_id = if params.source == SearchSource::Moxfield {
            match params.card_name.as_deref() {
                Some(name) => match MoxfieldAPI::card_name_to_id(name, Some(&wait_cb)) {
                    Ok(id) => id,
                    Err(e) => {
                        if let Some(dirs) = directories::ProjectDirs::from("", "", "mtga-tools") {
                            let _ = std::fs::create_dir_all(dirs.data_dir());
                            let _ = std::fs::write(
                                dirs.data_dir().join("search-error.log"),
                                format!("card_name={name:?}\nerror={e}\n"),
                            );
                        }
                        return Err(format!("Moxfield card lookup failed: {e}"));
                    }
                },
                None => None,
            }
        } else {
            None
        };

        if params.random && params.source == SearchSource::Moxfield {
            let formats: Vec<MoxfieldFormat> = params
                .formats
                .iter()
                .map(|f| MoxfieldFormat::from_str(f))
                .collect();
            let query = MoxfieldQuery {
                card_id: mox_card_id.clone(),
                deck_name: params.deck_name.clone(),
                limit: None,
                ..Default::default()
            };
            let mut sampler = MoxfieldRandomSampler::new(query, formats);
            let mut items: Vec<SearchDeckItem> = Vec::new();
            let mut seen_ids: HashSet<String> = HashSet::new();
            let mut fetched = 0u32;
            let mut skipped = 0u32;
            let mut cancelled = false;
            let mut batch_no = 0u32;
            let deck_limit = (params.limit > 0).then_some(params.limit);

            while !cancel.load(Ordering::SeqCst) {
                if let Some(limit) = deck_limit {
                    if items.len() as u32 >= limit {
                        break;
                    }
                }
                batch_no += 1;
                let found_before = items.len() as u32;
                let on_page = |fmt: &str, page: u32, total: Option<u32>| {
                    send(SearchEvent::Progress {
                        found: found_before,
                        total: deck_limit.unwrap_or(found_before.max(1)),
                        fetched,
                        skipped,
                        message: format!(
                            "Random batch {batch_no} [{fmt}]: page {page}/{}",
                            total.map(|t| t.to_string()).unwrap_or_else(|| "?".into())
                        ),
                    });
                };
                let batch_decks = sampler
                    .next_batch(5, Some(&wait_cb), Some(&on_page))
                    .map_err(|e| format!("Moxfield random search failed: {e}"))?;

                let mut new_decks = Vec::new();
                for deck in batch_decks {
                    if seen_ids.insert(deck.id.clone()) {
                        new_decks.push(deck);
                    }
                }
                if let Some(limit) = deck_limit {
                    let remaining = limit.saturating_sub(items.len() as u32) as usize;
                    if remaining == 0 {
                        break;
                    }
                    new_decks.truncate(remaining);
                }
                if new_decks.is_empty() {
                    continue;
                }

                let base = items.len();
                for deck in &new_decks {
                    items.push(SearchDeckItem {
                        id: deck.id.clone(),
                        name: deck.name.clone(),
                        format: deck.format.clone(),
                        size: deck.size,
                        source: params.source,
                        status: SearchDeckStatus::Pending,
                    });
                }
                let found = items.len() as u32;
                let total = deck_limit.unwrap_or(found.max(1));
                send(SearchEvent::Found {
                    decks: items.clone(),
                });
                send(SearchEvent::Progress {
                    found,
                    total,
                    fetched,
                    skipped,
                    message: format!(
                        "Random batch {batch_no}: {} decks selected, downloading...",
                        new_decks.len()
                    ),
                });

                let ids: Vec<&str> = new_decks.iter().map(|d| d.id.as_str()).collect();
                let cached = if params.force {
                    HashSet::new()
                } else {
                    db.existing_deck_ids(&ids)
                        .map_err(|e| format!("Existing deck lookup failed: {e}"))?
                };

                for (i, deck) in new_decks.iter().enumerate() {
                    if cancel.load(Ordering::SeqCst) {
                        cancelled = true;
                        break;
                    }
                    let status = if cached.contains(&deck.id) {
                        skipped += 1;
                        SearchDeckStatus::Skipped
                    } else {
                        SearchDeckStatus::Fetching
                    };
                    if let Some(item) = items.get_mut(base + i) {
                        item.status = status.clone();
                    }
                    send(SearchEvent::DeckStatus {
                        id: deck.id.clone(),
                        status: status.clone(),
                    });

                    if matches!(status, SearchDeckStatus::Skipped) {
                        send(SearchEvent::Progress {
                            found,
                            total,
                            fetched,
                            skipped,
                            message: format!(
                                "Random batch {batch_no}: {}/{} skipped {} (already in DB)",
                                i + 1,
                                new_decks.len(),
                                deck.name
                            ),
                        });
                        continue;
                    }

                    send(SearchEvent::Progress {
                        found,
                        total,
                        fetched,
                        skipped,
                        message: format!(
                            "Random batch {batch_no}: {}/{} fetching {} [{}]",
                            i + 1,
                            new_decks.len(),
                            deck.name,
                            deck.format
                        ),
                    });

                    let fetched_result = MoxfieldAPI::fetch_deck(&deck.id, Some(&wait_cb))
                        .map_err(|e| e.to_string());
                    match fetched_result {
                        Ok(detail) => {
                            let saved = db.insert_deck(&detail).and_then(|_| {
                                db.replace_cards(&detail.provider_id, &detail.card_entries())
                            });
                            if let Err(e) = saved {
                                let status =
                                    SearchDeckStatus::Error(format!("save failed: {e}"));
                                if let Some(item) = items.get_mut(base + i) {
                                    item.status = status.clone();
                                }
                                send(SearchEvent::DeckStatus {
                                    id: deck.id.clone(),
                                    status,
                                });
                                continue;
                            }
                            fetched += 1;
                            let status = SearchDeckStatus::Saved;
                            if let Some(item) = items.get_mut(base + i) {
                                item.status = status.clone();
                            }
                            send(SearchEvent::DeckStatus {
                                id: deck.id.clone(),
                                status,
                            });
                            send(SearchEvent::Progress {
                                found,
                                total,
                                fetched,
                                skipped,
                                message: format!(
                                    "Random batch {batch_no}: saved {}",
                                    detail.name
                                ),
                            });
                        }
                        Err(e) => {
                            let status = SearchDeckStatus::Error(e);
                            if let Some(item) = items.get_mut(base + i) {
                                item.status = status.clone();
                            }
                            send(SearchEvent::DeckStatus {
                                id: deck.id.clone(),
                                status,
                            });
                            send(SearchEvent::Progress {
                                found,
                                total,
                                fetched,
                                skipped,
                                message: format!(
                                    "Random batch {batch_no}: failed {}",
                                    deck.name
                                ),
                            });
                        }
                    }
                }

                if cancelled {
                    break;
                }
            }
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
            }

            return Ok((items.len() as u32, fetched, skipped, cancelled));
        }

        let mut decks: Vec<crate::share::DeckSummary> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for format in &formats {
            if cancel.load(Ordering::SeqCst) || decks.len() as u32 >= params.limit {
                break;
            }
            let remaining = params.limit.saturating_sub(decks.len() as u32).max(1);
            let format_label = format
                .as_deref()
                .map(|f| format_label(params.source, f))
                .unwrap_or_else(|| "all".into());
            send(SearchEvent::Progress {
                found: decks.len() as u32,
                total: params.limit,
                fetched: 0,
                skipped: 0,
                message: format!("Searching {} [{}]...", params.source.label(), format_label),
            });

            let found_here = match params.source {
                SearchSource::Archidekt => {
                    let parsed_format = match format.as_deref() {
                        Some(f) => Some(
                            DeckFormat::from_name(f)
                                .ok_or_else(|| format!("Unknown Archidekt format '{f}'"))?,
                        ),
                        None => None,
                    };
                    let query = DeckQuery {
                        card_name: params.card_name.clone(),
                        deck_name: params.deck_name.clone(),
                        format: parsed_format,
                        order_by: Some(OrderBy::CreatedAt),
                        limit: Some(remaining),
                    };
                    ArchidektAPI::find_decks(&query)
                        .map_err(|e| format!("Archidekt search failed: {e}"))?
                }
                SearchSource::Moxfield => {
                    if let Some(name) = params.card_name.as_deref() {
                        if mox_card_id.is_none() {
                            return Err(format!("Card '{name}' was not found on Moxfield"));
                        }
                    }
                    let query = MoxfieldQuery {
                        card_id: mox_card_id.clone(),
                        deck_name: params.deck_name.clone(),
                        format: format.as_deref().map(MoxfieldFormat::from_str),
                        sort_type: SortType::Updated,
                        sort_direction: SortDirection::Descending,
                        limit: Some(remaining),
                        ..Default::default()
                    };
                    let on_page = |fmt: &str, page: u32, total: Option<u32>| {
                        send(SearchEvent::Progress {
                            found: decks.len() as u32,
                            total: params.limit,
                            fetched: 0,
                            skipped: 0,
                            message: format!(
                                "Searching {fmt}: page {page}/{}",
                                total.map(|t| t.to_string()).unwrap_or_else(|| "?".into())
                            ),
                        });
                    };
                    MoxfieldAPI::find_decks(&query, Some(&wait_cb), Some(&on_page), Some(&db))
                        .map_err(|e| format!("Moxfield search failed: {e}"))?
                }
            };

            for deck in found_here {
                if seen.insert(deck.id.clone()) {
                    decks.push(deck);
                    if decks.len() as u32 >= params.limit {
                        break;
                    }
                }
            }
        }

        let found = decks.len() as u32;
        let items: Vec<SearchDeckItem> = decks
            .iter()
            .map(|deck| SearchDeckItem {
                id: deck.id.clone(),
                name: deck.name.clone(),
                format: deck.format.clone(),
                size: deck.size,
                source: params.source,
                status: SearchDeckStatus::Pending,
            })
            .collect();
        send(SearchEvent::Found { decks: items });
        send(SearchEvent::Progress {
            found,
            total: found,
            fetched: 0,
            skipped: 0,
            message: "Fetching decks...".into(),
        });

        let ids: Vec<&str> = decks.iter().map(|d| d.id.as_str()).collect();
        let cached = if params.force {
            HashSet::new()
        } else {
            db.existing_deck_ids(&ids)
                .map_err(|e| format!("Existing deck lookup failed: {e}"))?
        };

        let mut fetched = 0u32;
        let mut skipped = 0u32;
        let mut cancelled = false;

        let wait_cb = |d: Duration| {
            let mut remaining = d;
            while remaining > Duration::ZERO {
                if cancel.load(Ordering::SeqCst) {
                    break;
                }
                let secs_left = remaining.as_secs().max(1);
                let total_wait = d.as_secs().max(1);
                send(SearchEvent::Waiting {
                    remaining: secs_left,
                    total: total_wait,
                });
                let step = remaining.min(Duration::from_secs(1));
                thread::sleep(step);
                remaining = remaining.saturating_sub(step);
            }
        };

        for (i, deck) in decks.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                cancelled = true;
                break;
            }
            if cached.contains(&deck.id) {
                skipped += 1;
                send(SearchEvent::DeckStatus {
                    id: deck.id.clone(),
                    status: SearchDeckStatus::Skipped,
                });
                send(SearchEvent::Progress {
                    found,
                    total: found,
                    fetched,
                    skipped,
                    message: format!("{}/{} skipped {} (already in DB)", i + 1, found, deck.name),
                });
                continue;
            }
            send(SearchEvent::DeckStatus {
                id: deck.id.clone(),
                status: SearchDeckStatus::Fetching,
            });
            send(SearchEvent::Progress {
                found,
                total: found,
                fetched,
                skipped,
                message: format!(
                    "{}/{} fetching {} [{}]",
                    i + 1,
                    found,
                    deck.name,
                    deck.format
                ),
            });

            let fetched_result = match params.source {
                SearchSource::Archidekt => deck
                    .id
                    .parse::<i64>()
                    .map_err(|e| format!("invalid deck id '{}': {e}", deck.id))
                    .and_then(|id| ArchidektAPI::fetch_deck(id).map_err(|e| e.to_string())),
                SearchSource::Moxfield => {
                    MoxfieldAPI::fetch_deck(&deck.id, Some(&wait_cb)).map_err(|e| e.to_string())
                }
            };

            match fetched_result {
                Ok(detail) => {
                    let saved = db.insert_deck(&detail).and_then(|_| {
                        db.replace_cards(&detail.provider_id, &detail.card_entries())
                    });
                    if let Err(e) = saved {
                        send(SearchEvent::DeckStatus {
                            id: deck.id.clone(),
                            status: SearchDeckStatus::Error(format!("save failed: {e}")),
                        });
                        continue;
                    }
                    fetched += 1;
                    send(SearchEvent::DeckStatus {
                        id: deck.id.clone(),
                        status: SearchDeckStatus::Saved,
                    });
                    send(SearchEvent::Progress {
                        found,
                        total: found,
                        fetched,
                        skipped,
                        message: format!("{}/{} saved {}", i + 1, found, detail.name),
                    });
                }
                Err(e) => {
                    send(SearchEvent::DeckStatus {
                        id: deck.id.clone(),
                        status: SearchDeckStatus::Error(e),
                    });
                    send(SearchEvent::Progress {
                        found,
                        total: found,
                        fetched,
                        skipped,
                        message: format!("{}/{} failed {}", i + 1, found, deck.name),
                    });
                }
            }
        }

        Ok((found, fetched, skipped, cancelled))
    })();

    match result {
        Ok((found, fetched, skipped, cancelled)) => send(SearchEvent::Done {
            found,
            fetched,
            skipped,
            cancelled,
            error: None,
        }),
        Err(e) => send(SearchEvent::Done {
            found: 0,
            fetched: 0,
            skipped: 0,
            cancelled: false,
            error: Some(e),
        }),
    }
}

