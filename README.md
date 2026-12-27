# mtga-tools

A collection of tools to simplify searching, selecting, and working with decks in MTGA.

# How it works
In its current version, the tool is a TUI application whose functionality boils down to: a) scraping decks from deck providers; b) finding the best available decks among those downloaded against the cards you own. No any API keys needed.

The tool lets you download decks from cloud providers (Moxfield, Archidekt) into a local database according to specified criteria - manually or randomly, and then search those decks to find the best deck.

Intended to use with https://github.com/RutexOrg/mtg-collection-extractor for collection extraction.


# Screenshots (click to open):

### Main screen
<img width="1280" height="640" alt="landfall" src="https://github.com/user-attachments/assets/3fb4298d-4a2e-4c2a-8570-14eb42f1c851" />

### Scrapping / searching screen
<img width="1280" height="640" alt="2" src="https://github.com/user-attachments/assets/036b3814-3625-4f97-89f1-b8190d37bfba" />

### Deck info screen
<img width="1280" height="640" alt="3" src="https://github.com/user-attachments/assets/ac6127cd-ef4c-4678-a977-0bcd619a1307" />


# Perfomance
Tested on a database with 2.069.483 decks with 9k collection size. Eats around 1.5GB for matchings and can take some time - couple of mins (on my System). 

Do not reduce ``min percentrage`` for too low values with big databases - since this is a direct switch which filters lot of results out and speed up the things. 

# State
Some small things are WIP and in my TODO and no guarantees for a backwards compability for now. Some other features may come.

