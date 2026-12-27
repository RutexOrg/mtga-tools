use std::collections::HashMap;
use std::fs::{self, read_to_string, write};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_str, json, to_string};
use ureq::Agent;

use crate::card::{clean_collector_number, normalize_name};

const CACHE_FILE: &str = "card-meta-cache.json";
const COLLECTION_URL: &str = "https://api.scryfall.com/cards/collection";
const BATCH_SIZE: usize = 75;
const REQUEST_DELAY: Duration = Duration::from_millis(110);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CardMeta {
    pub rarity: String,
    #[serde(default)]
    pub basic_land: bool,
}

#[derive(Debug, Deserialize)]
struct CollectionResponse {
    #[serde(default)]
    data: Vec<ApiCard>,
}

#[derive(Debug, Deserialize)]
struct ApiCard {
    #[serde(default)]
    name: String,
    #[serde(default)]
    set: String,
    #[serde(default)]
    collector_number: String,
    #[serde(default)]
    rarity: String,
    #[serde(default)]
    type_line: String,
}

pub fn meta_key(name: &str, set: &str, cn: &str) -> String {
    let set = set.trim().to_ascii_uppercase();
    let cn = clean_collector_number(cn);
    if !set.is_empty() && !cn.is_empty() {
        format!("{set}|{cn}")
    } else {
        format!("name|{}", normalize_name(name))
    }
}

fn cache_path() -> Option<PathBuf> {
    ProjectDirs::from("", "", "mtga-tools").map(|dirs| dirs.cache_dir().join(CACHE_FILE))
}

fn load_cache() -> HashMap<String, CardMeta> {
    let Some(path) = cache_path() else {
        return HashMap::new();
    };
    read_to_string(path)
        .ok()
        .and_then(|data| from_str(&data).ok())
        .unwrap_or_default()
}

fn save_cache(cache: &HashMap<String, CardMeta>) {
    let Some(path) = cache_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(data) = to_string(cache) {
        let _ = write(path, data);
    }
}

fn post_batch(agent: &Agent, identifiers: Value) -> Result<CollectionResponse, String> {
    let body = json!({ "identifiers": identifiers }).to_string();
    let response = agent
        .post(COLLECTION_URL)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", "mtga-tools/0.1")
        .send(body)
        .map_err(|e| format!("Scryfall request failed: {e}"))?;
    let text = response
        .into_body()
        .read_to_string()
        .map_err(|e| format!("Scryfall response read failed: {e}"))?;
    from_str::<CollectionResponse>(&text)
        .map_err(|e| format!("Scryfall response parse failed: {e}"))
}

fn index_response(
    response: CollectionResponse,
    by_printing: &mut HashMap<(String, String), CardMeta>,
    by_name: &mut HashMap<String, CardMeta>,
) {
    for card in response.data {
        let meta = CardMeta {
            rarity: card.rarity.trim().to_ascii_lowercase(),
            basic_land: card.type_line.to_ascii_lowercase().contains("basic land"),
        };
        if card.rarity.trim().is_empty() {
            continue;
        }
        if !card.set.trim().is_empty() && !card.collector_number.trim().is_empty() {
            by_printing.insert(
                (
                    card.set.trim().to_ascii_uppercase(),
                    clean_collector_number(&card.collector_number),
                ),
                meta.clone(),
            );
        }
        if !card.name.trim().is_empty() {
            by_name.insert(normalize_name(&card.name), meta);
        }
    }
}

/// Resolve rarity/basic-land metadata for the requested cards.
/// Cards are cached on disk so opening the same old deck again is instant.
pub fn fetch_cards_meta(
    requests: &[(String, String, String)],
) -> Result<HashMap<String, CardMeta>, String> {
    let mut cache = load_cache();
    let mut result: HashMap<String, CardMeta> = HashMap::new();
    let mut pending: Vec<(String, String, String, String)> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();

    for (name, set, cn) in requests {
        let key = meta_key(name, set, cn);
        if let Some(meta) = cache.get(&key) {
            result.insert(key, meta.clone());
            continue;
        }
        if seen.insert(key.clone(), ()).is_none() {
            pending.push((key, name.clone(), set.clone(), cn.clone()));
        }
    }
    if pending.is_empty() {
        return Ok(result);
    }

    let agent = Agent::new_with_defaults();
    let mut by_printing: HashMap<(String, String), CardMeta> = HashMap::new();
    let mut by_name: HashMap<String, CardMeta> = HashMap::new();
    let mut unmatched: Vec<(String, String, String, String)> = Vec::new();

    for chunk in pending.chunks(BATCH_SIZE) {
        let identifiers: Vec<Value> = chunk
            .iter()
            .map(|(_, name, set, cn)| {
                let set = set.trim();
                let cn = clean_collector_number(cn);
                if !set.is_empty() && !cn.is_empty() {
                    json!({ "set": set.to_ascii_lowercase(), "collector_number": cn })
                } else {
                    json!({ "name": name })
                }
            })
            .collect();
        let response = post_batch(&agent, Value::Array(identifiers))?;
        index_response(response, &mut by_printing, &mut by_name);
        sleep(REQUEST_DELAY);

        for row in chunk {
            let (key, name, set, cn) = row;
            let printing_key = (set.trim().to_ascii_uppercase(), clean_collector_number(cn));
            if let Some(meta) = by_printing.get(&printing_key) {
                cache.insert(key.clone(), meta.clone());
                result.insert(key.clone(), meta.clone());
            } else if let Some(meta) = by_name.get(&normalize_name(name)) {
                cache.insert(key.clone(), meta.clone());
                result.insert(key.clone(), meta.clone());
            } else {
                unmatched.push(row.clone());
            }
        }
    }

    // Retry unresolved printings by exact card name (set/cn can be non-standard).
    let unmatched: Vec<_> = unmatched
        .into_iter()
        .filter(|(key, ..)| !result.contains_key(key))
        .collect();
    if !unmatched.is_empty() {
        let mut by_name_only: HashMap<String, CardMeta> = HashMap::new();
        for chunk in unmatched.chunks(BATCH_SIZE) {
            let identifiers: Vec<Value> = chunk
                .iter()
                .map(|(_, name, ..)| json!({ "name": name }))
                .collect();
            let response = post_batch(&agent, Value::Array(identifiers))?;
            let mut ignored = HashMap::new();
            index_response(response, &mut ignored, &mut by_name_only);
            sleep(REQUEST_DELAY);
        }
        for (key, name, ..) in unmatched {
            if let Some(meta) = by_name_only.get(&normalize_name(&name)) {
                cache.insert(key.clone(), meta.clone());
                result.insert(key, meta.clone());
            }
        }
    }

    save_cache(&cache);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_key_prefers_set_and_collector_number() {
        assert_eq!(meta_key("Sol Ring", "cmd", "201★"), "CMD|201");
        assert_eq!(meta_key("Sol Ring", "", ""), "name|sol ring");
    }

    #[test]
    fn index_response_extracts_rarity_and_basic_land() {
        let response: CollectionResponse = from_str(
            r#"{"data":[
                {"name":"Island","set":"war","collector_number":"256","rarity":"common","type_line":"Basic Land — Island"},
                {"name":"Sol Ring","set":"cmd","collector_number":"201","rarity":"rare","type_line":"Artifact"}
            ]}"#,
        )
        .unwrap();
        let mut by_printing = HashMap::new();
        let mut by_name = HashMap::new();
        index_response(response, &mut by_printing, &mut by_name);
        let island = &by_printing[&("WAR".to_string(), "256".to_string())];
        assert_eq!(island.rarity, "common");
        assert!(island.basic_land);
        let sol_ring = &by_printing[&("CMD".to_string(), "201".to_string())];
        assert_eq!(sol_ring.rarity, "rare");
        assert!(!by_name["sol ring"].basic_land);
    }
}
