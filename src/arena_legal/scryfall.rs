use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

const BULK_DATA_URL: &str = "https://api.scryfall.com/bulk-data";
const CACHE_FILE: &str = "scryfall-oracle-cache.jsonl";
const STALE_HOURS: u64 = 48;

// ── Serde types for Scryfall API ─────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct BulkDataResponse {
    data: Vec<BulkDataEntry>,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct BulkDataEntry {
    #[serde(rename = "type")]
    entry_type: String,
    #[serde(rename = "download_uri")]
    download_uri: String,
    #[serde(rename = "jsonl_download_uri", default)]
    jsonl_download_uri: Option<String>,
    #[serde(rename = "updated_at")]
    updated_at: String,
    name: String,
}

// ── Card entry stored in our index ───────────────────────────────────────────

#[derive(Debug, Deserialize, Serialize)]
pub struct ScryfallCardEntry {
    pub name: String,
    #[serde(default)]
    pub games: Vec<String>,
    #[serde(default)]
    pub legalities: HashMap<String, String>,
    #[serde(default)]
    pub type_line: String,
    #[serde(default)]
    pub arena_id: Option<i64>,
}

// ── Cache metadata ───────────────────────────────────────────────────────────

#[derive(Debug, Deserialize, Serialize)]
struct CacheMeta {
    updated_at: String,
    cached_at: String,
    card_count: usize,
}

// ── Public API ───────────────────────────────────────────────────────────────

pub fn load_oracle_cards(refresh: bool) -> Result<HashMap<String, ScryfallCardEntry>, Box<dyn std::error::Error>> {
    let cache_path = cache_path();
    let meta_path = meta_path();

    if !refresh && cache_path.exists() && meta_path.exists() {
        let meta: CacheMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;
        if !is_stale(&meta) {
            eprintln!(
                "Using cached Scryfall data ({} cards, cached at {})",
                meta.card_count, meta.cached_at
            );
            return load_from_cache(&cache_path);
        }
        eprintln!("Scryfall cache is stale, refreshing...");
    } else if !refresh && cache_path.exists() {
        eprintln!("No cache metadata found, re-downloading...");
    }

    download_and_cache()
}

// ── Internals ────────────────────────────────────────────────────────────────

fn cache_path() -> PathBuf {
    let dirs = directories::ProjectDirs::from("", "", "mtga-tools")
        .expect("Could not determine project directories");
    let cache_dir = dirs.cache_dir();
    fs::create_dir_all(cache_dir).ok();
    cache_dir.join(CACHE_FILE)
}

fn meta_path() -> PathBuf {
    let dirs = directories::ProjectDirs::from("", "", "mtga-tools")
        .expect("Could not determine project directories");
    let cache_dir = dirs.cache_dir();
    fs::create_dir_all(cache_dir).ok();
    cache_dir.join(format!("{CACHE_FILE}.meta.json"))
}

fn is_stale(meta: &CacheMeta) -> bool {
    // Try to parse the cached_at timestamp
    if let Ok(cached_at) = parse_iso8601(&meta.cached_at) {
        let elapsed = SystemTime::now()
            .duration_since(cached_at)
            .unwrap_or(Duration::ZERO);
        elapsed > Duration::from_secs(STALE_HOURS * 3600)
    } else {
        true
    }
}

fn parse_iso8601(s: &str) -> Result<SystemTime, Box<dyn std::error::Error>> {
    // Simple parser for "2026-07-13T21:03:15.000+00:00" format
    // Just extract date and time parts
    let s = s.trim_end_matches('Z');
    let naive = if let Some(pos) = s.find('+') {
        &s[..pos]
    } else if let Some(pos) = s.rfind('-') {
        // Check if this is a timezone offset or a date separator
        let after = &s[pos + 1..];
        if after.len() >= 2 && after.as_bytes()[0].is_ascii_digit() {
            &s[..pos]
        } else {
            s
        }
    } else {
        s
    };

    // Parse "2026-07-13T21:03:15.000"
    let naive = naive.trim_end_matches('.');
    // Strip fractional seconds (e.g. "21:03:15.000" → "21:03:15")
    let naive = if let Some(pos) = naive.find('.') {
        &naive[..pos]
    } else {
        naive
    };
    let parts: Vec<&str> = naive.split('T').collect();
    if parts.len() != 2 {
        return Err("Invalid datetime format".into());
    }

    let date_parts: Vec<u32> = parts[0].split('-').filter_map(|p| p.parse().ok()).collect();
    let time_parts: Vec<u32> = parts[1].split(':').filter_map(|p| p.parse().ok()).collect();

    if date_parts.len() != 3 || time_parts.len() < 3 {
        return Err("Invalid datetime parts".into());
    }

    let (y, m, d) = (date_parts[0], date_parts[1], date_parts[2]);
    let (h, min, s) = (time_parts[0], time_parts[1], time_parts[2]);

    // Calculate days since epoch (simplified)
    let days = days_from_ymd(y, m, d);
    let secs = days as u64 * 86400 + h as u64 * 3600 + min as u64 * 60 + s as u64;
    Ok(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
}

fn days_from_ymd(y: u32, m: u32, d: u32) -> i64 {
    let y = y as i64;
    let m = m as i64;
    let d = d as i64;
    let mut year = y;
    let mut month = m;
    if month <= 2 {
        year -= 1;
        month += 12;
    }
    let era = year / 400;
    let yoe = year - era * 400;
    let doy = (153 * (month - 3) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn now_iso8601() -> String {
    let dur = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let secs = dur.as_secs();
    let days = (secs / 86400) as i64;
    let remaining = secs % 86400;
    let h = remaining / 3600;
    let m = (remaining % 3600) / 60;
    let s = remaining % 60;

    // Convert days back to ymd
    let (y, mo, d) = ymd_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.000+00:00")
}

fn ymd_from_days(mut days: i64) -> (i64, i64, i64) {
    days += 719468;
    let era = days / 146097;
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn is_usable(card: &ScryfallCardEntry) -> bool {
    !card.type_line.contains("Token")
        && !card.type_line.contains("Attraction")
        && !card.type_line.contains("Scheme")
        && !card.type_line.contains("Vanguard")
}

fn load_from_cache(
    path: &PathBuf,
) -> Result<HashMap<String, ScryfallCardEntry>, Box<dyn std::error::Error>> {
    let file = fs::File::open(path)?;
    let reader = BufReader::new(file);
    let mut cards = HashMap::new();

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(card) = serde_json::from_str::<ScryfallCardEntry>(&line) {
            if is_usable(&card) {
                let key = normalize_card_name(&card.name);
                cards.insert(key, card);
            }
        }
    }

    eprintln!("Loaded {} cards from cache", cards.len());
    Ok(cards)
}

fn download_and_cache() -> Result<HashMap<String, ScryfallCardEntry>, Box<dyn std::error::Error>> {
    let agent = ureq::Agent::new_with_defaults();

    // Step 1: Get bulk data metadata
    eprintln!("Fetching Scryfall bulk data metadata...");
    let body = agent
        .get(BULK_DATA_URL)
        .header("Accept", "application/json")
        .call()?
        .body_mut()
        .read_to_string()?;

    let bulk_resp: BulkDataResponse = serde_json::from_str(&body)?;

    let oracle = bulk_resp
        .data
        .iter()
        .find(|e| e.entry_type == "oracle_cards")
        .ok_or("Oracle Cards entry not found in bulk data")?;

    eprintln!("Oracle Cards: updated_at = {}", oracle.updated_at);

    // Step 2: Download card data
    // Prefer gzipped JSONL if available, fall back to plain JSON
    let use_gzip = oracle.jsonl_download_uri.is_some();
    let url = if use_gzip {
        let url = oracle.jsonl_download_uri.as_ref().unwrap();
        eprintln!("Downloading JSONL (gzipped) from: {url}");
        url.as_str()
    } else {
        eprintln!("Downloading JSON from: {}", oracle.download_uri);
        oracle.download_uri.as_str()
    };

    let mut response = agent
        .get(url)
        .call()?;

    let content = if use_gzip {
        let reader = response
            .body_mut()
            .with_config()
            .limit(250 * 1024 * 1024)
            .reader();

        let mut decoder = GzDecoder::new(reader);
        let mut buf = Vec::new();
        decoder.read_to_end(&mut buf)?;
        String::from_utf8(buf)?
    } else {
        response
            .body_mut()
            .with_config()
            .limit(600 * 1024 * 1024) // 600MB for uncompressed JSON
            .read_to_string()?
    };

    // Step 3: Parse into index
    let mut cards = HashMap::new();
    let mut count = 0usize;

    if use_gzip {
        // JSONL: one card object per line
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(card) = serde_json::from_str::<ScryfallCardEntry>(line) {
                if is_usable(&card) {
                    let key = normalize_card_name(&card.name);
                    cards.insert(key, card);
                    count += 1;
                }
            }
        }
    } else {
        // Plain JSON: a JSON array of card objects
        let arr: Vec<ScryfallCardEntry> = serde_json::from_str(&content)?;
        for card in arr {
            if is_usable(&card) {
                let key = normalize_card_name(&card.name);
                cards.insert(key, card);
                count += 1;
            }
        }
    }

    eprintln!("Parsed {count} cards from Scryfall");

    // Step 4: Write cache as JSONL (always)
    let cache_path = cache_path();
    let meta_path = meta_path();

    {
        let mut cache_file = fs::File::create(&cache_path)?;
        use std::io::Write;
        for card in cards.values() {
            let line = serde_json::to_string(card)?;
            writeln!(cache_file, "{line}")?;
        }
    }

    let meta = CacheMeta {
        updated_at: oracle.updated_at.clone(),
        cached_at: now_iso8601(),
        card_count: count,
    };
    fs::write(&meta_path, serde_json::to_string_pretty(&meta)?)?;

    eprintln!("Cached to {}", cache_path.display());
    Ok(cards)
}

fn normalize_card_name(name: &str) -> String {
    // Lowercase, strip A- prefix for Alchemy cards
    let name = name.trim().to_lowercase();
    if let Some(stripped) = name.strip_prefix("a-") {
        stripped.to_string()
    } else {
        name
    }
}
