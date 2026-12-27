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

The TUI uses one compact shell: a 1-line header (screen tabs, daemon mode,
DB/collection status), a 2-line footer (contextual key hints + one global
status badge), and inline progress that does not shift the layout. Paths and
the full shortcut list for the current screen/focus are available in `?` help.
Use `1` / `2` / `3` to switch between **Matches**, **Search**, and **Deck**,
`Tab` to move focus between panes, `Esc` to go back/close, and `?` for
contextual help. `q q` or `Ctrl+C` quits the TUI while the daemon keeps
running. Status badges use `READY`, `RUNNING`, `DONE`, `ERROR`, and `CANCELLED`.

### Matches screen

The filter form is a content-hugging inline flow of key/value tokens: min %,
min size, name, required cards, Arena check, show errors, sort, group, quick
filter, and format filter. Tokens stay left-aligned, wrap only when the current
row is full (two rows at 80×24), and highlight just the focused token. Scan
progress is shown inline in the form title and footer.

| Key | Action |
| --- | --- |
| `←→↑↓` / `j`/`k` | move between filter fields (when filters focused) or results |
| `Enter` | edit/toggle the focused filter, or open the selected deck |
| `Tab` | switch focus between filters and results |
| `/` | quick filter by name / id / format (no rescan; `Esc` clears) |
| `f` | filter by deck format (multi-select picker) |
| `m` / `z` / `n` / `c` | min owned % / min size / name / required cards (rescan) |
| `a` | toggle Arena legality check (rescan) |
| `e` | show/hide decks with Arena errors |
| `s` / `S` | cycle sort field / reverse sort direction |
| `g` | cycle group filter (All / Normal / Mana / Small / Issues) |
| `r` / `x` | scan / cancel scan |
| `PgUp`/`PgDn`, `Home`/`End` | page through results |
| `o` / `y` | open deck URL / copy URL (OSC 52) |

### Search screen

Search has one panel with color-coded mode tabs in its border: **Manual**
(cyan), **Collection** (green), and **Random** (violet). A visible `a switch`
button next to the tabs cycles the mode. Shared settings (Source, Formats,
Force refetch) are shown once as key-labelled inline tokens; only mode-specific
fields change. Manual fields fit on one compact row at 80×24, and Collection /
Random keep their buttons on one row too. Progress is a single inline line in
the panel, and results appear in the shared table below.

Each editable token shows its key and current state (`S` Source, `f` Formats,
`c` Card, `d` Deck, `L` Limit, `F` Force; Collection also shows `c` Input).

Card names are looked up through the selected provider's API (Archidekt card
autocomplete or Moxfield card search): an exact match is accepted automatically;
otherwise similar cards are offered in a picker popup, with an option to skip the
card filter. Switching providers revalidates the card.

| Key | Action |
| --- | --- |
| `Tab` | switch focus between filters/panel and results |
| `←→↑↓` / `j`/`k` | move between Manual fields (filters focused) or results |
| `Enter` | edit/toggle field; open selected deck in results; toggle Collection input; start Random batch |
| `S` / `f` / `F` | Manual: toggle Source / open formats picker / toggle Force refetch |
| `c` / `d` / `L` | Manual: edit Card / Deck / Limit directly |
| `Space` | in Manual: toggle Source or Force refetch on the focused field |
| `f` | open multi-select formats picker (`Space` toggle, `a` all, `c` clear, `Enter` apply, `Esc` cancel) |
| `a` | cycle mode: Manual -> Collection -> Random |
| `c` / `R` | in Collection: switch input (collection / clipboard) / reset saved collection progress |
| `F` | toggle Force refetch in Collection and Random |
| `s` / `x` | start search (or Random batch) / cancel job |
| `PgUp`/`PgDn`, `Home`/`End` | page through results |
| `o` / `y` | open / copy selected deck URL |

Picker popups use the same controls everywhere: arrows move, `Space` toggles
multi-select items, `Enter` applies/selects, `Esc` cancels, and `s` skips the
card filter when choosing a card suggestion.

Found decks are downloaded into the database as the search progresses; press
`Enter` on a found deck to open its detail screen (the same view as from
Matches), then `Esc` returns to the found-decks list.

### Random mode

`a` cycles the Search screen through **Manual -> Collection -> Random**.
Random mode uses Moxfield and accepts the selected formats (all formats when
none are selected). Each pass fetches exactly five random search-result pages,
with each page using its own randomly chosen format, then immediately downloads
all decks from those pages and saves them to the DB. After the pass completes it
automatically starts the next batch with new random pages/formats and keeps
going until cancelled with `x`. Each page is up to 100 decks; Moxfield caps a
search slice at 10,000 results (100 pages). Already saved decks are skipped
unless force refetch is enabled.

### Deck screen

The deck view shows a compact action strip above the card table, styled like
the Matches filter tokens: `w` wildcards, `a` Arena check, `f` format,
`e` export, `o` open, and `y` copy. Below it are the ownership percentage,
Arena wildcard needs split by rarity (`C` common, `U` uncommon, `R` rare,
`M` mythic; basic lands excluded), and a compact Arena legality line. The deck
title shows the provider link in place of the deck ID (open with `o`, copy with
`y`). Rarities are stored when decks are downloaded, and decks saved before
that are resolved lazily through the Scryfall API and cached locally.

| Key | Action |
| --- | --- |
| `↑↓` / `j`/`k`, `PgUp`/`PgDn`, `Home`/`End` | navigate cards |
| `Enter` | open selected card info link (Scryfall) |
| `w` | load Arena wildcards for missing cards |
| `a` | check Arena legality (not in arena / banned) |
| `f` | choose Arena check format (default Standard) |
| `m` | scan Matches for decks containing the selected card |
| `s` | search decks for the selected card |
| `e` | export MTGA decklist to `mtga-deck-<id>.txt` |
| `o` / `y` | open / copy deck URL |
| `Esc` / `Backspace` | back to previous screen (Matches or Search) |

## API limits

- Moxfield: ~1 req/s, 10000 decks API limit (100 pages)
- Archidekt: 3000 decks per search
