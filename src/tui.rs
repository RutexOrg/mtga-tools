use std::cmp::Ordering as CmpOrdering;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Frame;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, Paragraph, Row, Table, Wrap,
};

use crate::api::archidekt::ArchidektAPI;
use crate::api::moxfield::MoxfieldAPI;
use crate::arena_legal::{ArenaFormat, ArenaLegal, normalize_name};
use crate::card::is_basic_land_name;
use crate::card_meta::{self, CardMeta};
use crate::daemon::{self, DaemonClient, DaemonMsg, JobStatus, StateSnapshot};
use crate::db::Db;
use crate::matching::{Collection, DeckMatch, DeckOwnership, ScanEvent, ScanParams, run_scan};
use crate::search::*;

// ── Theme ────────────────────────────────────────────────────────────────────

const ACCENT: Color = Color::Rgb(86, 182, 255);
const ACCENT2: Color = Color::Rgb(190, 140, 255);
const INFO: Color = Color::Rgb(110, 205, 235);
const OK: Color = Color::Rgb(120, 220, 150);
const WARN: Color = Color::Rgb(250, 200, 105);
const ERR: Color = Color::Rgb(255, 115, 125);
const TEXT: Color = Color::Rgb(228, 233, 245);
const DIM: Color = Color::Rgb(128, 138, 160);
const PANEL_BORDER: Color = Color::Rgb(65, 90, 130);
const SELECT_BG: Color = Color::Rgb(38, 60, 95);
const STRIPE_BG: Color = Color::Rgb(18, 23, 32);
const CHIP_BG: Color = Color::Rgb(32, 40, 56);
const BADGE_BG: Color = Color::Rgb(24, 30, 43);
const OK_BG: Color = Color::Rgb(22, 62, 42);
const ERR_BG: Color = Color::Rgb(72, 26, 34);
const WARN_BG: Color = Color::Rgb(74, 58, 22);
const MOX_COLOR: Color = Color::Rgb(190, 140, 255);
const ARCH_COLOR: Color = Color::Rgb(255, 170, 90);
const RARITY_COMMON: Color = Color::Rgb(190, 198, 212);
const RARITY_UNCOMMON: Color = Color::Rgb(145, 210, 205);
const RARITY_RARE: Color = Color::Rgb(250, 200, 105);
const RARITY_MYTHIC: Color = Color::Rgb(255, 135, 95);

// ── App event / UI state types ───────────────────────────────────────────────

enum AppEvent {
    Scan {
        generation: u64,
        event: ScanEvent,
    },
    Search {
        generation: u64,
        event: SearchEvent,
    },
    CardLookup {
        generation: u64,
        source: SearchSource,
        query: String,
        result: Result<Vec<String>, String>,
    },
    DeckMeta {
        generation: u64,
        provider_id: String,
        result: Result<HashMap<String, CardMeta>, String>,
    },
    DeckArena {
        generation: u64,
        provider_id: String,
        result: Result<
            (
                crate::matching::ArenaCompat,
                Vec<crate::matching::CardArenaInfo>,
            ),
            String,
        >,
    },
    DbFormats {
        formats: Result<Vec<String>, String>,
    },
}

const MATCHES_FIELD_COUNT: usize = 10;
const DECK_FIELD_COUNT: usize = 9;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Matches,
    Deck,
    Search,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GroupFilter {
    All,
    Normal,
    Mana,
    Small,
    Issues,
}

impl GroupFilter {
    fn next(self) -> Self {
        match self {
            Self::All => Self::Normal,
            Self::Normal => Self::Mana,
            Self::Mana => Self::Small,
            Self::Small => Self::Issues,
            Self::Issues => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Normal => "Normal",
            Self::Mana => "Mana",
            Self::Small => "Small",
            Self::Issues => "Issues",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SortKey {
    Ratio,
    Owned,
    Total,
    Name,
    Format,
    Source,
    Id,
}

impl SortKey {
    fn next(self) -> Self {
        match self {
            Self::Ratio => Self::Owned,
            Self::Owned => Self::Total,
            Self::Total => Self::Name,
            Self::Name => Self::Format,
            Self::Format => Self::Source,
            Self::Source => Self::Id,
            Self::Id => Self::Ratio,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Ratio => "Ratio",
            Self::Owned => "Owned",
            Self::Total => "Total",
            Self::Name => "Name",
            Self::Format => "Format",
            Self::Source => "Source",
            Self::Id => "ID",
        }
    }
}

#[derive(Clone, Copy)]
enum InputKind {
    Min,
    MinSize,
    Name,
    Cards,
    QuickFilter,
    SearchCard,
    SearchDeck,
    SearchLimit,
    CollectionPath,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoSource {
    Collection,
    Clipboard,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SearchMode {
    Manual,
    Collection,
    Random,
}

struct SearchState {
    source: SearchSource,
    mode: SearchMode,
    auto_source: AutoSource,
    card_name: String,
    deck_name: String,
    formats: Vec<String>,
    limit: String,
    force: bool,
    field_focus: usize,
    focus_results: bool,
    running: bool,
    cancel: Option<Arc<AtomicBool>>,
    card_lookup_pending: bool,
    pending_card_query: String,
    auto_cards: Vec<String>,
    auto_index: usize,
    auto_completed: HashSet<String>,
    auto_running: bool,
    cancelled_by_user: bool,
    wait_remaining: u64,
    wait_total: u64,
    waiting: bool,
    auto_parse_error: Option<String>,
    found: u32,
    total: u32,
    fetched: u32,
    skipped: u32,
    message: String,
    results: Vec<SearchDeckItem>,
    selected: usize,
    offset: usize,
}

impl SearchState {
    const FIELD_COUNT: usize = 6;

    fn new() -> Self {
        Self {
            source: SearchSource::Archidekt,
            mode: SearchMode::Manual,
            auto_source: AutoSource::Collection,
            card_name: String::new(),
            deck_name: String::new(),
            formats: Vec::new(),
            limit: "50".into(),
            force: false,
            field_focus: 0,
            focus_results: false,
            running: false,
            cancel: None,
            card_lookup_pending: false,
            pending_card_query: String::new(),
            auto_cards: Vec::new(),
            auto_index: 0,
            auto_completed: HashSet::new(),
            auto_running: false,
            cancelled_by_user: false,
            wait_remaining: 0,
            wait_total: 0,
            waiting: false,
            auto_parse_error: None,
            found: 0,
            total: 0,
            fetched: 0,
            skipped: 0,
            message: String::new(),
            results: Vec::new(),
            selected: 0,
            offset: 0,
        }
    }

    fn formats_display(&self) -> String {
        if self.formats.is_empty() {
            "all formats".into()
        } else {
            self.formats
                .iter()
                .map(|key| crate::search::format_label(self.source, key))
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    fn set_source(&mut self, source: SearchSource) {
        self.source = source;
        let allowed: HashSet<&str> = crate::search::format_options(source).into_iter().map(|(k, _)| k).collect();
        self.formats.retain(|key| allowed.contains(key.as_str()));
    }
}

enum CardPickTarget {
    SearchCard,
    RequiredCards { names: Vec<String>, index: usize },
}

enum Modal {
    Help,
    Input {
        title: String,
        value: String,
        kind: InputKind,
    },
    CardPick {
        query: String,
        candidates: Vec<String>,
        selected: usize,
        target: CardPickTarget,
        note: String,
        error: bool,
    },
    FormatPick {
        options: Vec<(&'static str, &'static str)>,
        selected: Vec<String>,
        cursor: usize,
    },
    StringPick {
        title: String,
        options: Vec<String>,
        selected: Vec<String>,
        cursor: usize,
    },
    ArenaFormatPick {
        options: Vec<ArenaFormat>,
        cursor: usize,
    },
    Notice {
        message: String,
        deadline: Instant,
    },
}

struct App {
    db_path: String,
    collection_path: String,
    collection: Option<Collection>,
    collection_error: Option<String>,
    detail_db: Option<Db>,
    db_error: Option<String>,

    params: ScanParams,
    quick_filter: String,
    format_filter: Vec<String>,
    matches_field_focus: usize,
    matches_form_focused: bool,
    deck_field_focus: usize,
    deck_form_focused: bool,
    group: GroupFilter,
    sort: SortKey,
    sort_desc: bool,

    screen: Screen,
    modal: Option<Modal>,

    matches: HashMap<String, DeckMatch>,
    sorted_ids: Vec<String>,
    selected: usize,
    offset: usize,
    filter_dirty: bool,
    last_rebuild: Instant,

    scanning: bool,
    has_scanned: bool,
    phase: String,
    processed: u64,
    total: u64,

    status: String,
    status_error: bool,

    daemon: Option<DaemonClient>,
    daemon_label: &'static str,
    daemon_ack_pending: bool,
    daemon_gen: Option<u64>,
    embedded_cancel: Option<Arc<AtomicBool>>,
    embedded_gen: u64,
    event_tx: Sender<AppEvent>,
    event_rx: Receiver<AppEvent>,

    detail: Option<DeckOwnership>,
    detail_selected: usize,
    detail_offset: usize,
    detail_meta_gen: u64,
    detail_meta_pending: bool,
    detail_meta_error: Option<String>,
    detail_arena: Option<crate::matching::ArenaCompat>,
    detail_arena_pending: bool,
    detail_arena_error: Option<String>,
    detail_arena_cards: Vec<crate::matching::CardArenaInfo>,
    arena_format: ArenaFormat,
    pending_selected_id: Option<String>,
    quit_pending: bool,
    quit_deadline: Option<Instant>,
    db_formats: Option<Vec<String>>,
    db_formats_loading: bool,
    db_formats_pending_picker: bool,
    last_redraw: Instant,

    search: SearchState,
    search_gen: u64,
    db_card_names: Option<Arc<Vec<String>>>,
    card_lookup_gen: u64,
    deck_back_screen: Screen,

    should_quit: bool,
}

impl App {
    fn new(
        db_path: String,
        collection_path: String,
        daemon: Option<DaemonClient>,
        daemon_label: &'static str,
        event_tx: Sender<AppEvent>,
        event_rx: Receiver<AppEvent>,
    ) -> Self {
        let params = ScanParams::new(db_path.clone(), collection_path.clone());
        Self {
            db_path,
            collection_path,
            collection: None,
            collection_error: None,
            detail_db: None,
            db_error: None,
            params,
            quick_filter: String::new(),
            format_filter: Vec::new(),
            matches_field_focus: 0,
            matches_form_focused: true,
            deck_field_focus: 0,
            deck_form_focused: true,
            group: GroupFilter::All,
            sort: SortKey::Ratio,
            sort_desc: true,
            screen: Screen::Matches,
            modal: None,
            matches: HashMap::new(),
            sorted_ids: Vec::new(),
            selected: 0,
            offset: 0,
            filter_dirty: false,
            last_rebuild: Instant::now(),
            scanning: false,
            has_scanned: false,
            phase: String::new(),
            processed: 0,
            total: 0,
            status: String::new(),
            status_error: false,
            daemon,
            daemon_label,
            daemon_ack_pending: false,
            daemon_gen: None,
            embedded_cancel: None,
            embedded_gen: 0,
            event_tx,
            event_rx,
            detail: None,
            detail_selected: 0,
            detail_offset: 0,
            detail_meta_gen: 0,
            detail_meta_pending: false,
            detail_meta_error: None,
            detail_arena: None,
            detail_arena_pending: false,
            detail_arena_error: None,
            detail_arena_cards: Vec::new(),
            arena_format: ArenaFormat::Standard,
            pending_selected_id: None,
            quit_pending: false,
            quit_deadline: None,
            db_formats: None,
            db_formats_loading: false,
            db_formats_pending_picker: false,
            last_redraw: Instant::now(),
            search: SearchState::new(),
            search_gen: 0,
            db_card_names: None,
            card_lookup_gen: 0,
            deck_back_screen: Screen::Matches,
            should_quit: false,
        }
    }

    fn load_collection_and_db(&mut self) {
        match Collection::load(&self.collection_path) {
            Ok(collection) => self.collection = Some(collection),
            Err(e) => {
                let msg = format!("Failed to load collection '{}': {e}", self.collection_path);
                self.collection_error = Some(msg);
            }
        }
        match Db::open_readonly(&self.db_path) {
            Ok(db) => self.detail_db = Some(db),
            Err(e) => {
                // Auto-create an empty database on first run instead of failing.
                if !std::path::Path::new(&self.db_path).exists() {
                    match Db::open(&self.db_path) {
                        Ok(_) => {}
                        Err(create_err) => {
                            self.db_error = Some(format!(
                                "Failed to create database '{}': {create_err}",
                                self.db_path
                            ));
                            return;
                        }
                    }
                    match Db::open_readonly(&self.db_path) {
                        Ok(db) => self.detail_db = Some(db),
                        Err(reopen_err) => {
                            self.db_error = Some(reopen_err.to_string());
                        }
                    }
                } else {
                    self.db_error = Some(e.to_string());
                }
            }
        }

        if self.db_formats.is_none() && !self.db_formats_loading {
            self.db_formats_loading = true;
            let db_path = self.db_path.clone();
            let tx = self.event_tx.clone();
            thread::spawn(move || {
                let result = Db::open_readonly(&db_path)
                    .and_then(|db| db.distinct_formats())
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppEvent::DbFormats { formats: result });
            });
        }
    }

    fn load_collection(&mut self) {
        let path = self.collection_path.trim().to_string();
        if path.is_empty() {
            self.collection = None;
            self.collection_error = Some("Collection path not set".into());
            return;
        }
        match Collection::load(&path) {
            Ok(collection) => {
                self.collection = Some(collection);
                self.collection_error = None;
                if self.search.mode == SearchMode::Collection {
                    self.refresh_auto_search_cards();
                }
                self.apply_saved_collection_search_state();
            }
            Err(e) => {
                self.collection = None;
                self.collection_error = Some(format!("Failed to load collection '{path}': {e}"));
            }
        }
    }

    fn apply_saved_search_settings(&mut self) {
        let Some(saved) = load_search_settings() else {
            return;
        };
        self.search.source = if saved.source == "Moxfield" {
            SearchSource::Moxfield
        } else {
            SearchSource::Archidekt
        };
        self.search.mode = match saved.mode.as_str() {
            "collection" => SearchMode::Collection,
            "random" => SearchMode::Random,
            _ => SearchMode::Manual,
        };
        self.search.card_name = saved.card_name;
        self.search.deck_name = saved.deck_name;
        self.search.formats = saved.formats;
        if self.search.mode == SearchMode::Collection {
            self.search.source = SearchSource::Moxfield;
            self.search.limit = "100000".into();
        } else if self.search.mode == SearchMode::Random {
            self.search.source = SearchSource::Moxfield;
        } else if !saved.limit.trim().is_empty() {
            self.search.limit = saved.limit;
        }
        self.search.force = saved.force;
        if self.search.mode == SearchMode::Collection {
            self.refresh_auto_search_cards();
        }
    }

    fn save_search_settings(&self) {
        let settings = SearchSettingsSaved {
            source: self.search.source.label().to_string(),
            mode: self.search_mode_name().to_string(),
            card_name: self.search.card_name.clone(),
            deck_name: self.search.deck_name.clone(),
            formats: self.search.formats.clone(),
            limit: self.search.limit.clone(),
            force: self.search.force,
        };
        save_search_settings(&settings);
    }

    fn save_app_state(&self) {
        let selected_provider_id = self.sorted_ids.get(self.selected).cloned();
        let state = AppStateSaved {
            db_path: self.db_path.clone(),
            collection_path: self.collection_path.clone(),
            params: self.params.clone(),
            matches: self.matches.values().cloned().collect(),
            quick_filter: self.quick_filter.clone(),
            format_filter: self.format_filter.clone(),
            group: self.group.label().to_string(),
            sort: self.sort.label().to_string(),
            sort_desc: self.sort_desc,
            selected_provider_id,
            has_scanned: self.has_scanned,
            arena_format: self.arena_format.to_string(),
            search: SearchSettingsSaved {
                source: self.search.source.label().to_string(),
                mode: self.search_mode_name().to_string(),
                card_name: self.search.card_name.clone(),
                deck_name: self.search.deck_name.clone(),
                formats: self.search.formats.clone(),
                limit: self.search.limit.clone(),
                force: self.search.force,
            },
        };
        save_app_state(&state);
    }

    fn apply_app_state(&mut self, state: AppStateSaved) {
        if state.db_path != self.db_path || state.collection_path != self.collection_path {
            return;
        }
        self.params = state.params;
        self.matches = state
            .matches
            .into_iter()
            .map(|m| (m.provider_id.clone(), m))
            .collect();
        self.quick_filter = state.quick_filter;
        self.format_filter = state.format_filter;
        self.group = group_from_str(&state.group);
        self.sort = sort_from_str(&state.sort);
        self.sort_desc = state.sort_desc;
        self.has_scanned = state.has_scanned || !self.matches.is_empty();
        self.pending_selected_id = state.selected_provider_id;
        self.arena_format = ArenaFormat::all()
            .iter()
            .find(|f| f.to_string().eq_ignore_ascii_case(&state.arena_format))
            .copied()
            .unwrap_or(ArenaFormat::Standard);
        self.filter_dirty = true;

        self.search.source = if state.search.source == "Moxfield" {
            SearchSource::Moxfield
        } else {
            SearchSource::Archidekt
        };
        self.search.mode = match state.search.mode.as_str() {
            "collection" => SearchMode::Collection,
            "random" => SearchMode::Random,
            _ => SearchMode::Manual,
        };
        self.search.card_name = state.search.card_name;
        self.search.deck_name = state.search.deck_name;
        self.search.formats = state.search.formats;
        if !state.search.limit.trim().is_empty() {
            self.search.limit = state.search.limit;
        }
        self.search.force = state.search.force;
        if self.search.mode == SearchMode::Random {
            self.search.source = SearchSource::Moxfield;
        }
        if self.search.mode == SearchMode::Collection {
            self.refresh_auto_search_cards();
        }
    }

    fn load_deck_wildcards(&mut self) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let requests = missing_rarity_requests(detail);
        if requests.is_empty() {
            self.status = "Wildcards already loaded or no missing rarities.".into();
            self.status_error = false;
            return;
        }
        self.detail_meta_pending = true;
        self.detail_meta_gen += 1;
        let generation = self.detail_meta_gen;
        let provider_id = detail.provider_id.clone();
        let tx = self.event_tx.clone();
        thread::spawn(move || {
            let result = card_meta::fetch_cards_meta(&requests);
            let _ = tx.send(AppEvent::DeckMeta {
                generation,
                provider_id,
                result,
            });
        });
        self.status = "Loading wildcards...".into();
        self.status_error = false;
    }

    fn load_deck_arena(&mut self) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let cards: Vec<(String, u32)> = detail
            .cards
            .iter()
            .map(|card| (card.name.clone(), card.need))
            .collect();
        let format = self.arena_format;
        self.detail_arena_pending = true;
        self.detail_arena_error = None;
        self.detail_meta_gen += 1;
        let generation = self.detail_meta_gen;
        let provider_id = detail.provider_id.clone();
        let tx = self.event_tx.clone();
        thread::spawn(move || {
            let result = ArenaLegal::load(false)
                .map(|engine| {
                    let mut not_in_arena = 0u32;
                    let mut banned = 0u32;
                    let mut not_legal = 0u32;
                    let mut card_statuses = Vec::new();
                    for (name, _count) in &cards {
                        let check = engine.check_card(name, format);
                        let status = if !check.available_on_arena
                            && matches!(
                                check.legality,
                                crate::arena_legal::LegalityStatus::NotFound
                            ) {
                            "Not on Arena".to_string()
                        } else {
                            check.legality.to_string()
                        };
                        if status == "Not on Arena" {
                            not_in_arena += 1;
                        } else if matches!(
                            check.legality,
                            crate::arena_legal::LegalityStatus::Banned
                        ) {
                            banned += 1;
                        } else if matches!(
                            check.legality,
                            crate::arena_legal::LegalityStatus::NotLegal
                        ) {
                            not_legal += 1;
                        }
                        card_statuses.push(crate::matching::CardArenaInfo {
                            name: name.clone(),
                            status,
                            available: check.available_on_arena,
                        });
                    }
                    let compat = crate::matching::ArenaCompat {
                        historic_legal: true,
                        timeless_legal: true,
                        brawl_legal: true,
                        not_in_arena,
                        banned,
                        not_legal,
                    };
                    (compat, card_statuses)
                })
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::DeckArena {
                generation,
                provider_id,
                result,
            });
        });
        self.status = "Checking Arena legality...".into();
        self.status_error = false;
    }

    fn apply_saved_collection_search_state(&mut self) {
        if self.collection.is_none() {
            return;
        }
        self.refresh_auto_search_cards();
        if self.search.auto_cards.is_empty() {
            return;
        }
        let completed = load_collection_search_saved_state(&self.collection_path)
            .map(|state| state.completed)
            .unwrap_or_default();
        self.search.auto_completed = completed.into_iter().collect();
        let total = self.search.auto_cards.len();
        let index = self
            .search
            .auto_cards
            .iter()
            .position(|name| !self.search.auto_completed.contains(&normalize_name(name)))
            .unwrap_or(total);
        self.search.auto_index = index;
        if index < total && self.search.mode != SearchMode::Random {
            self.search.mode = SearchMode::Manual;
            self.search.auto_running = false;
            self.status = format!(
                "Saved collection search: {}/{} completed. Press a, then s to continue.",
                self.search.auto_completed.len(),
                total
            );
            self.status_error = false;
        }
    }

    // ── Scanning ─────────────────────────────────────────────────────────────

    fn start_scan(&mut self) {
        if let Some(cancel) = self.embedded_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }

        self.matches.clear();
        self.sorted_ids.clear();
        self.selected = 0;
        self.offset = 0;
        self.scanning = true;
        self.has_scanned = true;
        self.phase = "Starting".into();
        self.processed = 0;
        self.total = 0;
        self.status = "Scanning decks...".into();
        self.status_error = false;
        self.filter_dirty = false;
        self.last_rebuild = Instant::now();

        if let Some(client) = self.daemon.as_mut() {
            self.daemon_ack_pending = true;
            self.daemon_gen = None;
            match client.start_scan(self.params.clone()) {
                Ok(generation) => {
                    self.daemon_ack_pending = false;
                    self.daemon_gen = Some(generation);
                    return;
                }
                Err(e) => {
                    self.daemon = None;
                    self.daemon_label = "embedded";
                    self.daemon_ack_pending = false;
                    self.status =
                        format!("Daemon unavailable ({e}); falling back to embedded scan");
                }
            }
        }

        self.embedded_gen += 1;
        let generation = self.embedded_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.embedded_cancel = Some(cancel.clone());
        let params = self.params.clone();
        let tx = self.event_tx.clone();
        let tx_err = self.event_tx.clone();
        thread::spawn(move || {
            let emit = move |event: ScanEvent| {
                let _ = tx.send(AppEvent::Scan { generation, event });
            };
            if let Err(e) = run_scan(&params, cancel, &emit) {
                let _ = tx_err.send(AppEvent::Scan {
                    generation,
                    event: ScanEvent::Error { message: e },
                });
            }
        });
    }

    fn cancel_scan(&mut self) {
        if !self.scanning {
            return;
        }
        if let Some(client) = self.daemon.as_mut() {
            let _ = client.cancel_scan();
        }
        if let Some(cancel) = self.embedded_cancel.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.status = "Cancelling scan...".into();
        self.status_error = false;
    }

    fn handle_scan_event(&mut self, event: ScanEvent) {
        match event {
            ScanEvent::Progress {
                phase,
                processed,
                total,
            } => {
                self.scanning = true;
                self.phase = phase;
                self.processed = processed;
                self.total = total;
            }
            ScanEvent::Batch { matches } => {
                self.scanning = true;
                for m in matches {
                    self.matches.insert(m.provider_id.clone(), m);
                }
                self.filter_dirty = true;
            }
            ScanEvent::Warning { message } => {
                self.status = message;
                self.status_error = false;
            }
            ScanEvent::Error { message } => {
                self.scanning = false;
                self.status = format!("Scan error: {message}");
                self.status_error = true;
                self.filter_dirty = true;
            }
            ScanEvent::Done { total_matches } => {
                self.scanning = false;
                self.processed = self.total;
                if self.total > 0 && !self.phase.is_empty() {
                    // keep phase label for the final state
                }
                self.status = format!(
                    "Scan finished: {total_matches} decks match ({} loaded)",
                    self.matches.len()
                );
                self.status_error = false;
                self.filter_dirty = true;
                self.rebuild_view();
                self.save_app_state();
            }
            ScanEvent::Cancelled => {
                self.scanning = false;
                self.status = format!(
                    "Scan cancelled ({} partial results loaded)",
                    self.matches.len()
                );
                self.status_error = false;
                self.filter_dirty = true;
                self.rebuild_view();
                self.save_app_state();
            }
        }
    }

    fn handle_daemon_msg(&mut self, msg: DaemonMsg) {
        match msg {
            DaemonMsg::Pong { .. } => {}
            DaemonMsg::Ack {
                generation: Some(generation),
                ..
            } => {
                self.daemon_ack_pending = false;
                self.daemon_gen = Some(generation);
            }
            DaemonMsg::Ack {
                generation: None, ..
            } => {}
            DaemonMsg::Error { message, .. } => {
                self.daemon_ack_pending = false;
                self.scanning = false;
                self.status = format!("Daemon error: {message}");
                self.status_error = true;
            }
            DaemonMsg::State { snapshot } => {
                self.apply_daemon_snapshot(snapshot);
            }
            DaemonMsg::ScanDelta { generation, event } => {
                if self.daemon_ack_pending {
                    return;
                }
                if self.daemon_gen.is_none() || generation >= self.daemon_gen.unwrap_or(0) {
                    self.daemon_gen = Some(generation);
                }
                if self.daemon_gen != Some(generation) {
                    return;
                }
                self.handle_scan_event(event);
            }
            DaemonMsg::SearchDelta { generation, event } => {
                if self.search_gen == 0 || generation >= self.search_gen {
                    self.search_gen = generation;
                    self.search.running = matches!(event, SearchEvent::Progress { .. } | SearchEvent::Waiting { .. } | SearchEvent::Found { .. });
                }
                if generation != self.search_gen {
                    return;
                }
                self.handle_app_event(AppEvent::Search { generation, event });
            }
        }
    }

    fn apply_daemon_snapshot(&mut self, snapshot: StateSnapshot) {
        // Restore scan state
        if let Some(job) = snapshot.scan {
            self.daemon_gen = Some(job.generation);
            self.params = job.params.clone();
            self.phase = job.phase.clone();
            self.processed = job.processed;
            self.total = job.total;
            self.matches = job.matches.clone();
            self.has_scanned = true;
            self.scanning = matches!(job.status, JobStatus::Running);
            match &job.status {
                JobStatus::Running => {
                    self.status = "Scan in progress (daemon).".into();
                    self.status_error = false;
                }
                JobStatus::Cancelled => {
                    self.status = "Scan cancelled.".into();
                    self.status_error = false;
                }
                JobStatus::Done => {
                    self.status = "Scan finished.".into();
                    self.status_error = false;
                }
                JobStatus::Error(e) => {
                    self.status = format!("Scan error: {e}");
                    self.status_error = true;
                }
            }
            self.filter_dirty = true;
            self.rebuild_view();
        }
        // Restore search state
        if let Some(job) = snapshot.search {
            self.search_gen = job.generation;
            self.search.running = matches!(job.status, JobStatus::Running);
            self.search.found = job.found;
            self.search.total = job.total;
            self.search.fetched = job.fetched;
            self.search.skipped = job.skipped;
            self.search.message = job.message.clone();
            self.search.waiting = job.waiting.is_some();
            self.search.wait_remaining = job.waiting.map(|w| w.0).unwrap_or(0);
            self.search.wait_total = job.waiting.map(|w| w.1).unwrap_or(0);
            self.search.results = job.results.clone();
            self.search.card_name = job.params.card_name.clone().unwrap_or_default();
            self.search.source = job.params.source;
            self.search.formats = job.params.formats.clone();
            self.search.limit = job.params.limit.to_string();
            self.search.force = job.params.force;
            if job.params.random {
                self.search.mode = SearchMode::Random;
                self.search.source = SearchSource::Moxfield;
            }
        }
    }

    fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Scan { generation, event } => {
                if self.daemon.is_none() && generation == self.embedded_gen {
                    self.handle_scan_event(event);
                }
            }
            AppEvent::Search { generation, event } => {
                if generation != self.search_gen {
                    return;
                }
                match event {
                    SearchEvent::Progress {
                        found,
                        total,
                        fetched,
                        skipped,
                        message,
                    } => {
                        self.search.running = true;
                        self.search.waiting = false;
                        self.search.found = found;
                        self.search.total = total;
                        self.search.fetched = fetched;
                        self.search.skipped = skipped;
                        self.search.message = message;
                    }
                    SearchEvent::Waiting { remaining, total } => {
                        self.search.running = true;
                        self.search.waiting = true;
                        self.search.wait_remaining = remaining;
                        self.search.wait_total = total;
                        self.search.message = format!("Rate limited — waiting {}s", remaining);
                    }
                    SearchEvent::Found { decks } => {
                        self.search.results = decks;
                        self.search.selected = 0;
                        self.search.offset = 0;
                    }
                    SearchEvent::DeckStatus { id, status } => {
                        if let Some(item) = self.search.results.iter_mut().find(|d| d.id == id) {
                            item.status = status;
                        }
                    }
                    SearchEvent::Done {
                        found,
                        fetched,
                        skipped,
                        cancelled,
                        error,
                    } => {
                        self.search.running = false;
                        self.search.cancel = None;
                        self.search.found = found;
                        self.search.fetched = fetched;
                        self.search.skipped = skipped;
                        if self.search.cancelled_by_user {
                            self.search.message = "Cancelled".into();
                            self.status = format!(
                                "Search cancelled (saved {fetched}, skipped {skipped}). Press r to rescan matches."
                            );
                            self.status_error = false;
                            self.search.cancelled_by_user = false;
                        } else if cancelled {
                            self.search.message = "Cancelled".into();
                            self.status = format!(
                                "Search cancelled (saved {fetched}, skipped {skipped}). Press r to rescan matches."
                            );
                            self.status_error = false;
                        } else if let Some(err) = error {
                            self.search.message = format!("Error: {err}");
                            self.status = format!("Search failed: {err}");
                            self.status_error = true;
                        } else if self.search.mode == SearchMode::Random {
                            self.search.message = format!(
                                "Random batch finished: {fetched} saved, {skipped} skipped, {found} found"
                            );
                            self.status = format!(
                                "Random batch finished: {fetched} saved, {skipped} skipped. Press s for another batch."
                            );
                            self.status_error = false;
                        } else {
                            self.search.message = format!(
                                "Finished: {fetched} saved, {skipped} skipped, {found} found"
                            );
                            self.status = format!(
                                "Search finished: {fetched} saved, {skipped} skipped. Press r to rescan matches."
                            );
                            self.status_error = false;
                        }
                        if self.search.mode == SearchMode::Collection
                            && self.search.auto_running
                            && !self.search.cancelled_by_user
                        {
                            let completed_card = self.search.auto_cards[self
                                .search
                                .auto_index
                                .min(self.search.auto_cards.len().saturating_sub(1))]
                            .clone();
                            self.search
                                .auto_completed
                                .insert(normalize_name(&completed_card));
                            if self.search.auto_source == AutoSource::Collection {
                                save_collection_search_saved_state(
                                    &self.collection_path,
                                    &self
                                        .search
                                        .auto_completed
                                        .iter()
                                        .cloned()
                                        .collect::<Vec<_>>(),
                                    self.search.source.label(),
                                    &self.search.formats,
                                );
                            }
                            let total = self.search.auto_cards.len();
                            let next = self
                                .search
                                .auto_cards
                                .iter()
                                .position(|name| {
                                    !self.search.auto_completed.contains(&normalize_name(name))
                                })
                                .unwrap_or(total);
                            self.search.auto_index = next;
                            if next < total {
                                let card = self.search.auto_cards[next].clone();
                                self.search.card_name = card.clone();
                                self.start_manual_search();
                                self.status =
                                    format!("Collection search {}/{}: {}", next + 1, total, card);
                                self.status_error = false;
                            } else {
                                self.search.auto_running = false;
                                clear_collection_search_saved_state();
                                self.status = format!(
                                    "Collection search finished: {} cards processed.",
                                    total
                                );
                                self.status_error = false;
                            }
                        }
                    }
                }
            }
            AppEvent::CardLookup {
                generation,
                source,
                query,
                result,
            } => {
                if generation != self.card_lookup_gen {
                    return;
                }
                self.search.card_lookup_pending = false;
                self.search.pending_card_query.clear();
                if source != self.search.source || self.screen != Screen::Search {
                    return;
                }
                if self.modal.is_some() {
                    return;
                }
                match result {
                    Ok(names) => {
                        let names = dedup_card_names(names);
                        match compare_provider_card_name(&query, &names, 8) {
                            CardNameCheck::Exact(canonical) => {
                                self.search.card_name = canonical.clone();
                                self.status =
                                    format!("Card found on {}: {canonical}", source.label());
                                self.status_error = false;
                            }
                            CardNameCheck::Similar(candidates) => {
                                self.status = format!(
                                    "No exact match on {} for '{query}' — choose a suggestion or skip.",
                                    source.label()
                                );
                                self.status_error = false;
                                self.modal = Some(Modal::CardPick {
                                    query,
                                    candidates,
                                    selected: 0,
                                    target: CardPickTarget::SearchCard,
                                    note: "Choose a similar card, or skip the card filter:".into(),
                                    error: false,
                                });
                            }
                            CardNameCheck::Missing => {
                                self.status =
                                    format!("No cards found on {} for '{query}'.", source.label());
                                self.status_error = false;
                                self.modal = Some(Modal::CardPick {
                                    query,
                                    candidates: Vec::new(),
                                    selected: 0,
                                    target: CardPickTarget::SearchCard,
                                    note: format!(
                                        "{} returned no card suggestions.",
                                        source.label()
                                    ),
                                    error: false,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        self.status = format!("{} card lookup failed: {e}", source.label());
                        self.status_error = true;
                        self.modal = Some(Modal::CardPick {
                            query,
                            candidates: Vec::new(),
                            selected: 0,
                            target: CardPickTarget::SearchCard,
                            note: format!("Card lookup failed: {e}"),
                            error: true,
                        });
                    }
                }
            }
            AppEvent::DeckMeta {
                generation,
                provider_id,
                result,
            } => {
                if generation != self.detail_meta_gen {
                    return;
                }
                let Some(detail) = self.detail.as_mut() else {
                    return;
                };
                if detail.provider_id != provider_id {
                    return;
                }
                self.detail_meta_pending = false;
                match result {
                    Ok(meta) => {
                        self.detail_meta_error = None;
                        for card in &mut detail.cards {
                            if !card.rarity.trim().is_empty() {
                                continue;
                            }
                            let key = card_meta::meta_key(&card.name, &card.set, &card.cn);
                            if let Some(info) = meta.get(&key) {
                                card.rarity = info.rarity.clone();
                            }
                        }
                    }
                    Err(e) => {
                        self.detail_meta_error = Some(e);
                    }
                }
            }
            AppEvent::DeckArena {
                generation,
                provider_id,
                result,
            } => {
                if generation != self.detail_meta_gen {
                    return;
                }
                let Some(detail) = self.detail.as_ref() else {
                    return;
                };
                if detail.provider_id != provider_id {
                    return;
                }
                self.detail_arena_pending = false;
                match result {
                    Ok((arena, cards)) => {
                        self.detail_arena = Some(arena);
                        self.detail_arena_cards = cards;
                        self.detail_arena_error = None;
                    }
                    Err(e) => {
                        self.detail_arena_error = Some(e);
                    }
                }
            }
            AppEvent::DbFormats { formats } => {
                self.db_formats_loading = false;
                match formats {
                    Ok(formats) => {
                        self.db_formats = Some(formats);
                        if self.db_formats_pending_picker {
                            self.db_formats_pending_picker = false;
                            let options = self.db_formats.clone().unwrap_or_default();
                            if !options.is_empty() {
                                let selected = self.format_filter.clone();
                                self.modal = Some(Modal::StringPick {
                                    title: "Match Formats".into(),
                                    options,
                                    selected,
                                    cursor: 0,
                                });
                            }
                        }
                    }
                    Err(e) => {
                        self.status = format!("Failed to load formats: {e}");
                        self.status_error = true;
                        self.db_formats_pending_picker = false;
                    }
                }
            }
        }
    }

    // ── View rebuild (filter + sort) ─────────────────────────────────────────

    fn rebuild_view(&mut self) {
        self.filter_dirty = false;
        self.last_rebuild = Instant::now();

        let prev_id = self
            .pending_selected_id
            .take()
            .or_else(|| self.sorted_ids.get(self.selected).cloned());
        let q = self.quick_filter.to_lowercase();
        let allow_errors = self.params.allow_errors;
        let group = self.group;
        let sort = self.sort;
        let sort_desc = self.sort_desc;
        let params_min = self.params.min;

        let mut ids: Vec<&DeckMatch> = self
            .matches
            .values()
            .filter(|m| {
                if m.ratio() + 1e-9 < params_min {
                    return false;
                }
                if group != GroupFilter::Issues
                    && !allow_errors
                    && m.arena_checked
                    && m.arena.has_errors()
                {
                    return false;
                }
                match group {
                    GroupFilter::All => {}
                    GroupFilter::Normal => {
                        if m.is_mana_deck() || m.is_small() {
                            return false;
                        }
                    }
                    GroupFilter::Mana => {
                        if !m.is_mana_deck() {
                            return false;
                        }
                    }
                    GroupFilter::Small => {
                        if !m.is_small() {
                            return false;
                        }
                    }
                    GroupFilter::Issues => {
                        if !(m.arena_checked && m.arena.has_errors()) {
                            return false;
                        }
                    }
                }
                if !q.is_empty() {
                    let hit = m.name.to_lowercase().contains(&q)
                        || m.provider_id.to_lowercase().contains(&q)
                        || m.format.to_lowercase().contains(&q)
                        || m.source
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .contains(&q);
                    if !hit {
                        return false;
                    }
                }
                if !self.format_filter.is_empty()
                    && !self
                        .format_filter
                        .iter()
                        .any(|fmt| fmt.eq_ignore_ascii_case(&m.format))
                {
                    return false;
                }
                true
            })
            .collect();

        ids.sort_unstable_by(|a, b| {
            let primary = cmp_primary(a, b, sort);
            let primary = if sort_desc {
                primary.reverse()
            } else {
                primary
            };
            primary.then_with(|| a.provider_id.cmp(&b.provider_id))
        });

        self.sorted_ids = ids.into_iter().map(|m| m.provider_id.clone()).collect();

        if let Some(prev) = prev_id {
            if let Some(pos) = self.sorted_ids.iter().position(|id| *id == prev) {
                self.selected = pos;
            } else if self.sorted_ids.is_empty() {
                self.selected = 0;
            } else {
                self.selected = self.selected.min(self.sorted_ids.len() - 1);
            }
        } else if self.sorted_ids.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.sorted_ids.len() - 1);
        }
    }

    // ── Detail ───────────────────────────────────────────────────────────────

    fn load_ownership(&self, provider_id: &str) -> Result<DeckOwnership, String> {
        let collection = self.collection.as_ref().ok_or_else(|| {
            self.collection_error
                .clone()
                .unwrap_or_else(|| "collection not loaded".into())
        })?;
        let db = self.detail_db.as_ref().ok_or_else(|| {
            self.db_error
                .clone()
                .unwrap_or_else(|| "database not opened".into())
        })?;
        let deck = db
            .get_deck(provider_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Deck {provider_id} not found"))?;
        let cards = db.deck_cards(provider_id).map_err(|e| e.to_string())?;
        Ok(DeckOwnership::build(&deck, &cards, collection))
    }

    fn open_detail(&mut self, provider_id: String) {
        self.deck_back_screen = match self.screen {
            Screen::Search => Screen::Search,
            _ => Screen::Matches,
        };
        self.screen = Screen::Deck;
        self.detail_selected = 0;
        self.detail_offset = 0;
        self.detail_meta_gen += 1;
        self.detail_meta_pending = false;
        self.detail_meta_error = None;
        self.detail_arena = None;
        self.detail_arena_pending = false;
        self.detail_arena_error = None;
        self.detail_arena_cards.clear();

        match self.load_ownership(&provider_id) {
            Ok(detail) => {
                self.detail = Some(detail);
            }
            Err(e) => {
                self.detail = None;
                self.status = format!("Failed to open deck: {e}");
                self.status_error = true;
            }
        }
    }

    fn current_deck_card_url(&self) -> Option<String> {
        let detail = self.detail.as_ref()?;
        let card = detail.cards.get(self.detail_selected)?;
        Some(card_info_url(&card.name, &card.set, &card.cn))
    }

    fn open_deck_card_url(&mut self) {
        let Some(url) = self.current_deck_card_url() else {
            self.status = "No card selected".into();
            self.status_error = false;
            return;
        };
        match open_url(&url) {
            Ok(()) => {
                self.status = format!("Opened card info: {url}");
                self.status_error = false;
            }
            Err(e) => {
                self.status = format!("Could not open card info: {e}");
                self.status_error = true;
            }
        }
    }

    fn export_detail(&mut self) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let filename = format!("mtga-deck-{}.txt", detail.provider_id);
        let mut out = String::new();
        let needs = detail.wildcard_needs();
        out.push_str(&format!(
            "// {} [{}]\n// {}\n// Owned: {}/{} ({:.1}%)\n// Wildcards: C {}, U {}, R {}, M {} (total {}{})\n",
            detail.name,
            detail.format,
            detail.url,
            detail.owned_total,
            detail.need_total,
            detail.ratio() * 100.0,
            needs.common,
            needs.uncommon,
            needs.rare,
            needs.mythic,
            needs.total(),
            if needs.unknown > 0 {
                format!(", unknown {}", needs.unknown)
            } else {
                String::new()
            }
        ));
        for c in &detail.cards {
            out.push_str(&format!("{} {} ({}) {}\n", c.need, c.name, c.set, c.cn));
        }
        match std::fs::write(&filename, out) {
            Ok(()) => {
                self.status = format!("Exported decklist to {filename}");
                self.status_error = false;
            }
            Err(e) => {
                self.status = format!("Failed to write {filename}: {e}");
                self.status_error = true;
            }
        }
    }

    fn current_match(&self) -> Option<&DeckMatch> {
        let id = self.sorted_ids.get(self.selected)?;
        self.matches.get(id)
    }

    fn current_detail_url(&self) -> Option<String> {
        match self.screen {
            Screen::Deck => self.detail.as_ref().map(|d| d.url.clone()),
            Screen::Search => {
                let item = self.search.results.get(self.search.selected)?;
                Some(match item.source {
                    SearchSource::Moxfield => {
                        format!("https://www.moxfield.com/decks/{}", item.id)
                    }
                    SearchSource::Archidekt => {
                        format!("https://archidekt.com/decks/{}", item.id)
                    }
                })
            }
            Screen::Matches => self.current_match().map(|m| m.url.clone()),
        }
    }

    fn open_current_url(&mut self) {
        let Some(url) = self.current_detail_url() else {
            return;
        };
        let res = open_url(&url);
        match res {
            Ok(()) => {
                self.status = format!("Opened {url}");
                self.status_error = false;
            }
            Err(e) => {
                self.status = format!("Could not open browser: {e}");
                self.status_error = true;
            }
        }
    }

    fn copy_current_url(&mut self) {
        let Some(url) = self.current_detail_url() else {
            return;
        };
        copy_osc52(&url);
        self.status = "Copied URL to clipboard (OSC 52).".into();
        self.status_error = false;
    }

    // ── Keys ─────────────────────────────────────────────────────────────────

    fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // Ctrl+C quits the TUI but does NOT stop the daemon.
            self.should_quit = true;
            return;
        }
        if self.modal.is_some() {
            self.handle_modal_key(key);
            return;
        }
        if key.code == KeyCode::Char('q') && key.modifiers.is_empty() {
            if self.quit_pending && self.quit_deadline.map(|d| Instant::now() < d).unwrap_or(false) {
                self.should_quit = true;
                return;
            }
            self.quit_pending = true;
            self.quit_deadline = Some(Instant::now() + Duration::from_secs(2));
            self.status = "Press q again to quit (daemon keeps running).".into();
            self.status_error = false;
            return;
        }
        if self.quit_pending && self.quit_deadline.map(|d| Instant::now() >= d).unwrap_or(true) {
            self.quit_pending = false;
            self.quit_deadline = None;
        }
        if !self.quit_pending {
            // clear lingering quit hint
        }
        match self.screen {
            Screen::Matches => self.handle_matches_key(key),
            Screen::Deck => self.handle_deck_key(key),
            Screen::Search => self.handle_search_key(key),
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = self.modal.take() else {
            return;
        };
        match modal {
            Modal::Help => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?') | KeyCode::Char('q') => {}
                _ => self.modal = Some(Modal::Help),
            },
            Modal::Input {
                title,
                mut value,
                kind,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.apply_input(kind, value),
                KeyCode::Backspace => {
                    value.pop();
                    self.modal = Some(Modal::Input { title, value, kind });
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    value.clear();
                    self.modal = Some(Modal::Input { title, value, kind });
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    value.push(c);
                    self.modal = Some(Modal::Input { title, value, kind });
                }
                _ => self.modal = Some(Modal::Input { title, value, kind }),
            },
            Modal::CardPick {
                query,
                candidates,
                selected,
                target,
                note,
                error,
            } => {
                let is_search = matches!(target, CardPickTarget::SearchCard);
                match key.code {
                    KeyCode::Esc => match target {
                        CardPickTarget::SearchCard => self.open_input(
                            InputKind::SearchCard,
                            "Card name (empty = any):",
                            query,
                        ),
                        CardPickTarget::RequiredCards { names, .. } => self.open_input(
                            InputKind::Cards,
                            "Required cards, comma-separated (rescan):",
                            names.join(", "),
                        ),
                    },
                    KeyCode::Char('s') if is_search => self.skip_search_card(),
                    KeyCode::Enter => {
                        if is_search && selected >= candidates.len() {
                            self.skip_search_card();
                        } else {
                            match target {
                                CardPickTarget::SearchCard => {
                                    if let Some(choice) = candidates.get(selected).cloned() {
                                        self.search.card_name = choice.clone();
                                        self.search.card_lookup_pending = false;
                                        self.search.pending_card_query.clear();
                                        self.status = format!(
                                            "Card selected on {}: {choice}",
                                            self.search.source.label()
                                        );
                                        self.status_error = false;
                                    } else {
                                        self.open_input(
                                            InputKind::SearchCard,
                                            "Card name (empty = any):",
                                            query,
                                        );
                                    }
                                }
                                CardPickTarget::RequiredCards { mut names, index } => {
                                    if let Some(choice) = candidates.get(selected).cloned() {
                                        names[index] = choice.clone();
                                        self.status = format!("Card selected: {choice}");
                                        self.status_error = false;
                                        self.validate_required_cards(names, index + 1);
                                    } else {
                                        self.open_input(
                                            InputKind::Cards,
                                            "Required cards, comma-separated (rescan):",
                                            names.join(", "),
                                        );
                                    }
                                }
                            }
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        self.modal = Some(Modal::CardPick {
                            query,
                            candidates,
                            selected: selected.saturating_sub(1),
                            target,
                            note,
                            error,
                        });
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let max = if is_search {
                            candidates.len()
                        } else {
                            candidates.len().saturating_sub(1)
                        };
                        self.modal = Some(Modal::CardPick {
                            query,
                            candidates,
                            selected: (selected + 1).min(max),
                            target,
                            note,
                            error,
                        });
                    }
                    _ => {
                        self.modal = Some(Modal::CardPick {
                            query,
                            candidates,
                            selected,
                            target,
                            note,
                            error,
                        });
                    }
                }
            }
            Modal::Notice { .. } => {}
            Modal::ArenaFormatPick {
                options,
                mut cursor,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if let Some(fmt) = options.get(cursor).copied() {
                        self.arena_format = fmt;
                        self.detail_arena = None;
                        self.detail_arena_cards.clear();
                        self.detail_arena_error = None;
                        self.status = format!("Arena format: {}", fmt);
                        self.status_error = false;
                        self.save_app_state();
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal = Some(Modal::ArenaFormatPick { options, cursor });
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1).min(options.len().saturating_sub(1));
                    self.modal = Some(Modal::ArenaFormatPick { options, cursor });
                }
                _ => {
                    self.modal = Some(Modal::ArenaFormatPick { options, cursor });
                }
            },
            Modal::StringPick {
                title,
                options,
                mut selected,
                mut cursor,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    self.format_filter = selected.clone();
                    self.status = if selected.is_empty() {
                        "Format filter cleared.".into()
                    } else {
                        format!("Formats: {}", selected.join(", "))
                    };
                    self.status_error = false;
                    self.rebuild_view();
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1).min(options.len().saturating_sub(1));
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char(' ') => {
                    if let Some(key) = options.get(cursor).cloned() {
                        if selected.iter().any(|s| s == &key) {
                            selected.retain(|s| s != &key);
                        } else {
                            selected.push(key);
                        }
                    }
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char('a') => {
                    selected = options.clone();
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char('c') => {
                    selected.clear();
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
                _ => {
                    self.modal = Some(Modal::StringPick {
                        title,
                        options,
                        selected,
                        cursor,
                    });
                }
            },
            Modal::FormatPick {
                options,
                mut selected,
                mut cursor,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    self.search.formats = options
                        .iter()
                        .filter(|(key, _)| selected.iter().any(|s| s == key))
                        .map(|(key, _)| (*key).to_string())
                        .collect();
                    self.status = format!("Formats: {}", self.search.formats_display());
                    self.status_error = false;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    cursor = cursor.saturating_sub(1);
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    cursor = (cursor + 1).min(options.len().saturating_sub(1));
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char(' ') => {
                    if let Some((key, _)) = options.get(cursor) {
                        if let Some(pos) = selected.iter().position(|s| s == key) {
                            selected.remove(pos);
                        } else {
                            selected.push((*key).to_string());
                        }
                    }
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char('a') => {
                    if selected.len() == options.len() {
                        selected.clear();
                    } else {
                        selected = options.iter().map(|(key, _)| (*key).to_string()).collect();
                    }
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
                KeyCode::Char('c') => {
                    selected.clear();
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
                _ => {
                    self.modal = Some(Modal::FormatPick {
                        options,
                        selected,
                        cursor,
                    });
                }
            },
        }
    }

    fn open_input(&mut self, kind: InputKind, title: &str, value: String) {
        self.cancel_card_lookup();
        self.modal = Some(Modal::Input {
            title: title.to_string(),
            value,
            kind,
        });
    }

    fn db_card_index(&mut self) -> Result<Arc<Vec<String>>, String> {
        if let Some(index) = &self.db_card_names {
            return Ok(index.clone());
        }
        let db = self.detail_db.as_ref().ok_or_else(|| {
            self.db_error
                .clone()
                .unwrap_or_else(|| "database not loaded".into())
        })?;
        let names = db.card_names().map_err(|e| e.to_string())?;
        let arc = Arc::new(dedup_card_names(names));
        self.db_card_names = Some(arc.clone());
        Ok(arc)
    }

    fn cancel_card_lookup(&mut self) {
        self.card_lookup_gen += 1;
        self.search.card_lookup_pending = false;
        self.search.pending_card_query.clear();
    }

    fn skip_search_card(&mut self) {
        self.search.card_name.clear();
        self.search.card_lookup_pending = false;
        self.search.pending_card_query.clear();
        self.status = "Card filter skipped: searching all cards.".into();
        self.status_error = false;
    }

    fn start_search_card_lookup(&mut self, raw: &str) {
        let query = raw.trim().to_string();
        self.card_lookup_gen += 1;
        let generation = self.card_lookup_gen;
        if query.is_empty() {
            self.search.card_name.clear();
            self.search.card_lookup_pending = false;
            self.search.pending_card_query.clear();
            self.status = "Card filter: any card".into();
            self.status_error = false;
            return;
        }
        let source = self.search.source;
        self.search.card_name.clear();
        self.search.card_lookup_pending = true;
        self.search.pending_card_query = query.clone();
        self.status = format!("Looking up card '{query}' on {}...", source.label());
        self.status_error = false;
        let tx = self.event_tx.clone();
        thread::spawn(move || {
            let result = match source {
                SearchSource::Archidekt => {
                    ArchidektAPI::search_card_names(&query).map_err(|e| e.to_string())
                }
                SearchSource::Moxfield => {
                    MoxfieldAPI::search_card_names(&query, None).map_err(|e| e.to_string())
                }
            };
            let _ = tx.send(AppEvent::CardLookup {
                generation,
                source,
                query,
                result,
            });
        });
    }

    fn validate_required_cards(&mut self, mut names: Vec<String>, start: usize) {
        if names.is_empty() {
            self.params.cards.clear();
            self.start_scan();
            return;
        }
        let index = match self.db_card_index() {
            Ok(index) => index,
            Err(e) => {
                self.status = format!("Card check failed: {e}");
                self.status_error = true;
                return;
            }
        };
        for i in start..names.len() {
            let query = names[i].clone();
            match check_card_name(&query, &index, 8) {
                CardNameCheck::Exact(canonical) => {
                    names[i] = canonical;
                }
                CardNameCheck::Similar(candidates) => {
                    self.modal = Some(Modal::CardPick {
                        query,
                        candidates,
                        selected: 0,
                        target: CardPickTarget::RequiredCards { names, index: i },
                        note: String::new(),
                        error: false,
                    });
                    return;
                }
                CardNameCheck::Missing => {
                    self.status = format!("Card not found in database: '{query}'. Check spelling.");
                    self.status_error = true;
                    self.open_input(
                        InputKind::Cards,
                        "Required cards, comma-separated (rescan):",
                        names.join(", "),
                    );
                    return;
                }
            }
        }
        self.params.cards = names;
        self.start_scan();
    }

    fn open_format_picker(&mut self) {
        self.cancel_card_lookup();
        let options = crate::search::format_options(self.search.source);
        let selected: Vec<String> = self
            .search
            .formats
            .iter()
            .filter(|f| options.iter().any(|(key, _)| key == &f.as_str()))
            .cloned()
            .collect();
        let cursor = selected
            .first()
            .and_then(|first| options.iter().position(|(key, _)| key == first))
            .unwrap_or(0);
        self.modal = Some(Modal::FormatPick {
            options,
            selected,
            cursor,
        });
    }

    fn apply_input(&mut self, kind: InputKind, value: String) {
        match kind {
            InputKind::QuickFilter => {
                self.quick_filter = value.trim().to_string();
                self.rebuild_view();
            }
            InputKind::Min => {
                let trimmed = value.trim().trim_end_matches('%');
                match trimmed.parse::<f64>() {
                    Ok(mut v) => {
                        if v > 1.0 {
                            v /= 100.0;
                        }
                        self.params.min = v.clamp(0.0, 1.0);
                        self.start_scan();
                    }
                    Err(_) => {
                        self.status = format!("Invalid percentage: '{value}'");
                        self.status_error = true;
                    }
                }
            }
            InputKind::MinSize => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    self.params.min_size = None;
                    self.start_scan();
                    return;
                }
                match trimmed.parse::<u32>() {
                    Ok(v) => {
                        self.params.min_size = Some(v);
                        self.start_scan();
                    }
                    Err(_) => {
                        self.status = format!("Invalid deck size: '{value}'");
                        self.status_error = true;
                    }
                }
            }
            InputKind::Name => {
                let trimmed = value.trim();
                self.params.name = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
                self.start_scan();
            }
            InputKind::Cards => {
                let cards: Vec<String> = value
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                self.validate_required_cards(cards, 0);
            }
            InputKind::SearchCard => self.start_search_card_lookup(&value),
            InputKind::SearchDeck => self.search.deck_name = value.trim().to_string(),
            InputKind::SearchLimit => {
                let trimmed = value.trim();
                match trimmed.parse::<u32>() {
                    Ok(v) if v > 0 => self.search.limit = v.to_string(),
                    _ => {
                        self.status =
                            format!("Invalid limit: '{value}' (expected positive number)");
                        self.status_error = true;
                    }
                }
            }
            InputKind::CollectionPath => {
                let trimmed = value.trim().to_string();
                if trimmed.is_empty() {
                    self.status = "Collection path cannot be empty.".into();
                    self.status_error = true;
                    self.modal = Some(Modal::Input {
                        title: "Path to MTGA collection JSON:".into(),
                        value: trimmed,
                        kind: InputKind::CollectionPath,
                    });
                    return;
                }
                self.collection_path = trimmed.clone();
                self.load_collection();
                if self.collection.is_some() {
                    save_collection_path(&trimmed);
                    self.status = format!("Collection loaded: {}", self.collection_path);
                    self.status_error = false;
                } else {
                    let err = self
                        .collection_error
                        .clone()
                        .unwrap_or_else(|| "Failed to load collection".into());
                    self.status = err;
                    self.status_error = true;
                    self.modal = Some(Modal::Input {
                        title: "Path to MTGA collection JSON:".into(),
                        value: trimmed,
                        kind: InputKind::CollectionPath,
                    });
                }
            }
        }
    }

    fn edit_matches_field(&mut self, focus: usize) {
        match focus {
            0 => {
                let val = format!("{:.0}", self.params.min * 100.0);
                self.open_input(InputKind::Min, "Minimum owned % (rescan):", val);
            }
            1 => {
                let val = self.params.min_size.map(|v| v.to_string()).unwrap_or_default();
                self.open_input(InputKind::MinSize, "Minimum deck size (rescan, empty = any):", val);
            }
            2 => {
                let val = self.params.name.clone().unwrap_or_default();
                self.open_input(InputKind::Name, "Deck name filter (rescan, empty = any):", val);
            }
            3 => {
                let val = self.params.cards.join(", ");
                self.open_input(InputKind::Cards, "Required cards, comma-separated (rescan):", val);
            }
            4 => {
                self.params.skip_arena = !self.params.skip_arena;
                self.status = if self.params.skip_arena {
                    "Arena check disabled for scan; rescanning...".into()
                } else {
                    "Arena check enabled for scan; rescanning...".into()
                };
                self.start_scan();
            }
            5 => {
                self.params.allow_errors = !self.params.allow_errors;
                self.status = format!(
                    "Arena error decks: {}",
                    if self.params.allow_errors { "shown" } else { "hidden" }
                );
                self.status_error = false;
                self.rebuild_view();
            }
            6 => {
                self.sort = self.sort.next();
                self.rebuild_view();
            }
            7 => {
                self.group = self.group.next();
                self.rebuild_view();
            }
            8 => {
                let val = self.quick_filter.clone();
                self.open_input(InputKind::QuickFilter, "Quick filter (name / id / format):", val);
            }
            9 => {
                if let Some(options) = self.db_formats.clone() {
                    if options.is_empty() {
                        self.status = "No formats available to filter.".into();
                        self.status_error = true;
                        return;
                    }
                    let selected = self.format_filter.clone();
                    self.modal = Some(Modal::StringPick {
                        title: "Match Formats".into(),
                        options,
                        selected,
                        cursor: 0,
                    });
                } else {
                    self.status = "Loading formats...".into();
                    self.status_error = false;
                }
            }
            _ => {}
        }
    }

    fn handle_matches_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Up || key.code == KeyCode::Char('k') {
            if self.matches_form_focused {
                self.matches_field_focus = self.matches_field_focus.saturating_sub(1);
                return;
            }
        }
        if key.code == KeyCode::Down || key.code == KeyCode::Char('j') {
            if self.matches_form_focused {
                self.matches_field_focus = (self.matches_field_focus + 1).min(MATCHES_FIELD_COUNT - 1);
                return;
            }
        }
        if key.code == KeyCode::Tab {
            self.matches_form_focused = !self.matches_form_focused;
            return;
        }
        if key.code == KeyCode::Enter && self.matches_form_focused {
            self.edit_matches_field(self.matches_field_focus);
            return;
        }
        match key.code {
            KeyCode::Char('q') => {}
            KeyCode::Char('?') => {
                self.cancel_card_lookup();
                self.modal = Some(Modal::Help);
            }
            KeyCode::Char('1') => self.screen = Screen::Matches,
            KeyCode::Char('2') => self.screen = Screen::Search,
            KeyCode::Char('3') => {
                if self.detail.is_some() {
                    self.screen = Screen::Deck;
                }
            }
            KeyCode::Tab => self.screen = Screen::Search,
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.selected + 1 < self.sorted_ids.len() {
                    self.selected += 1;
                }
            }
            KeyCode::PageUp => {
                self.selected = self.selected.saturating_sub(10);
            }
            KeyCode::PageDown => {
                self.selected = (self.selected + 10).min(self.sorted_ids.len().saturating_sub(1));
            }
            KeyCode::Home => self.selected = 0,
            KeyCode::End => {
                self.selected = self.sorted_ids.len().saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(id) = self.sorted_ids.get(self.selected).cloned() {
                    self.open_detail(id);
                }
            }
            KeyCode::Char('/') => {
                let val = self.quick_filter.clone();
                self.open_input(
                    InputKind::QuickFilter,
                    "Quick filter (name / id / format):",
                    val,
                );
            }
            KeyCode::Char('f') => {
                if let Some(options) = self.db_formats.clone() {
                    if options.is_empty() {
                        self.status = "No formats available to filter.".into();
                        self.status_error = true;
                        return;
                    }
                    let selected = self.format_filter.clone();
                    self.modal = Some(Modal::StringPick {
                        title: "Match Formats".into(),
                        options,
                        selected,
                        cursor: 0,
                    });
                } else if !self.db_formats_loading {
                    self.db_formats_loading = true;
                    self.db_formats_pending_picker = true;
                    self.status = "Loading formats...".into();
                    self.status_error = false;
                    let db_path = self.db_path.clone();
                    let tx = self.event_tx.clone();
                    thread::spawn(move || {
                        let result = Db::open_readonly(&db_path)
                            .and_then(|db| db.distinct_formats())
                            .map_err(|e| e.to_string());
                        let _ = tx.send(AppEvent::DbFormats { formats: result });
                    });
                }
            }
            KeyCode::Char('m') => {
                let val = format!("{:.0}", self.params.min * 100.0);
                self.open_input(InputKind::Min, "Minimum owned % (rescan):", val);
            }
            KeyCode::Char('z') => {
                let val = self
                    .params
                    .min_size
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                self.open_input(
                    InputKind::MinSize,
                    "Minimum deck size (rescan, empty = any):",
                    val,
                );
            }
            KeyCode::Char('n') => {
                let val = self.params.name.clone().unwrap_or_default();
                self.open_input(
                    InputKind::Name,
                    "Deck name filter (rescan, empty = any):",
                    val,
                );
            }
            KeyCode::Char('c') => {
                let val = self.params.cards.join(", ");
                self.open_input(
                    InputKind::Cards,
                    "Required cards, comma-separated (rescan):",
                    val,
                );
            }
            KeyCode::Char('a') => {
                self.params.skip_arena = !self.params.skip_arena;
                self.status = if self.params.skip_arena {
                    "Arena check disabled for scan; rescanning...".into()
                } else {
                    "Arena check enabled for scan; rescanning...".into()
                };
                self.start_scan();
            }
            KeyCode::Char('e') => {
                self.params.allow_errors = !self.params.allow_errors;
                self.status = format!(
                    "Arena error decks: {}",
                    if self.params.allow_errors {
                        "shown"
                    } else {
                        "hidden"
                    }
                );
                self.status_error = false;
                self.rebuild_view();
            }
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.rebuild_view();
            }
            KeyCode::Char('S') => {
                self.sort_desc = !self.sort_desc;
                self.rebuild_view();
            }
            KeyCode::Char('g') => {
                self.group = self.group.next();
                self.rebuild_view();
            }
            KeyCode::Char('r') => self.start_scan(),
            KeyCode::Char('x') => self.cancel_scan(),
            KeyCode::Char('o') => self.open_current_url(),
            KeyCode::Char('y') => self.copy_current_url(),
            KeyCode::Esc => {
                if !self.quick_filter.is_empty() {
                    self.quick_filter.clear();
                    self.rebuild_view();
                }
            }
            _ => {}
        }
    }

    fn handle_collection_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => {}
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('1') => {
                self.cancel_card_lookup();
                self.screen = Screen::Matches;
            }
            KeyCode::Char('2') => self.screen = Screen::Search,
            KeyCode::Char('3') => {
                if self.detail.is_some() {
                    self.cancel_card_lookup();
                    self.screen = Screen::Deck;
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {}
            KeyCode::Esc | KeyCode::Backspace => {
                self.cancel_card_lookup();
                self.screen = Screen::Matches;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.search.selected = self.search.selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let max = self.search.results.len().saturating_sub(1);
                self.search.selected = (self.search.selected + 1).min(max);
            }
            KeyCode::PageUp => {
                self.search.selected = self.search.selected.saturating_sub(10);
            }
            KeyCode::PageDown => {
                let max = self.search.results.len().saturating_sub(1);
                self.search.selected = (self.search.selected + 10).min(max);
            }
            KeyCode::Home => self.search.selected = 0,
            KeyCode::End => {
                self.search.selected = self.search.results.len().saturating_sub(1);
            }
            KeyCode::Enter => self.open_search_result(),
            KeyCode::Char('a') => self.toggle_search_mode(),
            KeyCode::Char('c') => {
                match self.search.auto_source {
                    AutoSource::Collection => {
                        // Read clipboard directly and validate; no input box.
                        match read_clipboard_text() {
                            Ok(text) => match parse_clipboard_deck(&text, self.detail_db.as_ref()) {
                                Ok(cards) => {
                                    self.search.auto_source = AutoSource::Clipboard;
                                    self.search.auto_cards = cards;
                                    self.search.auto_completed.clear();
                                    self.search.auto_index = 0;
                                    self.search.auto_running = false;
                                    self.search.auto_parse_error = None;
                                    self.modal = Some(Modal::Notice {
                                        message: format!(
                                            "Deck parsed: {} cards.",
                                            self.search.auto_cards.len()
                                        ),
                                        deadline: Instant::now() + Duration::from_secs(2),
                                    });
                                    self.status = format!(
                                        "Auto source: clipboard ({} cards).",
                                        self.search.auto_cards.len()
                                    );
                                    self.status_error = false;
                                }
                                Err(e) => {
                                    self.search.auto_parse_error = Some(e.clone());
                                    self.status = e;
                                    self.status_error = true;
                                    self.modal = Some(Modal::Notice {
                                        message: self.status.clone(),
                                        deadline: Instant::now() + Duration::from_secs(2),
                                    });
                                }
                            },
                            Err(e) => {
                                self.status = e;
                                self.status_error = true;
                                self.modal = Some(Modal::Notice {
                                    message: self.status.clone(),
                                    deadline: Instant::now() + Duration::from_secs(2),
                                });
                            }
                        }
                    }
                    AutoSource::Clipboard => {
                        self.search.auto_source = AutoSource::Collection;
                        self.search.auto_completed.clear();
                        self.search.auto_index = 0;
                        self.search.auto_running = false;
                        self.refresh_auto_search_cards();
                        self.status = "Auto source: collection.".into();
                        self.status_error = false;
                    }
                }
            }
            KeyCode::Char('f') => self.open_format_picker(),
            KeyCode::Char('s') => self.start_search(),
            KeyCode::Char('x') => self.cancel_search(),
            KeyCode::Char('R') => {
                clear_collection_search_saved_state();
                self.search.auto_index = 0;
                self.search.auto_completed.clear();
                self.search.auto_running = false;
                self.status = "Collection search state reset.".into();
                self.status_error = false;
            }
            KeyCode::Char('o') => self.open_current_url(),
            KeyCode::Char('y') => self.copy_current_url(),
            _ => {}
        }
    }

    fn run_deck_action(&mut self, focus: usize) {
        match focus {
            0 => self.open_deck_card_url(),
            1 => self.load_deck_wildcards(),
            2 => self.load_deck_arena(),
            3 => {
                let options = ArenaFormat::all().to_vec();
                let cursor = options
                    .iter()
                    .position(|f| *f == self.arena_format)
                    .unwrap_or(0);
                self.modal = Some(Modal::ArenaFormatPick { options, cursor });
            }
            4 => {
                if let Some(detail) = self.detail.as_ref() {
                    if let Some(card) = detail.cards.get(self.detail_selected) {
                        let card_name = card.name.clone();
                        self.params.cards = vec![card_name.clone()];
                        self.params.name = None;
                        self.quick_filter.clear();
                        self.screen = Screen::Matches;
                        self.start_scan();
                        self.status = format!("Scanning decks containing {card_name}...");
                        self.status_error = false;
                    } else {
                        self.status = "No card selected".into();
                        self.status_error = false;
                    }
                }
            }
            5 => {
                if let Some(detail) = self.detail.as_ref() {
                    if let Some(card) = detail.cards.get(self.detail_selected) {
                        let card_name = card.name.clone();
                        self.search.card_name = card_name.clone();
                        self.search.mode = SearchMode::Manual;
                        self.screen = Screen::Search;
                        self.start_search();
                        self.status = format!("Searching decks containing {card_name}...");
                        self.status_error = false;
                    } else {
                        self.status = "No card selected".into();
                        self.status_error = false;
                    }
                }
            }
            6 => self.export_detail(),
            7 => self.open_current_url(),
            8 => self.copy_current_url(),
            _ => {}
        }
    }

    fn handle_deck_key(&mut self, key: KeyEvent) {
        let max_len = self
            .detail
            .as_ref()
            .map(|d| d.cards.len().saturating_sub(1))
            .unwrap_or(0);
        if key.code == KeyCode::Up || key.code == KeyCode::Char('k') {
            if self.deck_form_focused {
                self.deck_field_focus = self.deck_field_focus.saturating_sub(1);
                return;
            }
        }
        if key.code == KeyCode::Down || key.code == KeyCode::Char('j') {
            if self.deck_form_focused {
                self.deck_field_focus = (self.deck_field_focus + 1).min(DECK_FIELD_COUNT - 1);
                return;
            }
        }
        if key.code == KeyCode::Tab {
            self.deck_form_focused = !self.deck_form_focused;
            return;
        }
        if key.code == KeyCode::Enter && self.deck_form_focused {
            self.run_deck_action(self.deck_field_focus);
            return;
        }
        match key.code {
            KeyCode::Char('q') => {}
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('1') => self.screen = Screen::Matches,
            KeyCode::Char('2') => self.screen = Screen::Search,
            KeyCode::Char('3') => self.screen = Screen::Deck,
            KeyCode::Tab => self.screen = Screen::Matches,
            KeyCode::Esc | KeyCode::Backspace => self.screen = self.deck_back_screen,
            KeyCode::Up | KeyCode::Char('k') => {
                self.detail_selected = self.detail_selected.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.detail_selected < max_len {
                    self.detail_selected += 1;
                }
            }
            KeyCode::PageUp => {
                self.detail_selected = self.detail_selected.saturating_sub(15);
            }
            KeyCode::PageDown => {
                self.detail_selected = (self.detail_selected + 15).min(max_len);
            }
            KeyCode::Home => self.detail_selected = 0,
            KeyCode::End => self.detail_selected = max_len,
            KeyCode::Enter => self.open_deck_card_url(),
            KeyCode::Char('w') => self.load_deck_wildcards(),
            KeyCode::Char('a') => self.load_deck_arena(),
            KeyCode::Char('f') => {
                let options = ArenaFormat::all().to_vec();
                let cursor = options
                    .iter()
                    .position(|f| *f == self.arena_format)
                    .unwrap_or(0);
                self.modal = Some(Modal::ArenaFormatPick { options, cursor });
            }
            KeyCode::Char('m') => {
                if let Some(detail) = self.detail.as_ref() {
                    if let Some(card) = detail.cards.get(self.detail_selected) {
                        let card_name = card.name.clone();
                        self.params.cards = vec![card_name.clone()];
                        self.params.name = None;
                        self.quick_filter.clear();
                        self.screen = Screen::Matches;
                        self.start_scan();
                        self.status = format!("Scanning decks containing {card_name}...");
                        self.status_error = false;
                    } else {
                        self.status = "No card selected".into();
                        self.status_error = false;
                    }
                }
            }
            KeyCode::Char('s') => {
                if let Some(detail) = self.detail.as_ref() {
                    if let Some(card) = detail.cards.get(self.detail_selected) {
                        let card_name = card.name.clone();
                        self.search.card_name = card_name.clone();
                        self.search.mode = SearchMode::Manual;
                        self.screen = Screen::Search;
                        self.start_search();
                        self.status = format!("Searching decks containing {card_name}...");
                        self.status_error = false;
                    } else {
                        self.status = "No card selected".into();
                        self.status_error = false;
                    }
                }
            }
            KeyCode::Char('e') => self.export_detail(),
            KeyCode::Char('o') => self.open_current_url(),
            KeyCode::Char('y') => self.copy_current_url(),
            _ => {}
        }
    }

    fn refresh_auto_search_cards(&mut self) {
        self.search.auto_parse_error = None;
        match self.search.auto_source {
            AutoSource::Collection => {
                self.search.auto_cards = self
                    .collection
                    .as_ref()
                    .map(|collection| {
                        let mut seen = HashSet::new();
                        collection
                            .cards
                            .iter()
                            .filter_map(|card| {
                                let name = card.name.trim().to_string();
                                if name.is_empty() {
                                    return None;
                                }
                                let key = normalize_name(&name);
                                if !seen.insert(key) {
                                    return None;
                                }
                                Some(name)
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            AutoSource::Clipboard => {
                if self.search.auto_cards.is_empty() {
                    self.search.auto_parse_error =
                        Some("Paste a deck with c, then validate.".into());
                } else {
                    self.search.auto_parse_error = None;
                }
            }
        }
        if self.search.auto_index >= self.search.auto_cards.len() {
            self.search.auto_index = 0;
        }
    }

    fn toggle_search_mode(&mut self) {
        if self.search.running || self.search.auto_running {
            self.status = "Stop the current search before switching modes.".into();
            self.status_error = true;
            return;
        }
        match self.search.mode {
            SearchMode::Manual => {
                self.refresh_auto_search_cards();
                if self.search.auto_index >= self.search.auto_cards.len() {
                    self.search.auto_index = 0;
                }
                self.search.mode = SearchMode::Collection;
                self.search.auto_running = false;
                self.search.set_source(SearchSource::Moxfield);
                self.search.limit = "100000".into();
                self.status = format!(
                    "Auto search mode: {} collection cards, Moxfield, limit 100000.",
                    self.search.auto_cards.len()
                );
                self.status_error = false;
            }
            SearchMode::Collection => {
                self.search.mode = SearchMode::Random;
                self.search.auto_running = false;
                self.search.set_source(SearchSource::Moxfield);
                self.search.focus_results = false;
                self.status =
                    "Random mode: Moxfield, 5 random pages per batch, repeats until cancelled."
                        .into();
                self.status_error = false;
            }
            SearchMode::Random => {
                self.search.mode = SearchMode::Manual;
                self.search.focus_results = false;
                self.status = "Manual search mode.".into();
                self.status_error = false;
            }
        }
    }

    fn search_mode_name(&self) -> &'static str {
        match self.search.mode {
            SearchMode::Manual => "manual",
            SearchMode::Collection => "collection",
            SearchMode::Random => "random",
        }
    }

    fn start_collection_search(&mut self) {
        self.search.cancelled_by_user = false;
        if self.search.running || self.search.auto_running {
            self.status = "Search is already running (press x to cancel).".into();
            self.status_error = false;
            return;
        }
        self.refresh_auto_search_cards();
        if let Some(err) = &self.search.auto_parse_error {
            self.status = err.clone();
            self.status_error = true;
            return;
        }
        if self.search.auto_cards.is_empty() {
            self.status = "No cards available for auto search.".into();
            self.status_error = true;
            return;
        }
        // Resume from saved completed cards only when settings still match.
        if self.search.auto_completed.is_empty() {
            if let Some(saved) = load_collection_search_saved_state(&self.collection_path) {
                self.search.auto_completed = saved.completed.into_iter().collect();
            }
        }
        let total = self.search.auto_cards.len();
        self.search.auto_index = self
            .search
            .auto_cards
            .iter()
            .position(|name| !self.search.auto_completed.contains(&normalize_name(name)))
            .unwrap_or(total);
        if self.search.auto_index >= total {
            self.search.auto_running = false;
            self.status = format!(
                "Collection search already completed: {}/{} cards.",
                self.search.auto_completed.len(),
                total
            );
            self.status_error = false;
            clear_collection_search_saved_state();
            return;
        }
        self.search.auto_running = true;
        if self.search.auto_source == AutoSource::Collection {
            save_collection_search_saved_state(
                &self.collection_path,
                &self
                    .search
                    .auto_completed
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                self.search.source.label(),
                &self.search.formats,
            );
        }
        self.start_collection_card_search();
    }

    fn start_collection_card_search(&mut self) {
        if !self.search.auto_running {
            return;
        }
        if self.search.auto_index >= self.search.auto_cards.len() {
            self.search.auto_running = false;
            self.status = format!(
                "Collection search finished: {} cards processed.",
                self.search.auto_cards.len()
            );
            self.status_error = false;
            return;
        }
        let card = self.search.auto_cards[self.search.auto_index].clone();
        let total = self.search.auto_cards.len();
        let idx = self.search.auto_index;
        self.search.card_name = card.clone();
        self.start_manual_search();
        self.status = format!("Collection search {}/{}: {}", idx + 1, total, card);
        self.status_error = false;
    }

    fn start_search(&mut self) {
        if self.search.mode == SearchMode::Collection {
            self.start_collection_search();
        } else {
            self.start_manual_search();
        }
    }

    fn start_manual_search(&mut self) {
        self.search.cancelled_by_user = false;
        if self.search.running {
            self.status = "Search is already running (press x to cancel).".into();
            self.status_error = false;
            return;
        }
        if self.search.card_lookup_pending {
            self.status = format!(
                "Card lookup on {} is still running...",
                self.search.source.label()
            );
            self.status_error = false;
            return;
        }
        let is_random = self.search.mode == SearchMode::Random;
        let limit: u32 = if is_random {
            0
        } else {
            match self.search.limit.parse() {
                Ok(v) if v > 0 => v,
                _ => {
                    self.status = format!("Invalid limit: '{}'", self.search.limit);
                    self.status_error = true;
                    return;
                }
            }
        };
        if let Some(old) = self.search.cancel.take() {
            old.store(true, Ordering::SeqCst);
        }
        self.search_gen += 1;
        let generation = self.search_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        self.search.cancel = Some(cancel.clone());
        self.search.running = true;
        self.search.focus_results = true;
        self.search.found = 0;
        self.search.total = 0;
        self.search.fetched = 0;
        self.search.skipped = 0;
        self.search.results.clear();
        self.search.selected = 0;
        self.search.offset = 0;
        self.search.message = if is_random {
            "Starting random search...".into()
        } else {
            "Starting search...".into()
        };
        self.status = if is_random {
            "Searching random Moxfield pages...".into()
        } else {
            format!("Searching {}...", self.search.source.label())
        };
        self.status_error = false;

        let source = if is_random {
            SearchSource::Moxfield
        } else {
            self.search.source
        };
        let params = SearchJobParams {
            db_path: self.db_path.clone(),
            source,
            card_name: if is_random || self.search.card_name.trim().is_empty() {
                None
            } else {
                Some(self.search.card_name.trim().to_string())
            },
            deck_name: if is_random || self.search.deck_name.trim().is_empty() {
                None
            } else {
                Some(self.search.deck_name.trim().to_string())
            },
            formats: self.search.formats.clone(),
            limit,
            force: self.search.force,
            random: is_random,
        };
        if let Some(client) = self.daemon.as_mut() {
            // Run search in the daemon so it persists across TUI restarts.
            match client.start_search(params) {
                Ok(g) if g > 0 => {
                    self.search_gen = g;
                    self.search.running = true;
                }
                Ok(_) => {
                    self.search.running = true;
                }
                Err(e) => {
                    self.status = format!("Daemon search failed: {e}");
                    self.status_error = true;
                    return;
                }
            }
        } else {
            // Embedded fallback.
            let tx = self.event_tx.clone();
            let (jtx, jrx) = std::sync::mpsc::channel::<(u64, SearchEvent)>();
            thread::spawn(move || run_search_job(params, cancel, generation, jtx));
            thread::spawn(move || {
                while let Ok((g, ev)) = jrx.recv() {
                    let _ = tx.send(AppEvent::Search { generation: g, event: ev });
                }
            });
        }
    }

    fn cancel_search(&mut self) {
        self.search.cancelled_by_user = true;
        if self.search.mode == SearchMode::Collection
            && self.search.auto_running
            && self.search.auto_source == AutoSource::Collection
        {
            save_collection_search_saved_state(
                &self.collection_path,
                &self
                    .search
                    .auto_completed
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                self.search.source.label(),
                &self.search.formats,
            );
        }
        self.search.auto_running = false;
        if !self.search.running {
            return;
        }
        if let Some(client) = self.daemon.as_mut() {
            let _ = client.cancel_search();
        } else if let Some(cancel) = self.search.cancel.as_ref() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.search.running = false;
        self.search.message = "Cancelled".into();
        self.status = "Search cancelled.".into();
        self.status_error = false;
    }

    fn open_search_result(&mut self) {
        let Some(item) = self.search.results.get(self.search.selected).cloned() else {
            return;
        };
        let SearchDeckItem { id, status, .. } = item;
        match status {
            SearchDeckStatus::Saved | SearchDeckStatus::Skipped => self.open_detail(id),
            SearchDeckStatus::Pending | SearchDeckStatus::Fetching => {
                self.status = "Deck is still being fetched...".into();
                self.status_error = false;
            }
            SearchDeckStatus::Error(e) => {
                self.status = format!("Deck fetch failed: {e}");
                self.status_error = true;
            }
        }
    }

    fn toggle_search_source(&mut self) {
        let next = self.search.source.other();
        let existing = if self.search.card_lookup_pending {
            self.search.pending_card_query.trim().to_string()
        } else {
            self.search.card_name.trim().to_string()
        };
        self.cancel_card_lookup();
        self.search.set_source(next);
        if existing.is_empty() {
            self.status = format!("Search source: {}", next.label());
            self.status_error = false;
        } else {
            self.start_search_card_lookup(&existing);
        }
    }

    fn edit_search_field(&mut self, focus: usize) {
        match focus {
            0 => self.toggle_search_source(),
            1 => {
                let value = if self.search.card_lookup_pending {
                    self.search.pending_card_query.clone()
                } else {
                    self.search.card_name.clone()
                };
                self.open_input(InputKind::SearchCard, "Card name (empty = any):", value);
            }
            2 => {
                let value = self.search.deck_name.clone();
                self.open_input(InputKind::SearchDeck, "Deck name (empty = any):", value);
            }
            3 => self.open_format_picker(),
            4 => {
                let value = self.search.limit.clone();
                self.open_input(InputKind::SearchLimit, "Limit (number of decks):", value);
            }
            5 => {
                self.search.force = !self.search.force;
                self.status = format!(
                    "Force refetch: {}",
                    if self.search.force { "yes" } else { "no" }
                );
                self.status_error = false;
            }
            _ => {}
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        match self.search.mode {
            SearchMode::Manual => self.handle_manual_search_key(key),
            SearchMode::Collection => self.handle_collection_search_key(key),
            SearchMode::Random => self.handle_random_search_key(key),
        }
    }

    fn handle_random_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => {}
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('1') => {
                self.cancel_card_lookup();
                self.screen = Screen::Matches;
            }
            KeyCode::Char('2') => self.screen = Screen::Search,
            KeyCode::Char('3') => {
                if self.detail.is_some() {
                    self.cancel_card_lookup();
                    self.screen = Screen::Deck;
                }
            }
            KeyCode::Tab => {
                self.search.focus_results = !self.search.focus_results;
            }
            KeyCode::BackTab => self.search.focus_results = false,
            KeyCode::Esc | KeyCode::Backspace => {
                if self.search.focus_results && !self.search.results.is_empty() {
                    self.search.focus_results = false;
                } else {
                    self.cancel_card_lookup();
                    self.screen = Screen::Matches;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.search.focus_results {
                    self.search.selected = self.search.selected.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.search.focus_results {
                    let max = self.search.results.len().saturating_sub(1);
                    self.search.selected = (self.search.selected + 1).min(max);
                }
            }
            KeyCode::PageUp => {
                if self.search.focus_results {
                    self.search.selected = self.search.selected.saturating_sub(10);
                }
            }
            KeyCode::PageDown => {
                if self.search.focus_results {
                    let max = self.search.results.len().saturating_sub(1);
                    self.search.selected = (self.search.selected + 10).min(max);
                }
            }
            KeyCode::Home => {
                if self.search.focus_results {
                    self.search.selected = 0;
                }
            }
            KeyCode::End => {
                if self.search.focus_results {
                    self.search.selected = self.search.results.len().saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                if self.search.focus_results {
                    self.open_search_result();
                }
            }
            KeyCode::Char('a') => self.toggle_search_mode(),
            KeyCode::Char('f') => self.open_format_picker(),
            KeyCode::Char('s') => self.start_search(),
            KeyCode::Char('x') => self.cancel_search(),
            KeyCode::Char('o') => self.open_current_url(),
            KeyCode::Char('y') => self.copy_current_url(),
            _ => {}
        }
    }

    fn handle_manual_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('q') => {}
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            KeyCode::Char('1') => {
                self.cancel_card_lookup();
                self.screen = Screen::Matches;
            }
            KeyCode::Char('2') => self.screen = Screen::Search,
            KeyCode::Char('3') => {
                if self.detail.is_some() {
                    self.cancel_card_lookup();
                    self.screen = Screen::Deck;
                }
            }
            KeyCode::Tab => {
                if self.search.mode == SearchMode::Manual {
                    self.search.focus_results = !self.search.focus_results;
                }
            }
            KeyCode::BackTab => {
                self.search.focus_results = false;
            }
            KeyCode::Esc => {
                if self.search.mode == SearchMode::Collection {
                    self.cancel_card_lookup();
                    self.screen = Screen::Matches;
                } else if self.search.focus_results && !self.search.results.is_empty() {
                    self.search.focus_results = false;
                } else {
                    self.cancel_card_lookup();
                    self.screen = Screen::Matches;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.search.focus_results {
                    self.search.selected = self.search.selected.saturating_sub(1);
                } else {
                    self.search.field_focus = self.search.field_focus.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.search.focus_results {
                    let max = self.search.results.len().saturating_sub(1);
                    self.search.selected = (self.search.selected + 1).min(max);
                } else {
                    self.search.field_focus =
                        (self.search.field_focus + 1).min(SearchState::FIELD_COUNT - 1);
                }
            }
            KeyCode::PageUp => {
                if self.search.focus_results {
                    self.search.selected = self.search.selected.saturating_sub(10);
                }
            }
            KeyCode::PageDown => {
                if self.search.focus_results {
                    let max = self.search.results.len().saturating_sub(1);
                    self.search.selected = (self.search.selected + 10).min(max);
                }
            }
            KeyCode::Home => {
                if self.search.focus_results {
                    self.search.selected = 0;
                }
            }
            KeyCode::End => {
                if self.search.focus_results {
                    self.search.selected = self.search.results.len().saturating_sub(1);
                }
            }
            KeyCode::Enter => {
                if self.search.focus_results || self.search.mode == SearchMode::Collection {
                    self.open_search_result();
                } else {
                    let focus = self.search.field_focus;
                    self.edit_search_field(focus);
                }
            }
            KeyCode::Char(' ') => {
                if !self.search.focus_results
                    && (self.search.field_focus == 0 || self.search.field_focus == 5)
                {
                    let focus = self.search.field_focus;
                    self.edit_search_field(focus);
                }
            }
            KeyCode::Char('a') => self.toggle_search_mode(),
            KeyCode::Char('f') => self.open_format_picker(),
            KeyCode::Char('s') => self.start_search(),
            KeyCode::Char('x') => self.cancel_search(),
            KeyCode::Char('R') => {
                clear_collection_search_saved_state();
                self.search.auto_index = 0;
                self.search.auto_completed.clear();
                self.search.auto_running = false;
                self.status = "Collection search state reset.".into();
                self.status_error = false;
            }
            KeyCode::Char('o') => self.open_current_url(),
            KeyCode::Char('y') => self.copy_current_url(),
            _ => {}
        }
    }

    // ── Main loop ────────────────────────────────────────────────────────────

    fn run_loop(
        &mut self,
        terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    ) -> io::Result<()> {
        let mut redraw = true;
        loop {
            let mut changed = false;

            while let Ok(ev) = self.event_rx.try_recv() {
                let is_progress = matches!(
                    ev,
                    AppEvent::Scan {
                        event: ScanEvent::Progress { .. },
                        ..
                    }
                );
                self.handle_app_event(ev);
                changed = true;
                if is_progress {
                    self.last_redraw = Instant::now();
                    terminal.draw(|f| self.draw(f))?;
                }
            }
            if let Some(client) = self.daemon.as_mut() {
                let msgs = client.drain();
                if !msgs.is_empty() {
                    changed = true;
                }
                for msg in msgs {
                    let is_progress = matches!(
                        msg,
                        DaemonMsg::ScanDelta {
                            event: ScanEvent::Progress { .. },
                            ..
                        }
                    );
                    self.handle_daemon_msg(msg);
                    if is_progress {
                        self.last_redraw = Instant::now();
                        terminal.draw(|f| self.draw(f))?;
                    }
                }
            }

            if self.filter_dirty
                && (!self.scanning || self.last_rebuild.elapsed() >= Duration::from_millis(100))
            {
                self.rebuild_view();
                changed = true;
            }
            if changed {
                redraw = true;
            }

            if let Some(Modal::Notice { deadline, .. }) = &self.modal {
                if Instant::now() >= *deadline {
                    self.modal = None;
                    redraw = true;
                }
            }
            if redraw {
                terminal.draw(|f| self.draw(f))?;
                redraw = false;
            }

            let poll_timeout = if self.filter_dirty {
                Duration::from_millis(25)
            } else {
                Duration::from_millis(100)
            };
            if event::poll(poll_timeout)? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        self.handle_key(key);
                        redraw = true;
                    }
                    Event::Resize(_, _) => redraw = true,
                    _ => {}
                }
            }
            if self.should_quit {
                break;
            }
        }
        Ok(())
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(1),
                Constraint::Length(3),
            ])
            .split(area);

        self.draw_header(f, chunks[0]);
        match self.screen {
            Screen::Matches => self.draw_matches(f, chunks[1]),
            Screen::Deck => self.draw_deck(f, chunks[1]),
            Screen::Search => self.draw_search(f, chunks[1]),
        }
        self.draw_footer(f, chunks[2]);
        self.draw_modal(f, area);
    }

    fn draw_header(&self, f: &mut Frame, area: Rect) {
        let mode_bg = if self.daemon.is_some() {
            OK_BG
        } else {
            WARN_BG
        };
        let mode_fg = if self.daemon.is_some() { OK } else { WARN };
        let scan_badge = if self.scanning {
            chip(
                format!(" SCANNING {}% ", self.percent()),
                Color::Black,
                WARN,
            )
        } else {
            chip(" READY ", Color::Black, OK)
        };

        let title_line = Line::from(vec![
            chip(" MTGA TOOLS ", Color::Black, ACCENT2),
            Span::raw("  "),
            tab_chip("[1] Matches", self.screen == Screen::Matches),
            Span::raw(" "),
            tab_chip("[2] Search", self.screen == Screen::Search),
            Span::raw(" "),
            tab_chip("[3] Deck", self.screen == Screen::Deck),
            Span::raw("  "),
            chip(
                format!(" {} ", self.daemon_label.to_uppercase()),
                mode_fg,
                mode_bg,
            ),
            Span::raw(" "),
            scan_badge,
        ]);

        let mut param_spans: Vec<Span<'static>> = Vec::new();
        let mut push_kv = |label: &'static str, value: String, color: Color| {
            param_spans.push(chip(format!(" {label} "), DIM, CHIP_BG));
            param_spans.push(chip(format!(" {value} "), color, BADGE_BG));
            param_spans.push(Span::raw(" "));
        };
        push_kv("min", format!("{:.0}%", self.params.min * 100.0), TEXT);
        push_kv(
            "size>=",
            self.params
                .min_size
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into()),
            if self.params.min_size.is_some() {
                TEXT
            } else {
                DIM
            },
        );
        push_kv(
            "name",
            self.params.name.clone().unwrap_or_else(|| "-".into()),
            if self.params.name.is_some() {
                TEXT
            } else {
                DIM
            },
        );
        push_kv(
            "cards",
            if self.params.cards.is_empty() {
                "-".to_string()
            } else {
                self.params.cards.join("+")
            },
            if self.params.cards.is_empty() {
                DIM
            } else {
                TEXT
            },
        );
        push_kv(
            "arena",
            if self.params.skip_arena { "off" } else { "on" }.into(),
            if self.params.skip_arena { ERR } else { OK },
        );
        push_kv(
            "errors",
            if self.params.allow_errors {
                "shown"
            } else {
                "hidden"
            }
            .into(),
            if self.params.allow_errors { WARN } else { DIM },
        );
        push_kv(
            "quick",
            if self.quick_filter.is_empty() {
                "-".to_string()
            } else {
                self.quick_filter.clone()
            },
            if self.quick_filter.is_empty() {
                DIM
            } else {
                TEXT
            },
        );
        let params_line = Line::from(param_spans);

        let col_info = match &self.collection {
            Some(c) => format!("{} entries · {} cards", c.unique_entries, c.total_cards),
            None => "NOT LOADED".to_string(),
        };
        let info_line = Line::from(vec![
            chip(" DB ", DIM, CHIP_BG),
            Span::raw(" "),
            Span::styled(self.db_path.clone(), text_style()),
            Span::raw("  "),
            chip(" COLLECTION ", DIM, CHIP_BG),
            Span::raw(" "),
            Span::styled(self.collection_path.clone(), text_style()),
            Span::raw("  "),
            Span::styled(
                col_info,
                Style::default()
                    .fg(if self.collection.is_some() { OK } else { ERR })
                    .add_modifier(Modifier::BOLD),
            ),
        ]);

        let p = Paragraph::new(vec![title_line, params_line, info_line]);
        f.render_widget(p, area);
    }

    fn percent(&self) -> u64 {
        if self.total == 0 {
            0
        } else {
            (self.processed.saturating_mul(100) / self.total).min(100)
        }
    }

    fn draw_progress(&self, f: &mut Frame, area: Rect) {
        if area.width < 24 || area.height < 4 {
            return;
        }
        let ratio = if self.total == 0 {
            0.0
        } else {
            (self.processed as f64 / self.total as f64).clamp(0.0, 1.0)
        };
        let color = if self.phase == "Arena" {
            ACCENT2
        } else {
            ACCENT
        };
        let phase = if self.phase.is_empty() {
            "Preparing"
        } else {
            &self.phase
        };
        let title = Line::from(vec![
            title_span("Scanning decks"),
            chip(format!(" {phase} "), WARN, CHIP_BG),
            Span::raw(" "),
            chip(
                format!(" {}/{} ", self.processed, self.total),
                TEXT,
                CHIP_BG,
            ),
            Span::raw(" "),
            chip(format!(" {:.0}% ", ratio * 100.0), Color::Black, color),
        ]);
        let block = panel(title, PANEL_BORDER);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(inner);

        let found_line = Line::from(vec![
            chip(" LIVE ", Color::Black, WARN),
            Span::raw(" "),
            Span::styled(
                format!("{} matched so far", self.matches.len()),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            )
        ]);
        f.render_widget(Paragraph::new(found_line), rows[0]);

        if rows[1].height > 0 {
            let gauge = Gauge::default()
                .gauge_style(Style::default().fg(color).bg(CHIP_BG))
                .label(format!(
                    " {}  ·  {}/{}  ·  {:.0}% ",
                    phase,
                    self.processed,
                    self.total,
                    ratio * 100.0
                ))
                .ratio(ratio);
            f.render_widget(gauge, rows[1]);
        }
        if rows[2].height > 0 {
            let hint = Line::from(vec![
                Span::styled("Press ", Style::default().fg(DIM)),
                key_chip("x"),
                Span::styled(" to cancel the scan", Style::default().fg(DIM)),
            ]);
            f.render_widget(Paragraph::new(hint), rows[2]);
        }
    }

    fn draw_matches(&mut self, f: &mut Frame, area: Rect) {
        if area.width < 20 || area.height < 4 {
            return;
        }
        let has_progress = self.scanning || !self.matches.is_empty();
        let progress_h = if has_progress && area.height >= 16 {
            5
        } else {
            0
        };
        let form_h = if area.height >= 24 {
            12
        } else {
            area.height.saturating_sub(4).max(6)
        };
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(form_h),
                Constraint::Length(progress_h),
                Constraint::Min(1),
            ])
            .split(area);

        self.draw_matches_form(f, chunks[0]);
        if progress_h > 0 {
            self.draw_progress(f, chunks[1]);
        }

        let content = chunks[2];
        if content.width >= 138 {
            let hchunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Min(60),
                    Constraint::Length(1),
                    Constraint::Length(40),
                ])
                .split(content);
            self.draw_matches_table(f, hchunks[0]);
            self.draw_selected_panel(f, hchunks[2]);
        } else {
            self.draw_matches_table(f, content);
        }
    }

    fn draw_matches_form(&self, f: &mut Frame, area: Rect) {
        let form_focused = self.matches_form_focused;
        let title = Line::from(vec![
            title_span("Matches"),
            Span::raw("  "),
            chip(
                if self.scanning { " SCANNING " } else { " READY " },
                Color::Black,
                if self.scanning { WARN } else { OK },
            ),
            Span::raw(" "),
            key_chip("r"),
        ]);
        let border = if form_focused { ACCENT } else { PANEL_BORDER };
        let block = panel(title, border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }

        let fields: [(&str, &str, String, Color); 10] = [
            ("m", "min %", format!("{:.0}%", self.params.min * 100.0), TEXT),
            ("z", "size>=", self.params.min_size.map(|v| v.to_string()).unwrap_or_else(|| "-".into()), TEXT),
            ("n", "name", self.params.name.clone().unwrap_or_else(|| "-".into()), TEXT),
            ("c", "cards", if self.params.cards.is_empty() { "-".into() } else { self.params.cards.join(", ") }, TEXT),
            ("a", "arena", if self.params.skip_arena { "off".into() } else { "on".into() }, if self.params.skip_arena { DIM } else { OK }),
            ("e", "errors", if self.params.allow_errors { "shown".into() } else { "hidden".into() }, TEXT),
            ("s", "sort", self.sort.label().to_string(), TEXT),
            ("g", "group", self.group.label().to_string(), TEXT),
            ("/", "filter", if self.quick_filter.is_empty() { "-".into() } else { self.quick_filter.clone() }, TEXT),
            ("f", "format", if self.format_filter.is_empty() { "all".into() } else { self.format_filter.join(",") }, TEXT),
        ];

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(fields.len() + 1);
        for (i, (key, label, value, color)) in fields.into_iter().enumerate() {
            let selected = form_focused && self.matches_field_focus == i;
            let marker = if selected {
                Span::styled(" ▸ ", bold_style(ACCENT))
            } else {
                Span::raw("   ")
            };
            let value_style = if selected {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(color)
            };
            let line = Line::from(vec![
                marker,
                key_chip(key),
                Span::raw(" "),
                Span::styled(format!("{label:<8}"), value_style),
                Span::styled(format!(" {value} "), value_style),
            ]);
            let line = if selected {
                line.style(Style::default().bg(SELECT_BG))
            } else {
                line
            };
            lines.push(line);
        }
        if inner.height as usize > lines.len() {
            let hint = if form_focused {
                key_hints_line(&[
                    ("Enter", "edit/toggle"),
                    ("r", "rescan"),
                    ("x", "cancel"),
                    ("Tab", "results"),
                ])
            } else {
                key_hints_line(&[
                    ("Tab", "edit filters"),
                    ("Enter", "open deck"),
                    ("r", "rescan"),
                ])
            };
            lines.push(hint);
        }
        f.render_widget(Paragraph::new(lines), inner);
    }

    fn draw_matches_table(&mut self, f: &mut Frame, area: Rect) {
        if area.width < 20 || area.height < 4 {
            return;
        }
        let position = if self.sorted_ids.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.selected + 1, self.sorted_ids.len())
        };
        let title = Line::from(vec![
            title_span("Decks"),
            Span::styled(format!("{} shown", self.sorted_ids.len()), text_style()),
            Span::styled(format!(" / {} loaded ", self.matches.len()), dim_style()),
            Span::styled(format!("[{position}] "), bold_style(WARN)),
            Span::styled(
                format!(
                    "sort: {} {} ",
                    self.sort.label(),
                    if self.sort_desc { "↓" } else { "↑" }
                ),
                dim_style(),
            ),
            Span::styled(format!("group: {} ", self.group.label()), dim_style()),
        ]);
        let block = panel(title, ACCENT);
        let inner = block.inner(area);
        f.render_widget(block, area);

        if inner.height < 2 || inner.width < 10 {
            return;
        }

        let header = table_header(&[
            "",
            "ID",
            "Own/Total",
            "Pct",
            "Name",
            "Format",
            "Src",
            "Arena",
        ]);

        let rows_height = inner.height.saturating_sub(1) as usize;

        if self.selected < self.offset {
            self.offset = self.selected;
        }
        if self.selected >= self.offset + rows_height {
            self.offset = self.selected + 1 - rows_height;
        }
        let max_offset = self.sorted_ids.len().saturating_sub(rows_height);
        if self.offset > max_offset {
            self.offset = max_offset;
        }

        if self.sorted_ids.is_empty() {
            let lines = if self.scanning {
                vec![
                    empty_headline("Scanning decks...", WARN),
                    empty_hint(format!(
                        "{}  ·  {}/{}",
                        self.phase, self.processed, self.total
                    )),
                    empty_hint("Press x to cancel the scan"),
                ]
            } else if self.status_error {
                vec![
                    empty_headline("Scan failed", ERR),
                    Line::from(Span::styled(self.status.clone(), Style::default().fg(ERR))),
                    empty_hint("Press r to retry"),
                ]
            } else if !self.has_scanned {
                vec![
                    empty_headline("No scan yet", TEXT),
                    empty_hint("Set a filter (m/z/n/c/a) or press r to scan"),
                    empty_hint("Scans run only on demand, never automatically"),
                ]
            } else {
                vec![
                    empty_headline("No matching decks", TEXT),
                    empty_hint("Change filters (m/z/n/c/a) and press r to rescan"),
                    empty_hint("or clear the quick filter with Esc"),
                ]
            };
            render_centered(f, inner, lines);
            return;
        }

        let end = (self.offset + rows_height).min(self.sorted_ids.len());
        let mut rows: Vec<Row> = Vec::with_capacity(end.saturating_sub(self.offset));
        for idx in self.offset..end {
            let Some(m) = self.matches.get(&self.sorted_ids[idx]) else {
                continue;
            };
            let selected = idx == self.selected;
            let row_style = row_style(selected, idx);

            let pct = m.ratio() * 100.0;
            let pct_color = ratio_color(m.ratio());

            let arena_cell = if !m.arena_checked {
                if self.params.skip_arena {
                    Cell::from(chip(" off ", DIM, BADGE_BG))
                } else {
                    Cell::from(chip(" ··· ", WARN, BADGE_BG))
                }
            } else {
                let mut spans = arena_badges(
                    m.arena.historic_legal,
                    m.arena.timeless_legal,
                    m.arena.brawl_legal,
                );
                let issues = m.arena.not_in_arena + m.arena.banned + m.arena.not_legal;
                if issues > 0 {
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(
                        format!("!{issues}"),
                        Style::default().fg(ERR).add_modifier(Modifier::BOLD),
                    ));
                }
                Cell::from(Line::from(spans))
            };

            let cells = vec![
                Cell::from(if selected { "▸" } else { " " }).style(bold_style(ACCENT)),
                Cell::from(Span::styled(m.provider_id.clone(), dim_style())),
                Cell::from(Span::styled(
                    format!("{}/{}", m.owned, m.total),
                    Style::default().fg(if m.total > 0 && m.owned >= m.total {
                        OK
                    } else {
                        TEXT
                    }),
                )),
                Cell::from(format!("{pct:>5.1}%"))
                    .style(Style::default().fg(pct_color).add_modifier(Modifier::BOLD)),
                Cell::from(Span::styled(m.name.clone(), Style::default().fg(TEXT))),
                Cell::from(Span::styled(m.format.clone(), Style::default().fg(INFO))),
                Cell::from(source_span(m.source.as_deref())),
                arena_cell,
            ];
            rows.push(Row::new(cells).style(row_style));
        }

        let table = Table::new(
            rows,
            [
                Constraint::Length(2),
                Constraint::Length(18),
                Constraint::Length(9),
                Constraint::Length(7),
                Constraint::Min(18),
                Constraint::Length(11),
                Constraint::Length(5),
                Constraint::Length(16),
            ],
        )
        .header(header)
        .column_spacing(1);

        f.render_widget(table, inner);
    }

    fn draw_selected_panel(&self, f: &mut Frame, area: Rect) {
        let block = panel_str("Selected Deck", PANEL_BORDER);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 3 {
            return;
        }
        let Some(m) = self.current_match() else {
            render_centered(
                f,
                inner,
                vec![
                    empty_headline("No deck selected", TEXT),
                    empty_hint("Use j/k to move through results"),
                ],
            );
            return;
        };

        let pct = m.ratio() * 100.0;
        let pct_color = ratio_color(m.ratio());
        let type_label = if m.is_mana_deck() {
            "Mana"
        } else if m.is_small() {
            "Small"
        } else {
            "Normal"
        };
        let type_color = if m.is_mana_deck() {
            ACCENT2
        } else if m.is_small() {
            WARN
        } else {
            OK
        };

        let mut lines: Vec<Line> = vec![
            Line::from(vec![
                source_span(m.source.as_deref()),
                Span::raw(" "),
                Span::styled(
                    m.format.clone(),
                    Style::default().fg(INFO).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(format!("#{}", m.provider_id), Style::default().fg(DIM)),
            ]),
            Line::from(Span::styled(
                m.name.clone(),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(vec![
                Span::styled("Owned  ", Style::default().fg(DIM)),
                Span::styled(
                    format!("{}/{}", m.owned, m.total),
                    Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
                ),
                Span::raw("   "),
                Span::styled(
                    format!("{pct:.1}%"),
                    Style::default().fg(pct_color).add_modifier(Modifier::BOLD),
                ),
            ]),
        ];

        let bar_width = inner.width.saturating_sub(2).max(4) as usize;
        let filled = ((m.ratio().clamp(0.0, 1.0)) * bar_width as f64).round() as usize;
        let bar = format!(
            "{}{}",
            "█".repeat(filled.min(bar_width)),
            "░".repeat(bar_width.saturating_sub(filled))
        );
        lines.push(Line::from(Span::styled(
            bar,
            Style::default().fg(pct_color),
        )));
        lines.push(Line::from(vec![
            Span::styled("Unique  ", Style::default().fg(DIM)),
            Span::styled(m.unique_names.to_string(), Style::default().fg(TEXT)),
            Span::raw("   "),
            Span::styled("Type  ", Style::default().fg(DIM)),
            Span::styled(
                type_label,
                Style::default().fg(type_color).add_modifier(Modifier::BOLD),
            ),
        ]));

        let mut arena_spans = vec![Span::styled("Arena  ", Style::default().fg(DIM))];
        if !m.arena_checked {
            if self.params.skip_arena {
                arena_spans.push(chip(" off ", DIM, BADGE_BG));
            } else {
                arena_spans.push(chip(" ··· ", WARN, BADGE_BG));
            }
        } else {
            arena_spans.extend(arena_badges(
                m.arena.historic_legal,
                m.arena.timeless_legal,
                m.arena.brawl_legal,
            ));
            if m.arena.issues_text().is_none() {
                arena_spans.push(Span::styled(
                    " ✓",
                    Style::default().fg(OK).add_modifier(Modifier::BOLD),
                ));
            }
        }
        lines.push(Line::from(arena_spans));
        if let Some(issues) = m.arena.issues_text() {
            lines.push(Line::from(vec![
                Span::styled("Issues ", Style::default().fg(DIM)),
                Span::styled(
                    issues,
                    Style::default().fg(ERR).add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            m.url.clone(),
            Style::default().fg(DIM),
        )));
        lines.push(Line::from(""));
        lines.push(key_hints_line(&[
            ("Enter", "details"),
            ("o", "open"),
            ("y", "copy URL"),
        ]));

        let p = Paragraph::new(lines).wrap(Wrap { trim: false });
        f.render_widget(p, inner);
    }

    fn draw_deck(&mut self, f: &mut Frame, area: Rect) {
        let Some(detail) = self.detail.as_ref() else {
            let block = panel_str("Deck", PANEL_BORDER);
            let lines = vec![
                empty_headline("No deck selected", TEXT),
                if self.status_error {
                    Line::from(Span::styled(self.status.clone(), Style::default().fg(ERR)))
                } else {
                    empty_hint("Press Esc to return and select a deck.")
                },
            ];
            let p = Paragraph::new(lines).block(block).wrap(Wrap { trim: true });
            f.render_widget(p, area);
            return;
        };

        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(15), Constraint::Min(1)])
            .split(area);

        // Actions panel (deck info + actions list)
        let title = Line::from(vec![
            Span::styled(
                format!("#{} ", detail.provider_id),
                Style::default().fg(DIM),
            ),
            Span::styled(
                detail.name.clone(),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("[{}] ", detail.format),
                Style::default().fg(INFO).add_modifier(Modifier::BOLD),
            ),
            source_span(detail.source.as_deref()),
        ]);
        let block = panel(title, if self.deck_form_focused { ACCENT } else { PANEL_BORDER });
        let inner = block.inner(parts[0]);
        f.render_widget(block, parts[0]);

        let mut lines: Vec<Line<'static>> = Vec::new();
        lines.push(Line::from(vec![
            Span::styled("Owned ", Style::default().fg(DIM)),
            Span::styled(
                format!("{}/{}", detail.owned_total, detail.need_total),
                Style::default().fg(TEXT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("({:.1}%)", detail.ratio() * 100.0),
                Style::default()
                    .fg(ratio_color(detail.ratio()))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled("Unique cards ", Style::default().fg(DIM)),
            Span::styled(detail.cards.len().to_string(), Style::default().fg(TEXT)),
        ]));
        lines.push(wildcard_line(
            detail,
            self.detail_meta_pending,
            self.detail_meta_error.as_deref(),
        ));
        lines.push(arena_summary_line(
            self.detail_arena.as_ref(),
            self.detail_arena_pending,
            self.detail_arena_error.as_deref(),
            self.arena_format,
        ));

        let fields: [(&str, &str); 9] = [
            ("Enter", "open card info link"),
            ("w", "load Arena wildcards"),
            ("a", "check Arena legality"),
            ("f", "cycle Arena format"),
            ("m", "Find decks containing selected card"),
            ("s", "search decks by selected card"),
            ("e", "export decklist"),
            ("o", "open deck URL"),
            ("y", "copy deck URL"),
        ];
        for (i, (key, label)) in fields.into_iter().enumerate() {
            let selected = self.deck_form_focused && self.deck_field_focus == i;
            let marker = if selected {
                Span::styled(" \u{25b8} ", bold_style(ACCENT))
            } else {
                Span::raw("   ")
            };
            let label_style = if selected {
                bold_style(ACCENT)
            } else {
                dim_style()
            };
            let value_style = if selected {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT)
            };
            let line = Line::from(vec![
                marker,
                key_chip(key),
                Span::styled(format!("{label:<24}"), value_style),
            ]);
            let line = if selected {
                line.style(Style::default().bg(SELECT_BG))
            } else {
                line
            };
            let _ = label_style;
            lines.push(line);
        }
        if inner.height as usize > lines.len() {
            let hint = if self.deck_form_focused {
                key_hints_line(&[
                    ("Enter", "View deck"),
                    ("Esc", "back"),
                ])
            } else {
                key_hints_line(&[
                    ("Tab", "Actions"),
                    ("Enter", "card info"),
                ])
            };
            lines.push(hint);
        }
        if inner.width >= 10 && inner.height >= 1 {
            f.render_widget(Paragraph::new(lines), inner);
        }

        // Cards table (content panel stretched to full remaining height)
        let position = if detail.cards.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.detail_selected + 1, detail.cards.len())
        };
        let cards_title = Line::from(vec![
            title_span("Cards"),
            Span::styled(format!("{} shown ", detail.cards.len()), text_style()),
            Span::styled(format!("[{position}] "), bold_style(WARN)),
        ]);
        let cards_block = panel(cards_title, ACCENT);
        let inner = cards_block.inner(parts[1]);
        f.render_widget(cards_block, parts[1]);
        if inner.height < 2 || inner.width < 10 {
            return;
        }
        let rows_height = inner.height.saturating_sub(1) as usize;

        if self.detail_selected < self.detail_offset {
            self.detail_offset = self.detail_selected;
        }
        if self.detail_selected >= self.detail_offset + rows_height {
            self.detail_offset = self.detail_selected + 1 - rows_height;
        }
        let max_offset = detail.cards.len().saturating_sub(rows_height);
        if self.detail_offset > max_offset {
            self.detail_offset = max_offset;
        }

        let end = (self.detail_offset + rows_height).min(detail.cards.len());
        let mut rows: Vec<Row> = Vec::with_capacity(end.saturating_sub(self.detail_offset));
        for idx in self.detail_offset..end {
            let c = &detail.cards[idx];
            let selected = idx == self.detail_selected;
            let row_style = row_style(selected, idx);

            let (mark, mark_color, mark_bg) = if c.complete {
                ("✓", OK, OK_BG)
            } else {
                ("✗", ERR, ERR_BG)
            };

            let cells = vec![
                Cell::from(Span::styled(
                    format!("{}/{}", c.owned, c.need),
                    Style::default().fg(if c.complete { OK } else { ERR }),
                )),
                Cell::from(Span::styled(c.set.clone(), Style::default().fg(INFO))),
                Cell::from(Span::styled(c.name.clone(), Style::default().fg(TEXT))),
                Cell::from(Span::styled(c.cn.clone(), Style::default().fg(DIM))),
                Cell::from(Span::styled(
                    if c.via.is_empty() {
                        "-".to_string()
                    } else {
                        c.via.clone()
                    },
                    Style::default().fg(DIM),
                )),
                {
                    let status = self
                        .detail_arena_cards
                        .iter()
                        .find(|arena_card| arena_card.name == c.name)
                        .map(|arena_card| arena_card.status.clone())
                        .unwrap_or_else(|| {
                            if self.detail_arena_pending {
                                "...".to_string()
                            } else {
                                "-".to_string()
                            }
                        });
                    let color = if status == "Legal" {
                        OK
                    } else if status.contains("Banned") || status.contains("Not on Arena") {
                        ERR
                    } else if status == "-" || status == "..." {
                        DIM
                    } else {
                        WARN
                    };
                    Cell::from(Span::styled(status, Style::default().fg(color)))
                },
                Cell::from(Span::styled(
                    format!(" {mark} "),
                    Style::default()
                        .fg(mark_color)
                        .bg(mark_bg)
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            rows.push(Row::new(cells).style(row_style));
        }

        let header = table_header(&["Own/Need", "Set", "Name", "CN", "Via", "Arena", "Mark"]);

        let table = Table::new(
            rows,
            [
                Constraint::Length(9),
                Constraint::Length(5),
                Constraint::Min(18),
                Constraint::Length(5),
                Constraint::Length(5),
                Constraint::Length(10),
                Constraint::Length(6),
            ],
        )
        .header(header)
        .column_spacing(1);
        f.render_widget(table, inner);
    }

    fn draw_search(&mut self, f: &mut Frame, area: Rect) {
        if area.width < 20 || area.height < 4 {
            return;
        }
        let has_progress =
            self.search.running || self.search.found > 0 || !self.search.message.is_empty();
        let progress_h = if has_progress && area.height >= 16 {
            6
        } else {
            0
        };
        let form_h = if area.height >= 18 {
            9
        } else {
            area.height.saturating_sub(progress_h).min(9).max(3)
        };
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(form_h),
                Constraint::Length(progress_h),
                Constraint::Min(1),
            ])
            .split(area);

        match self.search.mode {
            SearchMode::Manual => self.draw_search_form(f, chunks[0]),
            SearchMode::Collection => self.draw_collection_search_panel(f, chunks[0]),
            SearchMode::Random => self.draw_random_search_panel(f, chunks[0]),
        }
        if progress_h > 0 {
            self.draw_search_progress(f, chunks[1]);
        }
        self.draw_search_results(f, chunks[2]);
    }

    fn draw_collection_search_panel(&self, f: &mut Frame, area: Rect) {
        let title = Line::from(vec![
            title_span("Search Collection"),
            source_span(Some(self.search.source.label())),
            Span::raw("  "),
            chip(" AUTO ", Color::Black, ACCENT2),
            Span::raw(" "),
            key_chip("a"),
            chip(
                if self.search.auto_running {
                    " AUTO RUNNING "
                } else {
                    " AUTO READY "
                },
                Color::Black,
                if self.search.auto_running { WARN } else { OK },
            ),
        ]);
        let border = if self.search.auto_running {
            WARN
        } else {
            PANEL_BORDER
        };
        let block = panel(title, border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }
        let mut lines: Vec<Line<'static>> = Vec::new();
        let current = if self.search.auto_cards.is_empty() {
            "no collection cards".to_string()
        } else {
            let idx = self
                .search
                .auto_index
                .min(self.search.auto_cards.len().saturating_sub(1));
            format!(
                "{}/{}: {}",
                idx + 1,
                self.search.auto_cards.len(),
                self.search.auto_cards[idx]
            )
        };
        let source_label = match self.search.auto_source {
            AutoSource::Collection => "collection",
            AutoSource::Clipboard => "clipboard",
        };
        lines.push(Line::from(vec![
            key_chip("c"), Span::raw(" "),
            Span::styled("toggle source  ", dim_style()),
            chip(format!(" {} ", source_label.to_uppercase()), Color::Black, ACCENT2),
        ]));
        if let Some(err) = &self.search.auto_parse_error {
            lines.push(Line::from(Span::styled(err.clone(), Style::default().fg(ERR))));
        }
        lines.push(Line::from(vec![
            Span::styled("Mode ", dim_style()),
            chip(" COLLECTION AUTO ", Color::Black, ACCENT2),
            Span::raw("  "),
            Span::styled("Current card ", dim_style()),
            Span::styled(current, text_style().add_modifier(Modifier::BOLD)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Source ", dim_style()),
            source_span(Some(self.search.source.label())),
            Span::raw("  "),
            Span::styled("Formats ", dim_style()),
            Span::styled(
                if self.search.formats.is_empty() {
                    "all formats".into()
                } else if self.search.formats.len() <= 3 {
                    self.search.formats_display()
                } else {
                    format!("{} +{} more", self.search.formats[..3].join(", "), self.search.formats.len() - 3)
                },
                text_style(),
            ),
            Span::raw("  "),
            Span::styled("Limit ", dim_style()),
            Span::styled(self.search.limit.clone(), text_style()),
        ]));
        lines.push(Line::from(vec![
            Span::styled("State ", dim_style()),
            chip(
                if self.search.auto_running {
                    " RUNNING "
                } else {
                    " READY "
                },
                Color::Black,
                if self.search.auto_running { WARN } else { OK },
            ),
            Span::raw("  "),
            Span::styled("Found so far ", dim_style()),
            Span::styled(self.search.results.len().to_string(), bold_style(ACCENT)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Controls ", dim_style()),
            key_chip("a"),
            Span::styled(" manual mode  ", dim_style()),
            key_chip("s"),
            Span::styled(" start auto  ", dim_style()),
            key_chip("x"),
            Span::styled(" cancel  ", dim_style()),
            key_chip("R"),
            Span::styled(" reset state  ", dim_style()),
            key_chip("f"),
            Span::styled(" formats", dim_style()),
        ]));
        if inner.height >= lines.len() as u16 {
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
        }
    }

    fn draw_random_search_panel(&self, f: &mut Frame, area: Rect) {
        let title = Line::from(vec![
            title_span("Random Deck Discovery"),
            source_span(Some(self.search.source.label())),
            Span::raw("  "),
            chip(" RANDOM ", Color::Black, ACCENT2),
            Span::raw(" "),
            key_chip("a"),
            chip(
                if self.search.running {
                    " RUNNING "
                } else {
                    " READY "
                },
                Color::Black,
                if self.search.running { WARN } else { OK },
            ),
        ]);
        let border = if self.search.running {
            WARN
        } else {
            PANEL_BORDER
        };
        let block = panel(title, border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }
        let mut lines: Vec<Line<'static>> = Vec::new();
        let formats = if self.search.formats.is_empty() {
            "all formats".to_string()
        } else if self.search.formats.len() <= 4 {
            self.search.formats_display()
        } else {
            format!(
                "{} +{} more",
                self.search.formats[..4].join(", "),
                self.search.formats.len() - 4
            )
        };
        lines.push(Line::from(vec![
            Span::styled("Mode ", dim_style()),
            chip(" RANDOM DOWNLOAD ", Color::Black, ACCENT2),
            Span::raw("  "),
            Span::styled("Batch ", dim_style()),
            Span::styled("5 random search pages", bold_style(TEXT)),
        ]));
        lines.push(Line::from(vec![
            Span::styled("Source ", dim_style()),
            source_span(Some(self.search.source.label())),
            Span::raw("  "),
            Span::styled("Formats ", dim_style()),
            Span::styled(formats, text_style()),
        ]));
        lines.push(Line::from(vec![
            Span::styled("State ", dim_style()),
            chip(
                if self.search.running {
                    " RUNNING "
                } else {
                    " READY "
                },
                Color::Black,
                if self.search.running { WARN } else { OK },
            ),
            Span::raw("  "),
            Span::styled("Found so far ", dim_style()),
            Span::styled(self.search.results.len().to_string(), bold_style(ACCENT)),
            Span::raw("  "),
            Span::styled("Downloaded ", dim_style()),
            Span::styled(self.search.fetched.to_string(), bold_style(OK)),
        ]));
        let second = if self.search.results.is_empty() {
            if self.search.running {
                "Waiting for random pages...".to_string()
            } else {
                "Press s to start random downloads.".to_string()
            }
        } else {
            self.search.message.clone()
        };
        lines.push(Line::from(Span::styled(second, dim_style())));
        lines.push(Line::from(vec![
            key_chip("s"),
            Span::styled(" start  ", dim_style()),
            key_chip("x"),
            Span::styled(" cancel  ", dim_style()),
            key_chip("f"),
            Span::styled(" formats  ", dim_style()),
            key_chip("Tab"),
            Span::styled(" results  ", dim_style()),
            key_chip("a"),
            Span::styled(" mode", dim_style()),
        ]));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
    }

    fn draw_search_form(&self, f: &mut Frame, area: Rect) {
        let form_focused = !self.search.focus_results;
        let title = Line::from(vec![
            title_span("Search Decks"),
            source_span(Some(self.search.source.label())),
            Span::raw("  "),
            chip(
                if self.search.mode == SearchMode::Manual {
                    " MANUAL "
                } else {
                    " AUTO "
                },
                Color::Black,
                if self.search.mode == SearchMode::Manual {
                    ACCENT
                } else {
                    ACCENT2
                },
            ),
            Span::raw(" "),
            key_chip("a"),
        ]);
        let border = if form_focused { ACCENT } else { PANEL_BORDER };
        let block = panel(title, border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }

        let fields: [(&str, String, Color); 6] = [
            (
                "Source",
                self.search.source.label().to_string(),
                match self.search.source {
                    SearchSource::Archidekt => ARCH_COLOR,
                    SearchSource::Moxfield => MOX_COLOR,
                },
            ),
            (
                "Card name",
                if self.search.card_lookup_pending && self.search.card_name.is_empty() {
                    "checking...".into()
                } else if self.search.card_name.is_empty() {
                    "any".into()
                } else {
                    self.search.card_name.clone()
                },
                if self.search.card_lookup_pending {
                    WARN
                } else if self.search.card_name.is_empty() {
                    DIM
                } else {
                    TEXT
                },
            ),
            (
                "Deck name",
                if self.search.deck_name.is_empty() {
                    "any".into()
                } else {
                    self.search.deck_name.clone()
                },
                if self.search.deck_name.is_empty() {
                    DIM
                } else {
                    TEXT
                },
            ),
            (
                "Formats",
                self.search.formats_display(),
                if self.search.formats.is_empty() {
                    DIM
                } else {
                    TEXT
                },
            ),
            ("Limit", self.search.limit.clone(), TEXT),
            (
                "Force refetch",
                if self.search.force {
                    "yes".into()
                } else {
                    "no".into()
                },
                if self.search.force { OK } else { DIM },
            ),
        ];

        let mut lines: Vec<Line<'static>> = Vec::with_capacity(fields.len() + 1);
        for (i, (label, value, color)) in fields.into_iter().enumerate() {
            let selected = form_focused && self.search.field_focus == i;
            let marker = if selected {
                Span::styled(" ▸ ", bold_style(ACCENT))
            } else {
                Span::raw("   ")
            };
            let label_style = if selected {
                bold_style(ACCENT)
            } else {
                dim_style()
            };
            let value_style = if selected {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(color)
            };
            let line = Line::from(vec![
                marker,
                Span::styled(format!("{label:<14}"), label_style),
                Span::styled(format!(" {value} "), value_style),
            ]);
            let line = if selected {
                line.style(Style::default().bg(SELECT_BG))
            } else {
                line
            };
            lines.push(line);
        }
        if inner.height as usize > lines.len() {
            let hint = if form_focused {
                key_hints_line(&[
                    ("Enter", "edit/toggle"),
                    ("s", "search"),
                    ("x", "cancel"),
                    ("Tab", "results"),
                ])
            } else {
                key_hints_line(&[
                    ("Tab", "edit filters"),
                    ("Enter", "open deck"),
                    ("f", "formats"),
                    ("s", "search"),
                ])
            };
            lines.push(hint);
        }
        f.render_widget(Paragraph::new(lines), inner);
    }

    fn draw_search_progress(&self, f: &mut Frame, area: Rect) {
        let processed = self.search.fetched + self.search.skipped;
        let total = if self.search.found > 0 {
            self.search.found
        } else {
            self.search.total
        };
        let ratio = if total > 0 {
            (processed as f64 / total as f64).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (state, state_color) = if self.search.running {
            ("SEARCHING", WARN)
        } else if self.search.message.starts_with("Error") {
            ("ERROR", ERR)
        } else if self.search.message.starts_with("Cancelled") {
            ("CANCELLED", WARN)
        } else {
            ("DONE", OK)
        };
        let state_bg = if self.search.running {
            WARN_BG
        } else if self.search.message.starts_with("Error") {
            ERR_BG
        } else if self.search.message.starts_with("Cancelled") {
            WARN_BG
        } else {
            OK_BG
        };
        let title = Line::from(vec![
            title_span("Search Progress"),
            chip(format!(" {state} "), state_color, state_bg),
        ]);
        let block = panel(title, PANEL_BORDER);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.width < 10 || inner.height < 1 {
            return;
        }
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Length(2),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .split(inner);

        let summary = Line::from(vec![
            chip(format!(" FOUND {} ", self.search.found), TEXT, BADGE_BG),
            Span::raw(" "),
            chip(format!(" SAVED {} ", self.search.fetched), OK, OK_BG),
            Span::raw(" "),
            chip(format!(" SKIPPED {} ", self.search.skipped), WARN, WARN_BG),
        ]);
        f.render_widget(Paragraph::new(summary), rows[0]);

        let msg = if self.search.message.is_empty() {
            "Ready".to_string()
        } else {
            self.search.message.clone()
        };
        let msg_color = if self.search.message.starts_with("Error") {
            ERR
        } else if self.search.running {
            TEXT
        } else {
            DIM
        };
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {msg}"),
                Style::default().fg(msg_color),
            )))
            .wrap(Wrap { trim: true }),
            rows[1],
        );

        if rows[2].height > 0 {
            let (gauge_ratio, gauge_label) = if self.search.waiting && self.search.wait_total > 0 {
                let remaining = self.search.wait_remaining as f64;
                let total_wait = self.search.wait_total as f64;
                let ratio = (1.0 - (remaining / total_wait)).clamp(0.0, 1.0);
                (
                    ratio,
                    format!(" waiting {}s / {}s ", self.search.wait_remaining, self.search.wait_total),
                )
            } else {
                (
                    ratio,
                    format!(" {}/{}  ·  {:.0}% ", processed, total, ratio * 100.0),
                )
            };
            let gauge = Gauge::default()
                .gauge_style(Style::default().fg(state_color).bg(CHIP_BG))
                .label(gauge_label)
                .ratio(gauge_ratio);
            f.render_widget(gauge, rows[2]);
        }
        if rows[3].height > 0 {
            let hint = if self.search.running {
                Line::from(vec![
                    Span::styled("Press ", dim_style()),
                    key_chip("x"),
                    Span::styled(" to cancel search", dim_style()),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Press ", dim_style()),
                    key_chip("s"),
                    Span::styled(" to search again, ", dim_style()),
                    key_chip("r"),
                    Span::styled(" to rescan matches", dim_style()),
                ])
            };
            f.render_widget(Paragraph::new(hint), rows[3]);
        }
    }

    fn draw_search_results(&mut self, f: &mut Frame, area: Rect) {
        if area.width < 20 || area.height < 3 {
            return;
        }
        let results_focused = self.search.focus_results;
        let position = if self.search.results.is_empty() {
            "0/0".to_string()
        } else {
            format!("{}/{}", self.search.selected + 1, self.search.results.len())
        };
        let title = Line::from(vec![
            title_span("Results"),
            Span::styled(format!("{} found", self.search.results.len()), text_style()),
            Span::styled(format!(" / {} saved ", self.search.fetched), dim_style()),
            Span::styled(format!("[{position}] "), bold_style(WARN)),
        ]);
        let border = if results_focused {
            ACCENT
        } else {
            PANEL_BORDER
        };
        let block = panel(title, border);
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 2 || inner.width < 10 {
            return;
        }

        let header = table_header(&["", "ID", "Name", "Format", "Size", "Source", "Status"]);
        let rows_height = inner.height.saturating_sub(1) as usize;

        if self.search.selected < self.search.offset {
            self.search.offset = self.search.selected;
        }
        if self.search.selected >= self.search.offset + rows_height {
            self.search.offset = self.search.selected + 1 - rows_height;
        }
        let max_offset = self.search.results.len().saturating_sub(rows_height);
        if self.search.offset > max_offset {
            self.search.offset = max_offset;
        }

        if self.search.results.is_empty() {
            let lines = if self.search.running {
                vec![
                    empty_headline("Searching for decks...", WARN),
                    empty_hint(self.search.message.clone()),
                    empty_hint("Found decks will appear here; press x to cancel."),
                ]
            } else if self.status_error {
                vec![
                    empty_headline("Search failed", ERR),
                    Line::from(Span::styled(self.status.clone(), Style::default().fg(ERR))),
                ]
            } else {
                vec![
                    empty_headline("No decks found yet", TEXT),
                    empty_hint("Set filters, then press s to search Archidekt / Moxfield."),
                    empty_hint("Results are saved to the DB and can be opened with Enter."),
                ]
            };
            render_centered(f, inner, lines);
            return;
        }

        let end = (self.search.offset + rows_height).min(self.search.results.len());
        let mut rows: Vec<Row> = Vec::with_capacity(end.saturating_sub(self.search.offset));
        for idx in self.search.offset..end {
            let item = &self.search.results[idx];
            let selected = idx == self.search.selected;
            let row_style = row_style(selected, idx);
            let status_label = match &item.status {
                SearchDeckStatus::Error(_) => "error".to_string(),
                other => other.label(),
            };
            let cells = vec![
                Cell::from(if selected { "▸" } else { " " }).style(bold_style(ACCENT)),
                Cell::from(Span::styled(item.id.clone(), dim_style())),
                Cell::from(Span::styled(item.name.clone(), Style::default().fg(TEXT))),
                Cell::from(Span::styled(item.format.clone(), Style::default().fg(INFO))),
                Cell::from(Span::styled(
                    item.size.to_string(),
                    Style::default().fg(TEXT),
                )),
                Cell::from(source_span(Some(item.source.label()))),
                Cell::from(Span::styled(
                    status_label,
                    Style::default()
                        .fg(item.status.color())
                        .add_modifier(Modifier::BOLD),
                )),
            ];
            rows.push(Row::new(cells).style(row_style));
        }

        let table = Table::new(
            rows,
            [
                Constraint::Length(2),
                Constraint::Length(18),
                Constraint::Min(24),
                Constraint::Length(11),
                Constraint::Length(6),
                Constraint::Length(7),
                Constraint::Length(10),
            ],
        )
        .header(header)
        .column_spacing(1);
        f.render_widget(table, inner);
    }

    fn draw_footer(&self, f: &mut Frame, area: Rect) {
        let hints = match self.screen {
            Screen::Matches => key_hints_line(&[
                ("Tab", "pane"),
                ("Enter", "edit/open"),
                ("r", "rescan"),
                ("x", "cancel"),
                ("?", "help"),
                ("q q", "quit (daemon stays)"),
            ]),
            Screen::Deck => key_hints_line(&[
                ("Tab", "pane"),
                ("Enter", "edit/run"),
                ("Esc", "back"),
                ("?", "help"),
                ("q q", "quit (daemon stays)"),
            ]),
            Screen::Search => key_hints_line(&[
                ("Tab", "pane"),
                ("Enter", "open/edit"),
                ("a", "next mode"),
                ("f", "formats"),
                ("s", "search"),
                ("x", "cancel"),
                ("?", "help"),
                ("q q", "quit (daemon stays)"),
            ]),
        };
        let (badge, badge_fg, badge_bg) = if self.status_error {
            ("ERROR", Color::Black, ERR)
        } else if self.scanning {
            ("SCAN", Color::Black, WARN)
        } else if self.search.running {
            ("SEARCH", Color::Black, ACCENT)
        } else {
            ("READY", Color::Black, OK)
        };
        let status_style = if self.status_error {
            Style::default().fg(ERR).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT)
        };
        let status_line = Line::from(vec![
            chip(format!(" {badge} "), badge_fg, badge_bg),
            Span::raw(" "),
            Span::styled(self.status.clone(), status_style),
        ]);
        let footer = Paragraph::new(vec![hints, status_line]).wrap(Wrap { trim: true });
        f.render_widget(footer, area);
    }

    fn draw_modal(&self, f: &mut Frame, area: Rect) {
        let Some(modal) = self.modal.as_ref() else {
            return;
        };
        match modal {
            Modal::Help => {
                let popup = centered_rect(
                    area.width.saturating_sub(4).min(92),
                    area.height.saturating_sub(2).min(38),
                    area,
                );
                f.render_widget(Clear, popup);
                let block = panel_str("Help — press Esc / Enter to close", ACCENT);
                let mut lines: Vec<Line> = Vec::new();
                let section = |lines: &mut Vec<Line>, title: &str| {
                    lines.push(Line::from(vec![
                        Span::raw(" "),
                        Span::styled(format!("▸ {title}"), bold_style(ACCENT)),
                    ]));
                };
                let item = |lines: &mut Vec<Line>, key: &'static str, desc: &'static str| {
                    lines.push(Line::from(vec![
                        Span::raw("   "),
                        key_chip(key),
                        Span::raw(" "),
                        Span::styled(desc, Style::default().fg(TEXT)),
                    ]));
                };
                section(&mut lines, "Navigation");
                item(&mut lines, "1 / 2 / 3", "switch Matches / Search / Deck");
                item(&mut lines, "Tab", "next screen / switch Search pane");
                item(&mut lines, "Up/Down j/k", "move selection");
                item(&mut lines, "PgUp/PgDn", "page (Home/End jump)");
                item(&mut lines, "Enter", "open selected deck / edit field");
                item(
                    &mut lines,
                    "Esc/Backspace",
                    "back to previous screen / close modal",
                );
                item(&mut lines, "q q", "quit TUI (daemon keeps running)");
                item(&mut lines, "Ctrl+C", "quit TUI (daemon keeps running)");
                lines.push(Line::from(""));
                section(&mut lines, "Matches");
                item(&mut lines, "/", "quick filter (name/id/format, no rescan)");
                item(&mut lines, "f", "filter by deck format (multi-select dropdown)");
                item(
                    &mut lines,
                    "m/z/n/c",
                    "min %, min size, name, required cards (rescan)",
                );
                item(&mut lines, "a", "toggle Arena check (rescan)");
                item(&mut lines, "e", "show/hide decks with Arena errors");
                item(
                    &mut lines,
                    "s / S / g",
                    "sort field / reverse / group filter",
                );
                item(&mut lines, "r / x", "rescan / cancel scan");
                item(&mut lines, "o / y", "open deck URL / copy URL (OSC 52)");
                lines.push(Line::from(""));
                section(&mut lines, "Deck");
                item(&mut lines, "j/k PgUp/PgDn", "scroll cards");
                item(&mut lines, "Enter", "open selected card info link");
                item(&mut lines, "w", "load Arena wildcards for missing cards");
                item(
                    &mut lines,
                    "f",
                    "cycle Arena check format (default Standard)",
                );
                item(
                    &mut lines,
                    "a",
                    "check Arena legality (not in arena / banned)",
                );
                item(
                    &mut lines,
                    "m",
                    "scan Matches for decks containing selected card",
                );
                item(
                    &mut lines,
                    "e",
                    "export MTGA decklist to mtga-deck-<id>.txt",
                );
                lines.push(Line::from(""));
                section(&mut lines, "Search");
                item(
                    &mut lines,
                    "Tab",
                    "switch focus between filters and found decks",
                );
                item(
                    &mut lines,
                    "Enter",
                    "edit filter / toggle option / open selected deck",
                );
                item(&mut lines, "f", "open multi-select formats dropdown");
                item(
                    &mut lines,
                    "Enter / s",
                    "in card picker: choose suggestion / skip card filter",
                );
                item(&mut lines, "a", "cycle manual / collection-auto / random mode");
                item(&mut lines, "c", "in auto mode: switch source collection / clipboard");
                item(&mut lines, "s / x", "start search / cancel search");
                item(&mut lines, "random mode", "Moxfield, formats; 5 random pages, download, repeat until x");
                item(&mut lines, "R", "reset saved collection search state");

                item(
                    &mut lines,
                    "PgUp / PgDn",
                    "page through found decks (Home/End jump)",
                );
                lines.push(Line::from(""));
                section(&mut lines, "Heavy data");
                lines.push(Line::from(Span::styled(
                    "   Scans run in background (daemon or embedded worker), stream",
                    dim_style(),
                )));
                lines.push(Line::from(Span::styled(
                    "   results live and can be cancelled. Scans start only on demand",
                    dim_style(),
                )));
                lines.push(Line::from(Span::styled(
                    "   (set a Matches filter or press r), never automatically at launch.",
                    dim_style(),
                )));
                f.render_widget(
                    Paragraph::new(lines)
                        .block(block)
                        .wrap(Wrap { trim: false }),
                    popup,
                );
            }
            Modal::Input { title, value, .. } => {
                let popup = centered_rect(area.width.saturating_sub(4).min(76), 6, area);
                f.render_widget(Clear, popup);
                let block = panel_str(title, ACCENT);
                let content = vec![
                    Line::from(vec![
                        Span::styled(" > ", bold_style(ACCENT)),
                        Span::styled(
                            value.clone(),
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("_", bold_style(ACCENT)),
                    ]),
                    Line::from(key_hints_line(&[
                        ("Enter", "apply"),
                        ("Esc", "cancel"),
                        ("Ctrl+U", "clear"),
                    ])),
                ];
                let p = Paragraph::new(content).block(block);
                f.render_widget(p, popup);
            }
            Modal::CardPick {
                query,
                candidates,
                selected,
                target,
                note,
                error,
            } => {
                let is_search = matches!(target, CardPickTarget::SearchCard);
                let total_rows = candidates.len() + usize::from(is_search);
                let height = (total_rows as u16 + 7)
                    .min(area.height.saturating_sub(2))
                    .max(7);
                let popup = centered_rect(area.width.saturating_sub(4).min(84), height, area);
                f.render_widget(Clear, popup);
                let mut title_spans = vec![title_span("Card Selection")];
                title_spans.push(if *error {
                    chip(" LOOKUP FAILED ", ERR, ERR_BG)
                } else if candidates.is_empty() {
                    chip(" NOT FOUND ", WARN, WARN_BG)
                } else {
                    chip(" NO EXACT MATCH ", WARN, WARN_BG)
                });
                if is_search {
                    title_spans.push(source_span(Some(self.search.source.label())));
                }
                let block = panel(Line::from(title_spans), ACCENT);
                let inner = block.inner(popup);
                f.render_widget(block, popup);
                let headline = if *error {
                    "  Lookup failed for "
                } else if candidates.is_empty() {
                    "  No card found for "
                } else {
                    "  No exact match for "
                };
                let mut lines: Vec<Line<'static>> = vec![
                    Line::from(vec![
                        Span::styled(headline, dim_style()),
                        Span::styled(format!("\"{query}\""), bold_style(WARN)),
                    ]),
                    Line::from(Span::styled(
                        if note.is_empty() {
                            "  Choose a similar card:".to_string()
                        } else {
                            format!("  {note}")
                        },
                        if *error {
                            Style::default().fg(ERR)
                        } else {
                            dim_style()
                        },
                    )),
                ];
                for (i, candidate) in candidates.iter().enumerate() {
                    let is_selected = i == *selected;
                    let marker = if is_selected {
                        Span::styled(" ▸ ", bold_style(ACCENT))
                    } else {
                        Span::raw("   ")
                    };
                    let style = if is_selected {
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        text_style()
                    };
                    let line = Line::from(vec![marker, Span::styled(candidate.clone(), style)]);
                    lines.push(if is_selected {
                        line.style(Style::default().bg(SELECT_BG))
                    } else {
                        line
                    });
                }
                if is_search {
                    let is_selected = *selected == candidates.len();
                    let marker = if is_selected {
                        Span::styled(" ▸ ", bold_style(ACCENT))
                    } else {
                        Span::raw("   ")
                    };
                    let style = if is_selected {
                        Style::default()
                            .fg(Color::White)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        bold_style(WARN)
                    };
                    let line = Line::from(vec![
                        marker,
                        Span::styled("Skip card filter (search all cards)", style),
                    ]);
                    lines.push(if is_selected {
                        line.style(Style::default().bg(SELECT_BG))
                    } else {
                        line
                    });
                }
                if inner.height as usize > lines.len() {
                    if is_search {
                        lines.push(key_hints_line(&[
                            ("Enter", "select"),
                            ("s", "skip"),
                            ("Esc", "edit"),
                            ("j/k", "move"),
                        ]));
                    } else {
                        lines.push(key_hints_line(&[
                            ("Enter", "select"),
                            ("Esc", "cancel"),
                            ("j/k", "move"),
                        ]));
                    }
                }
                f.render_widget(Paragraph::new(lines), inner);
            }
            Modal::Notice { message, deadline } => {
                let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
                let popup = centered_rect(area.width.saturating_sub(4).min(60), 7, area);
                f.render_widget(Clear, popup);
                let block = panel_str("Notice", ACCENT);
                let inner = block.inner(popup);
                f.render_widget(block, popup);
                if inner.height >= 2 {
                    let mut lines = Vec::new();
                    lines.push(Line::from(Span::styled(message.clone(), text_style())));
                    lines.push(Line::from(Span::styled(
                        format!("Closing in {}s...", remaining.max(1)),
                        dim_style(),
                    )));
                    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
                }
            }
            Modal::ArenaFormatPick { options, cursor } => {
                let popup = centered_rect(
                    area.width.saturating_sub(4).min(58),
                    (options.len() as u16 + 6)
                        .min(area.height.saturating_sub(2))
                        .max(7),
                    area,
                );
                f.render_widget(Clear, popup);
                let block = panel_str("Arena Format", ACCENT);
                let inner = block.inner(popup);
                f.render_widget(block, popup);
                if inner.height < 2 || inner.width < 10 {
                    return;
                }
                let mut lines: Vec<Line<'static>> = Vec::new();
                lines.push(Line::from(vec![
                    Span::styled(" Comparing deck towards format: ", dim_style()),
                    Span::styled(self.arena_format.to_string(), bold_style(ACCENT)),
                    Span::styled("  (press f to change)", dim_style()),
                ]));
                let list_rows = inner.height.saturating_sub(2) as usize;
                let mut offset = 0usize;
                if *cursor >= list_rows {
                    offset = cursor + 1 - list_rows;
                }
                let end = (offset + list_rows).min(options.len());
                for idx in offset..end {
                    let fmt = options[idx];
                    let is_cursor = idx == *cursor;
                    let marker = if is_cursor {
                        Span::styled(" ▸ ", bold_style(ACCENT))
                    } else {
                        Span::raw("   ")
                    };
                    let label = Span::styled(
                        fmt.to_string(),
                        if is_cursor {
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD)
                        } else {
                            text_style()
                        },
                    );
                    let line = Line::from(vec![marker, label]);
                    lines.push(if is_cursor {
                        line.style(Style::default().bg(SELECT_BG))
                    } else {
                        line
                    });
                }
                lines.push(key_hints_line(&[("Enter", "apply"), ("Esc", "cancel")]));
                f.render_widget(Paragraph::new(lines), inner);
            }
            Modal::StringPick {
                title,
                options,
                selected,
                cursor,
            } => {
                let popup = centered_rect(
                    area.width.saturating_sub(4).min(60),
                    (options.len() as u16 + 7)
                        .min(area.height.saturating_sub(2))
                        .max(7),
                    area,
                );
                f.render_widget(Clear, popup);
                let block = panel_str(title, ACCENT);
                let inner = block.inner(popup);
                f.render_widget(block, popup);
                if inner.height < 2 || inner.width < 10 {
                    return;
                }
                let list_rows = inner.height.saturating_sub(2) as usize;
                let mut offset = 0usize;
                if *cursor >= list_rows {
                    offset = cursor + 1 - list_rows;
                }
                let mut lines: Vec<Line<'static>> = Vec::new();
                lines.push(Line::from(vec![
                    Span::styled(" Selected: ", dim_style()),
                    Span::styled(format!("{}", selected.len()), bold_style(ACCENT)),
                    Span::styled("  (multi-select, empty = all)", dim_style()),
                ]));
                let end = (offset + list_rows).min(options.len());
                for idx in offset..end {
                    let option = &options[idx];
                    let is_cursor = idx == *cursor;
                    let is_checked = selected.iter().any(|s| s == option);
                    let marker = if is_cursor {
                        Span::styled(" ▸ ", bold_style(ACCENT))
                    } else {
                        Span::raw("   ")
                    };
                    let check = if is_checked {
                        Span::styled("[x] ", bold_style(OK))
                    } else {
                        Span::styled("[ ] ", dim_style())
                    };
                    let label_span = Span::styled(
                        option.clone(),
                        if is_cursor {
                            Style::default().fg(Color::White).add_modifier(Modifier::BOLD)
                        } else if is_checked {
                            text_style()
                        } else {
                            dim_style()
                        },
                    );
                    let line = Line::from(vec![marker, check, label_span]);
                    lines.push(if is_cursor {
                        line.style(Style::default().bg(SELECT_BG))
                    } else {
                        line
                    });
                }
                lines.push(key_hints_line(&[
                    ("Space", "toggle"),
                    ("Enter", "apply"),
                    ("a", "all"),
                    ("c", "clear"),
                    ("Esc", "cancel"),
                ]));
                f.render_widget(Paragraph::new(lines), inner);
            }
            Modal::FormatPick {
                options,
                selected,
                cursor,
            } => {
                let height = (options.len() as u16 + 6)
                    .min(area.height.saturating_sub(2))
                    .max(8);
                let popup = centered_rect(area.width.saturating_sub(4).min(58), height, area);
                f.render_widget(Clear, popup);
                let title = Line::from(vec![
                    title_span("Formats"),
                    source_span(Some(self.search.source.label())),
                ]);
                let block = panel(title, ACCENT);
                let inner = block.inner(popup);
                f.render_widget(block, popup);
                if inner.height < 2 || inner.width < 10 {
                    return;
                }
                let list_rows = inner.height.saturating_sub(2) as usize;
                let mut offset = 0usize;
                if *cursor >= list_rows {
                    offset = cursor + 1 - list_rows;
                }
                let mut lines: Vec<Line<'static>> = Vec::new();
                lines.push(Line::from(vec![
                    Span::styled(" Selected: ", dim_style()),
                    Span::styled(format!("{}", selected.len()), bold_style(ACCENT)),
                    Span::styled("  (multi-select, empty = all)", dim_style()),
                ]));
                let end = (offset + list_rows).min(options.len());
                for idx in offset..end {
                    let (key, label) = options[idx];
                    let is_cursor = idx == *cursor;
                    let is_checked = selected.iter().any(|s| s == key);
                    let marker = if is_cursor {
                        Span::styled(" ▸ ", bold_style(ACCENT))
                    } else {
                        Span::raw("   ")
                    };
                    let check = if is_checked {
                        Span::styled("[x] ", bold_style(OK))
                    } else {
                        Span::styled("[ ] ", dim_style())
                    };
                    let label_span = Span::styled(
                        label.to_string(),
                        if is_cursor {
                            Style::default()
                                .fg(Color::White)
                                .add_modifier(Modifier::BOLD)
                        } else if is_checked {
                            text_style()
                        } else {
                            dim_style()
                        },
                    );
                    let line = Line::from(vec![marker, check, label_span]);
                    lines.push(if is_cursor {
                        line.style(Style::default().bg(SELECT_BG))
                    } else {
                        line
                    });
                }
                lines.push(key_hints_line(&[
                    ("Space", "toggle"),
                    ("Enter", "apply"),
                    ("a", "all"),
                    ("c", "clear"),
                    ("Esc", "cancel"),
                ]));
                f.render_widget(Paragraph::new(lines), inner);
            }
        }
    }
}

fn missing_rarity_requests(detail: &DeckOwnership) -> Vec<(String, String, String)> {
    detail
        .cards
        .iter()
        .filter(|card| {
            card.need > card.owned
                && !is_basic_land_name(&card.name)
                && card.rarity.trim().is_empty()
        })
        .map(|card| (card.name.clone(), card.set.clone(), card.cn.clone()))
        .collect()
}

fn wildcard_line(detail: &DeckOwnership, pending: bool, error: Option<&str>) -> Line<'static> {
    let needs = detail.wildcard_needs();
    let mut spans = vec![Span::styled("Arena wildcards needed ", dim_style())];
    for (label, count, color) in [
        ("Common", needs.common, RARITY_COMMON),
        ("Uncommon", needs.uncommon, RARITY_UNCOMMON),
        ("Rare", needs.rare, RARITY_RARE),
        ("Mythic", needs.mythic, RARITY_MYTHIC),
    ] {
        spans.push(chip(
            format!(" {label} {count} "),
            if count > 0 { color } else { DIM },
            BADGE_BG,
        ));
        spans.push(Span::raw(" "));
    }
    if needs.unknown > 0 {
        spans.push(chip(format!(" Unknown {} ", needs.unknown), WARN, WARN_BG));
        spans.push(Span::raw(" "));
    }
    spans.push(Span::styled("total ", dim_style()));
    spans.push(Span::styled(
        needs.total().to_string(),
        bold_style(if needs.total() == 0 { OK } else { TEXT }),
    ));
    if needs.unknown > 0 && !pending {
        spans.push(Span::styled("  press w", dim_style()));
    }
    if pending {
        spans.push(Span::styled("  checking rarities...", bold_style(WARN)));
    } else if let Some(err) = error {
        if needs.unknown > 0 {
            spans.push(Span::styled(
                format!("  lookup failed: {err}"),
                Style::default().fg(ERR),
            ));
        }
    }
    Line::from(spans)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct AppStateSaved {
    db_path: String,
    collection_path: String,
    params: ScanParams,
    matches: Vec<DeckMatch>,
    quick_filter: String,
    format_filter: Vec<String>,
    group: String,
    sort: String,
    sort_desc: bool,
    selected_provider_id: Option<String>,
    has_scanned: bool,
    arena_format: String,
    search: SearchSettingsSaved,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SearchSettingsSaved {
    source: String,
    mode: String,
    card_name: String,
    deck_name: String,
    formats: Vec<String>,
    limit: String,
    force: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CollectionSearchSavedState {
    collection_path: String,
    completed: Vec<String>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    formats: Vec<String>,
}

fn collection_search_state_file() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "mtga-tools")
        .map(|dirs| dirs.data_dir().join("collection-search-state.json"))
}

fn load_collection_search_saved_state(collection_path: &str) -> Option<CollectionSearchSavedState> {
    let path = collection_search_state_file()?;
    let data = std::fs::read_to_string(path).ok()?;
    let state: CollectionSearchSavedState = serde_json::from_str(&data).ok()?;
    if state.collection_path != collection_path {
        return None;
    }
    Some(state)
}

fn save_collection_search_saved_state(
    collection_path: &str,
    completed: &[String],
    source: &str,
    formats: &[String],
) {
    if let Some(file) = collection_search_state_file() {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let state = CollectionSearchSavedState {
            collection_path: collection_path.to_string(),
            completed: completed.to_vec(),
            source: source.to_string(),
            formats: formats.to_vec(),
        };
        if let Ok(data) = serde_json::to_string(&state) {
            let _ = std::fs::write(file, data);
        }
    }
}

fn clear_collection_search_saved_state() {
    if let Some(file) = collection_search_state_file() {
        let _ = std::fs::remove_file(file);
    }
}

fn search_settings_file() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "mtga-tools")
        .map(|dirs| dirs.data_dir().join("search-settings.json"))
}

fn load_search_settings() -> Option<SearchSettingsSaved> {
    let path = search_settings_file()?;
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

fn save_search_settings(settings: &SearchSettingsSaved) {
    if let Some(file) = search_settings_file() {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(data) = serde_json::to_string(settings) {
            let _ = std::fs::write(file, data);
        }
    }
}

fn app_state_file() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "mtga-tools")
        .map(|dirs| dirs.data_dir().join("app-state.json"))
}

fn load_app_state() -> Option<AppStateSaved> {
    let path = app_state_file()?;
    let data = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

fn save_app_state(state: &AppStateSaved) {
    if let Some(file) = app_state_file() {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(data) = serde_json::to_string(state) {
            let _ = std::fs::write(file, data);
        }
    }
}

fn group_from_str(s: &str) -> GroupFilter {
    match s {
        "Normal" => GroupFilter::Normal,
        "Mana" => GroupFilter::Mana,
        "Small" => GroupFilter::Small,
        "Issues" => GroupFilter::Issues,
        _ => GroupFilter::All,
    }
}

fn sort_from_str(s: &str) -> SortKey {
    match s {
        "Owned" => SortKey::Owned,
        "Total" => SortKey::Total,
        "Name" => SortKey::Name,
        "Format" => SortKey::Format,
        "Source" => SortKey::Source,
        "ID" => SortKey::Id,
        _ => SortKey::Ratio,
    }
}

fn collection_path_file() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("", "", "mtga-tools")
        .map(|dirs| dirs.data_dir().join("collection-path.txt"))
}

fn load_saved_collection_path() -> Option<String> {
    let path = collection_path_file()?;
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn save_collection_path(path: &str) {
    if let Some(file) = collection_path_file() {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(file, path);
    }
}

fn arena_summary_line(
    arena: Option<&crate::matching::ArenaCompat>,
    pending: bool,
    error: Option<&str>,
    format: ArenaFormat,
) -> Line<'static> {
    let mut spans = vec![
        Span::styled("Arena legality ", dim_style()),
        chip(format!(" {} ", format), ACCENT, CHIP_BG),
        Span::raw(" "),
        Span::styled("(f to change)", dim_style()),
        Span::raw(" "),
    ];
    if pending {
        spans.push(Span::styled("checking...", bold_style(WARN)));
    } else if let Some(arena) = arena {
        if arena.has_errors() {
            if arena.not_in_arena > 0 {
                spans.push(chip(
                    format!(" not in arena {} ", arena.not_in_arena),
                    ERR,
                    ERR_BG,
                ));
                spans.push(Span::raw(" "));
            }
            if arena.banned > 0 {
                spans.push(chip(format!(" banned {} ", arena.banned), ERR, ERR_BG));
                spans.push(Span::raw(" "));
            }
            if arena.not_legal > 0 {
                spans.push(chip(
                    format!(" not legal {} ", arena.not_legal),
                    WARN,
                    WARN_BG,
                ));
                spans.push(Span::raw(" "));
            }
        } else {
            spans.push(chip(" OK ", OK, OK_BG));
        }
    } else if let Some(err) = error {
        spans.push(Span::styled(
            format!("failed: {err}"),
            Style::default().fg(ERR),
        ));
    } else {
        spans.push(Span::styled(
            "press a to check: not in arena / banned",
            dim_style(),
        ));
    }
    Line::from(spans)
}

fn parse_clipboard_deck(text: &str, _db: Option<&Db>) -> Result<Vec<String>, String> {
    let deck = crate::arena_text::parse(text).map_err(|e| format!("Invalid clipboard deck: {e}"))?;
    let mut seen = HashSet::new();
    let mut cards = Vec::new();
    for entry in deck.main.into_iter().chain(deck.sideboard) {
        let name = entry.name.trim().to_string();
        if name.is_empty() || !name.chars().any(char::is_alphabetic) {
            continue;
        }
        if entry.set.as_deref().unwrap_or("").trim().is_empty()
            || entry
                .collector_number
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            return Err(format!("Invalid card line: {name}"));
        }
        let key = normalize_name(&name);
        if seen.insert(key) {
            cards.push(name);
        }
    }
    if cards.is_empty() {
        return Err("Clipboard deck has no valid cards.".into());
    }
    Ok(cards)
}

fn read_clipboard_text() -> Result<String, String> {
    let commands: &[&[&str]] = &[
        &["wl-paste"],
        &["xclip", "-selection", "clipboard", "-o"],
        &["xsel", "--clipboard", "--output"],
        &["pbpaste"],
        &["powershell", "-NoProfile", "-Command", "Get-Clipboard"],
    ];
    for cmd in commands {
        if let Ok(output) = std::process::Command::new(cmd[0])
            .args(&cmd[1..])
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout).to_string();
                if !text.trim().is_empty() {
                    return Ok(text);
                }
            }
        }
    }
    Err("Clipboard is not available or empty.".into())
}

pub fn run(db_path: String, collection_path: Option<String>) -> Result<(), String> {
    let (daemon_client, daemon_label, daemon_status, initial_snapshot) = match daemon::ensure_daemon() {
        Ok(mut client) => {
            let snapshot = client.get_state().ok();
            (Some(client), "daemon", "Daemon ready.".to_string(), snapshot)
        }
        Err(e) => (None, "embedded", format!("Daemon unavailable ({e}); using embedded worker."), None),
    };

    let resolved_collection = collection_path
        .or_else(load_saved_collection_path)
        .unwrap_or_default();

    let (event_tx, event_rx) = mpsc::channel();
    let mut app = App::new(
        db_path,
        resolved_collection,
        daemon_client,
        daemon_label,
        event_tx,
        event_rx,
    );
    app.load_collection_and_db();
    if let Some(state) = load_app_state() {
        app.apply_app_state(state);
    }
    if let Some(snapshot) = initial_snapshot {
        app.apply_daemon_snapshot(snapshot);
    }
    app.apply_saved_search_settings();
    if app.collection.is_none() {
        app.modal = Some(Modal::Input {
            title: "Path to MTGA collection JSON:".into(),
            value: app.collection_path.clone(),
            kind: InputKind::CollectionPath,
        });
        app.status = app
            .collection_error
            .clone()
            .unwrap_or_else(|| "Collection not loaded: enter path to MTGA collection JSON.".into());
        app.status_error = true;
    } else {
        app.apply_saved_collection_search_state();
        if app.status.is_empty() {
            app.status = daemon_status;
        }
    }

    let original_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
        original_hook(info);
    }));

    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = io::stdout();
    let _ = execute!(stdout, EnterAlternateScreen);
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            return Err(e.to_string());
        }
    };

    let result = app.run_loop(&mut terminal);

    if app.search.mode == SearchMode::Collection && app.search.auto_source == AutoSource::Collection {
        save_collection_search_saved_state(
            &app.collection_path,
            &app.search.auto_completed.iter().cloned().collect::<Vec<_>>(),
            app.search.source.label(),
            &app.search.formats,
        );
    }
    app.save_search_settings();
    app.save_app_state();

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    result.map_err(|e| e.to_string())
}


fn bold_style(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn text_style() -> Style {
    Style::default().fg(TEXT)
}

fn dim_style() -> Style {
    Style::default().fg(DIM)
}

fn title_span(text: impl Into<String>) -> Span<'static> {
    Span::styled(format!(" {} ", text.into()), bold_style(ACCENT))
}

fn table_header(labels: &[&'static str]) -> Row<'static> {
    Row::new(labels.iter().map(|s| Cell::from(*s)).collect::<Vec<_>>())
        .style(bold_style(ACCENT).bg(BADGE_BG))
}

fn row_style(selected: bool, idx: usize) -> Style {
    if selected {
        Style::default()
            .bg(SELECT_BG)
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else if idx % 2 == 1 {
        Style::default().bg(STRIPE_BG)
    } else {
        Style::default()
    }
}

fn empty_headline(text: impl Into<String>, color: Color) -> Line<'static> {
    Line::from(Span::styled(text.into(), bold_style(color)))
}

fn empty_hint(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(text.into(), dim_style()))
}

fn chip(text: impl Into<String>, fg: Color, bg: Color) -> Span<'static> {
    Span::styled(
        text.into(),
        Style::default().fg(fg).bg(bg).add_modifier(Modifier::BOLD),
    )
}

fn tab_chip(label: &str, active: bool) -> Span<'static> {
    if active {
        chip(format!(" {label} "), Color::Black, ACCENT)
    } else {
        chip(format!(" {label} "), DIM, CHIP_BG)
    }
}

fn panel(title: Line<'static>, color: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .title(title)
}

fn panel_str(title: &str, color: Color) -> Block<'static> {
    panel(Line::from(title_span(title)), color)
}

fn ratio_color(ratio: f64) -> Color {
    let pct = ratio * 100.0;
    if pct >= 95.0 {
        OK
    } else if pct >= 75.0 {
        WARN
    } else {
        ERR
    }
}

fn source_span(source: Option<&str>) -> Span<'static> {
    let (label, color) = match source {
        Some("Moxfield") => (" Mox ", MOX_COLOR),
        Some("Arch") | Some("Archidekt") => (" Arch ", ARCH_COLOR),
        Some(other) => (other, DIM),
        None => (" ? ", DIM),
    };
    chip(label.to_string(), color, BADGE_BG)
}

fn arena_badges(historic: bool, timeless: bool, brawl: bool) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    for (label, legal) in [("H", historic), ("T", timeless), ("B", brawl)] {
        out.push(chip(
            format!(" {label} "),
            if legal { OK } else { ERR },
            if legal { OK_BG } else { ERR_BG },
        ));
        out.push(Span::raw(" "));
    }
    out.pop();
    out
}

fn key_chip(key: &str) -> Span<'static> {
    chip(format!(" {key} "), ACCENT, CHIP_BG)
}

fn key_hints_line(items: &[(&str, &str)]) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, (key, desc)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        spans.push(key_chip(key));
        spans.push(Span::styled(format!(" {desc}"), Style::default().fg(DIM)));
    }
    Line::from(spans)
}

fn render_centered(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage(35),
            Constraint::Min(1),
            Constraint::Percentage(35),
        ])
        .split(area);
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true }),
        chunks[1],
    );
}

#[derive(Debug, PartialEq, Eq)]
enum CardNameCheck {
    Exact(String),
    Similar(Vec<String>),
    Missing,
}

fn dedup_card_names(names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|name| seen.insert(normalize_name(name)))
        .collect()
}

fn compare_provider_card_name(query: &str, candidates: &[String], limit: usize) -> CardNameCheck {
    let qn = normalize_name(query);
    for name in candidates {
        if normalize_name(name) == qn {
            return CardNameCheck::Exact(name.clone());
        }
    }
    let mut suggestions = Vec::new();
    let mut seen = HashSet::new();
    for name in candidates {
        let key = normalize_name(name);
        if seen.insert(key) {
            suggestions.push(name.clone());
            if suggestions.len() >= limit {
                break;
            }
        }
    }
    if suggestions.is_empty() {
        CardNameCheck::Missing
    } else {
        CardNameCheck::Similar(suggestions)
    }
}

fn check_card_name(query: &str, names: &[String], limit: usize) -> CardNameCheck {
    let qn = normalize_name(query);
    if qn.is_empty() {
        return CardNameCheck::Exact(String::new());
    }
    let qlen = qn.chars().count();
    let max_dist = if qlen <= 4 { 1 } else { 2 };
    let mut similar: Vec<(u8, usize, usize, String)> = Vec::new();
    for name in names {
        let nn = normalize_name(name);
        if nn == qn {
            return CardNameCheck::Exact(name.clone());
        }
        if qlen < 2 {
            continue;
        }
        let nlen = nn.chars().count();
        let prefix = nn.starts_with(&qn) || (nlen >= 3 && qn.starts_with(&nn));
        let contains = nn.contains(&qn) || (nlen >= 3 && qn.contains(&nn));
        if !(prefix || contains || qlen.abs_diff(nlen) <= max_dist) {
            continue;
        }
        let dist = levenshtein(&qn, &nn);
        if prefix || contains || dist <= max_dist {
            let tier = if prefix {
                0
            } else if contains {
                1
            } else {
                2
            };
            similar.push((tier, dist, nlen.abs_diff(qlen), name.clone()));
        }
    }
    similar.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.cmp(&b.3))
    });
    let mut candidates: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for (_, _, _, name) in similar {
        if seen.insert(normalize_name(&name)) {
            candidates.push(name);
            if candidates.len() >= limit {
                break;
            }
        }
    }
    if candidates.is_empty() {
        CardNameCheck::Missing
    } else {
        CardNameCheck::Similar(candidates)
    }
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn cmp_primary(a: &DeckMatch, b: &DeckMatch, key: SortKey) -> CmpOrdering {
    match key {
        SortKey::Ratio => a
            .ratio()
            .partial_cmp(&b.ratio())
            .unwrap_or(CmpOrdering::Equal),
        SortKey::Owned => a.owned.cmp(&b.owned),
        SortKey::Total => a.total.cmp(&b.total),
        SortKey::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        SortKey::Format => a.format.cmp(&b.format),
        SortKey::Source => a.source.cmp(&b.source),
        SortKey::Id => a.provider_id.cmp(&b.provider_id),
    }
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

// ── Platform helpers ─────────────────────────────────────────────────────────

fn card_info_url(name: &str, set: &str, cn: &str) -> String {
    let set = set.trim();
    let cn = cn.trim();
    if !set.is_empty() && !cn.is_empty() {
        format!(
            "https://scryfall.com/card/{}/{}",
            urlencoding::encode(&set.to_lowercase()),
            urlencoding::encode(cn)
        )
    } else {
        let query = format!("!\"{name}\"");
        format!(
            "https://scryfall.com/search?q={}",
            urlencoding::encode(&query)
        )
    }
}

fn open_url(url: &str) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn copy_osc52(text: &str) {
    let encoded = base64_encode(text.as_bytes());
    let seq = format!("\x1b]52;c;{encoded}\x07");
    let mut out = io::stdout();
    let _ = out.write_all(seq.as_bytes());
    let _ = out.flush();
}

