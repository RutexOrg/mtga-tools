# archidekt & moxfield decks downloader.

My personal scripts to download decks from archidekt & moxfield.

1. cargo run --bin search -- "..." --limit ... --format ... --source ... ...
2. cargo run --bin matches -- list --min 0.8

# API Limits

## Moxfield: 
~1 req/s, 10000 decks API limit (100 pages)

## Archidekt
3000 Decks per search


# Todo: 
1. config 
2. specify import extractor json file + config
3. fix 1/1 
6. endpoint for fetchign random decks? / simulate 
7. export local saved cards into sqlite and move comparison to it?
8. Ingame hand and current stack reader? / universal scanner framework with initially unknown data? match to the version of the game, single pass + save?

