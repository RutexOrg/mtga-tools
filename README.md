# mtga-tools

Personal MTGA tooling: downloads decks from Archidekt/Moxfield into SQLite and
matches them against your MTGA collection in a terminal UI.

## Run

```bash
cargo run -- --collection /path/to/mtga_collection.json
```

`--db` defaults to `mtga.db`; pass `--db /path/to/other.db` to override it.
If `--collection` is omitted, mtga-tools uses a previously saved collection path
or opens a small input dialog asking for the path to the MTGA collection JSON;
the entered path is saved for future launches. Otherwise the original default
path is used (`C:\dev\mtga-collection-extractor\data\output\mtga_collection.json`).

The TUI starts a background daemon (`mtga-tools daemon`) automatically and
connects to it; if the daemon cannot be started, scanning falls back to an
embedded worker. No scan is started automatically at launch: set a Matches
filter (`m`/`z`/`n`/`c`/`a`) or press `r` to run a fresh scan (no cached match
results); the UI stays responsive, shows progress, and the scan can be
cancelled.

```bash
# start the daemon manually (optional, TUI does this itself)
cargo run -- daemon

# stop the background daemon (graceful shutdown + state cleanup)
cargo run -- kill-server
```

## TUI controls

Use `1` / `2` / `3` (or `Tab`) to switch between **Matches**, **Search**, and
**Deck**. Press `?` in the TUI for the full key reference.

### Matches screen

| Key | Action |
| --- | --- |
| `Enter` | open selected deck |
| `j`/`k` or arrows, `PgUp`/`PgDn`, `Home`/`End` | navigate |
| `/` | quick filter by name / id / format (no rescan) |
| `f` | filter by deck format (multi-select dropdown) |
| `m` | minimum owned % (rescan) |
| `z` | minimum deck size (rescan) |
| `n` | deck name filter (rescan) |
| `c` | required cards, comma-separated (rescan) |
| `a` | toggle Arena legality check (rescan) |
| `e` | show/hide decks with Arena errors |
| `s` / `S` | cycle sort field / reverse sort direction |
| `g` | cycle group filter (All / Normal / Mana / Small / Issues) |
| `r` / `x` | rescan / cancel scan |
| `o` / `y` | open deck URL / copy URL (OSC 52) |
| `?` | help |
| `q q` | quit TUI (daemon keeps running) |
| `Ctrl+C` | quit TUI (daemon keeps running) |

### Search screen

The Search screen has a filter form (source, card name, deck name, formats,
limit, force refetch), a progress panel, and a found-decks table. Card names
are looked up through the selected provider's API (Archidekt card autocomplete
or Moxfield card search): an exact match is accepted automatically; otherwise
similar cards returned by that provider are offered in a selection popup, with
an option to skip the card filter. Switching providers revalidates the card.

| Key | Action |
| --- | --- |
| `Tab` | switch focus between filters and found decks |
| `j`/`k` or arrows | move between fields / found decks |
| `Enter` / `Space` | edit field / toggle source or force refetch (filters); open selected deck (results) |
| `Enter` / `s` | in card suggestion popup: select suggestion / skip card filter |
| `f` | open multi-select formats dropdown (`Space` toggle, `a` all, `c` clear, `Enter` apply) |
| `a` | cycle manual / collection-auto / random mode |
| `c` | in auto mode: switch source (collection / clipboard) |
| `s` / `x` | start search / cancel search |
| `R` | reset saved collection search state |
| `r` | rescan matches with the updated database |
| `PgUp`/`PgDn`, `Home`/`End` | page through found decks |
| `o` / `y` | open / copy selected deck URL |
| `1` / `2` / `3` | Matches / Search / Deck |
| `?` | help |
| `q` | quit |

Found decks are downloaded into the database as the search progresses; press
`Enter` on a found deck to open its detail screen (the same view as from
Matches), then `Esc` returns to the found-decks list.

### Random mode

`a` cycles the Search screen through **Manual -> Collection Auto -> Random**.
Random mode uses Moxfield and accepts the selected formats (all formats when
none are selected). Each pass fetches exactly five random search-result pages,
with each page using its own randomly chosen format, then immediately downloads
all decks from those pages and saves them to the DB. After the pass completes it
automatically starts the next batch with new random pages/formats and keeps
going until cancelled with `x`. Each page is up to 100 decks; Moxfield caps a
search slice at 10,000 results (100 pages). Already saved decks are skipped
unless force refetch is enabled.

### Deck screen

The deck summary shows how many Arena wildcards are needed to craft the cards
missing from your collection, split by rarity (`C` common, `U` uncommon,
`R` rare, `M` mythic); basic lands are excluded. Rarities are stored when decks
are downloaded, and decks saved before that are resolved lazily through the
Scryfall API and cached locally.

| Key | Action |
| --- | --- |
| `Enter` | open selected card info link (Scryfall) |
| `w` | load Arena wildcards for missing cards |
| `f` | cycle Arena check format (default Standard) |
| `a` | check Arena legality (not in arena / banned) |
| `m` | scan Matches for decks containing the selected card |
| `e` | export MTGA decklist to `mtga-deck-<id>.txt` |
| `j`/`k`, `PgUp`/`PgDn`, `Home`/`End` | navigate cards |
| `o` / `y` | open / copy deck URL |
| `Esc` / `Backspace` | back to previous screen (Matches or Search) |
| `?` | help |
| `q` | quit |

## API limits

- Moxfield: ~1 req/s, 10000 decks API limit (100 pages)
- Archidekt: 3000 decks per search
