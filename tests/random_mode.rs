use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use mtga_tools::search::{run_search_job, SearchJobParams, SearchSource};

#[test]
fn random_mode_fetches_pages_and_downloads() {
    let tmp = std::env::temp_dir().join("mtga-random-test.db");
    let _ = std::fs::remove_file(&tmp);
    let db_path = tmp.to_string_lossy().to_string();

    let cancel = Arc::new(AtomicBool::new(false));
    let generation = 1u64;
    let (tx, rx) = mpsc::channel::<(u64, mtga_tools::search::SearchEvent)>();

    let params = SearchJobParams {
        db_path: db_path.clone(),
        source: SearchSource::Moxfield,
        card_name: None,
        deck_name: None,
        formats: vec![],
        limit: 50,
        force: true,
        random: true,
    };

    let cancel_clone = cancel.clone();
    std::thread::spawn(move || {
        run_search_job(params, cancel_clone, generation, tx);
    });

    let mut found_decks = Vec::new();
    let mut fetched = 0u32;
    let mut skipped = 0u32;
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while std::time::Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok((_g, ev)) => match ev {
                mtga_tools::search::SearchEvent::Found { decks } => {
                    found_decks = decks;
                }
                mtga_tools::search::SearchEvent::Done { fetched: f, skipped: s, .. } => {
                    fetched = f;
                    skipped = s;
                    break;
                }
                _ => {}
            },
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    cancel.store(true, Ordering::SeqCst);
    let _ = std::fs::remove_file(&tmp);

    assert!(!found_decks.is_empty(), "random mode returned no decks");
    let mut ids: Vec<_> = found_decks.iter().map(|d| d.id.clone()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), found_decks.len(), "duplicate decks in random batch (overlap not minimized)");
    println!("RANDOM DECK SAMPLE: {}", found_decks[0].name);
    println!("FOUND={}, FETCHED={}, SKIPPED={}", found_decks.len(), fetched, skipped);
}