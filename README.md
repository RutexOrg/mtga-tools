# archidekt & moxfield decks downloader.

My personal scripts to download decks from archidekt & moxfield.

1. cargo run --bin search -- "..." --limit ... --format ... --source ... ...
2. cargo run --bin matches -- list --min 0.8

# API Limits

## Moxfield: 
~1req / s, 10000 decks API limit

## Archidekt
3000 Decks per search


# Todo: 
1. config 
2. specify import extractor json file + config
3. fix 1/1 
6. endpoint for fetchign random decks
7. params to find in fetched decks by --name-- and by containing cards 
8. export local saved cards into sqlite and move comparison to it?
9. Add caching of data after  target/debug/search --limit 20000...
