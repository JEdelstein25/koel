---
description: Instant full-text search over your music collection — songs, albums, and artists, with no extra service to configure.
---

# Instant Search

Koel provides an instant search feature that performs full-text searches against your music collection
and returns the most relevant results as you type.

<video controls playsinline poster="../assets/videos/search-poster.webp">
  <source src="../assets/videos/search.mp4" type="video/mp4"/>
  <source src="../assets/videos/search.webm" type="video/webm"/>
</video>

## Configuration

None — search runs against your database, so it works out of the box with any database engine Koel
supports. There is no separate search service to install or configure.

## Update the Search Index

You normally don't need to: Koel keeps the search index up to date automatically whenever you add,
update, or delete songs, albums, or artists. After importing a library or restoring a database, you
can backfill the index once with:

```bash
./koel koel:search:import
```

## Usage

To use the instant search, simply start typing in the search box at the top left of the screen or press <kbd>F</kbd>.
You'll see the results appear as you type.
