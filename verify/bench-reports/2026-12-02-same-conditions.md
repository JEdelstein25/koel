# Legacy PHP against Rust under the same conditions, 2 December 2026

Run on master at 231cbde0c with `verify/bench.py --fair --workers 8 --concurrency 8`, with the Creative Commons library seeded (`scripts/cc-library/seed.py`). This supersedes `2026-12-02-legacy-vs-rust-release.md`. That earlier run timed the dev PHP server, which had no OPcache and ran in debug mode, against a release build of Rust, which flattered Rust.

Both servers ran on the same 8-CPU machine, one after the other for each case, never at the same time. They used the same `koel` database and the same client settings, and each had 8 workers. PHP ran as production would run it: OPcache on, config, route and event caches built, `APP_ENV=production`, `APP_DEBUG=false`, and 8 `php -S` worker processes. Rust was the release binary with the same settings and 8 tokio worker threads, proxying what it doesn't serve to that PHP. The exact commands are under "How it was run" below. PHP's built-in server closes the connection after each response, while Rust keeps it open; that is how each server works, and the client reconnects to PHP on loopback for each request.

## Findings

- **On the 15 cases Rust serves, it is faster on every one.** Medians are 0.7 to 12.5 ms against PHP's 16 to 56 ms (2 to 25 times lower). Throughput is 1.8 to 7.2 times PHP's for library and streaming requests, and 11 times for Subsonic `ping`. The biggest gains are albums (7.2x req/s, 56 to 5.2 ms), artists (6.7x), album (6.3x), songs by title and song (5.9x each), and album songs (5.1x). The smallest are genres (1.8x, 16 to 7.7 ms) and initial data (2.5x, 47 to 12.5 ms), where PHP is already fast or Rust runs several queries.
- **With a production setup, PHP is much faster than in the first comparison:** about 4 to 5 times the throughput of the dev server. So Rust's lead is smaller than that run showed, but it is still large.
- **Streaming a whole song is fixed.** Under these same conditions, the old code took 148 ms for a 5 MB song (14 req/s). The new code takes 11 to 12 ms, against PHP's 28 to 33 ms, at about PHP's throughput (about 1 GB/s each, which is probably the Python client's limit on reading bodies). The old code read 16 KiB pieces with `read_to_end` into an empty buffer, which starts with tiny reads and grows. Each of those reads was a separate trip to tokio's blocking pool. Buffers sized up front gave most of the gain, and 256 KiB pieces the rest (see the table below). The response is unchanged: the playback parity corpus passes 253 of 253 in Community and 259 of 259 with Plus, as do the Rust streaming tests.
- **Nine cases still pass through to PHP:** overview, the three searches, and every Subsonic endpoint except `ping`, including `stream`. They run at 0.93 to 1.00 times PHP's throughput with similar medians, so the proxy hop costs about 5%.
- **Memory after the run:** PHP's 8 workers held 706 MB and Rust 560 MB.

## Streaming chunk size, same conditions

The 5 MB song and 256 KiB ranges, with the temporary switches this experiment added to `rust/src/services/streamer/local.rs` (removed before landing). The PHP column is the PHP run that went with each variant.

| Variant | whole file: Rust p50 / p95 / req/s | whole file: PHP p50 / req/s | 256 KiB range: Rust p50 / req/s | 256 KiB range: PHP p50 / req/s |
| --- | --- | --- | --- | --- |
| before: 16 KiB, buffer grown from empty | 148.4 / 166.1 ms / 14.2 | 28.4 ms / 225.0 | 12.9 ms / 265.6 | 25.8 ms / 252.4 |
| 16 KiB, buffer sized up front | 20.4 / 25.7 ms / 126.0 | 30.8 ms / 229.5 | 5.9 ms / 906.6 | 25.8 ms / 255.3 |
| **256 KiB, sized up front (landed)** | 12.4 / 13.9 ms / 201.8 | 32.9 ms / 226.8 | 5.2 ms / 1067.6 | 26.6 ms / 246.7 |
| 1 MiB, sized up front | 14.3 / 22.7 ms / 220.5 | 30.9 ms / 217.2 | 4.8 ms / 1083.2 | 29.8 ms / 242.7 |

256 KiB had the lowest whole-file median, with 1 MiB within noise, and it holds a quarter as much memory per open stream.

Library: 705 songs, 115 albums, 123 artists. 30 sequential requests for latency (p50, p95 in ms), then 8 clients for 5 s for throughput (requests per second). Targets: php (http://127.0.0.1:8101), rust (http://127.0.0.1:8201). "Served by" is who answered on rust: Rust itself, or PHP behind Rust's proxy. The last column divides rust's throughput and median by php's (above 1x req/s and below 1x p50 is faster).

### How it was run

- Machine: 8 × Intel(R) Xeon(R) Processor @ 2.60GHz, 15.6 GB memory, Linux 6.1.189+; 8.4.28 (PHP), rustc 1.100.1 (20ddd0171 2026-11-25). Both servers, MariaDB and the client ran on this one machine, with no CPU or memory limits on either server.
- Each case is sent to PHP, then to Rust, never to both at once, with the same client settings and the same `koel` database.
- php: `php -d opcache.enable_cli=1 -d opcache.memory_consumption=256 -d opcache.validate_timestamps=0 -d realpath_cache_ttl=600 -S 127.0.0.1:8101 /home/user/workspace/koel-legacy/server.php (cwd koel-legacy/public)` with APP_ENV=production, APP_DEBUG=false, PHP_CLI_SERVER_WORKERS=8; caches: config:cache, route:cache, event:cache.
- rust: `rust/target/release/koel serve` with APP_ENV=production, APP_DEBUG=false, TOKIO_WORKER_THREADS=8; proxies to: php (8101).
- Resident memory after the run (process and children): php 705.6 MB, rust 559.9 MB.

### Served by Rust

| Case | Served by | php p50 | php p95 | php req/s | rust p50 | rust p95 | rust req/s | rust vs php |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| library/initial data | rust | 46.5 | 51.9 | 185.3 | 12.5 | 13.7 | 459.3 | 2.48x req/s, 0.27x p50 |
| library/songs by title | rust | 45.5 | 49.2 | 167.9 | 6.6 | 8.1 | 990.7 | 5.90x req/s, 0.15x p50 |
| library/songs page 5 | rust | 47.0 | 51.9 | 164.8 | 10.2 | 15.1 | 778.8 | 4.73x req/s, 0.22x p50 |
| library/albums | rust | 56.1 | 67.8 | 148.1 | 5.2 | 5.9 | 1061.3 | 7.17x req/s, 0.09x p50 |
| library/artists | rust | 49.0 | 61.1 | 159.9 | 5.4 | 6.1 | 1063.1 | 6.65x req/s, 0.11x p50 |
| library/album | rust | 24.3 | 28.4 | 299.5 | 2.8 | 3.4 | 1874.3 | 6.26x req/s, 0.12x p50 |
| library/album songs | rust | 38.5 | 44.8 | 197.5 | 5.1 | 5.9 | 1014.1 | 5.13x req/s, 0.13x p50 |
| library/artist albums | rust | 21.5 | 24.1 | 321.2 | 3.5 | 3.8 | 1457.9 | 4.54x req/s, 0.16x p50 |
| library/genres | rust | 16.4 | 17.9 | 417.5 | 7.7 | 8.6 | 740.8 | 1.77x req/s, 0.47x p50 |
| library/genre songs | rust | 29.8 | 45.7 | 268.7 | 7.9 | 10.2 | 882.9 | 3.29x req/s, 0.27x p50 |
| library/song | rust | 33.1 | 37.1 | 238.7 | 3.5 | 4.1 | 1408.8 | 5.90x req/s, 0.11x p50 |
| streaming/whole file | rust | 32.8 | 39.1 | 202.7 | 11.4 | 19.0 | 213.8 | 1.05x req/s, 0.35x p50 |
| streaming/first 256 KiB | rust | 31.2 | 41.7 | 228.9 | 6.2 | 12.5 | 954.1 | 4.17x req/s, 0.20x p50 |
| streaming/seek mid file | rust | 30.3 | 32.4 | 229.9 | 7.8 | 8.8 | 993.0 | 4.32x req/s, 0.26x p50 |
| subsonic/ping | rust | 16.7 | 19.0 | 420.0 | 0.7 | 0.8 | 4613.7 | 10.98x req/s, 0.04x p50 |

### Passed through to PHP

| Case | Served by | php p50 | php p95 | php req/s | rust p50 | rust p95 | rust req/s | rust vs php |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| library/overview | php | 114.0 | 125.2 | 72.3 | 113.7 | 120.8 | 67.9 | 0.94x req/s, 1.00x p50 |
| search/excerpt artist name | php | 40.0 | 45.6 | 187.0 | 42.8 | 49.5 | 174.8 | 0.93x req/s, 1.07x p50 |
| search/excerpt common word | php | 38.2 | 48.3 | 217.4 | 38.4 | 53.2 | 207.3 | 0.95x req/s, 1.01x p50 |
| search/songs | php | 34.7 | 41.9 | 261.3 | 27.0 | 30.2 | 261.0 | 1.00x req/s, 0.78x p50 |
| subsonic/getArtists | php | 30.3 | 44.2 | 261.5 | 29.0 | 35.7 | 254.6 | 0.97x req/s, 0.96x p50 |
| subsonic/getAlbumList2 | php | 40.1 | 54.0 | 197.9 | 47.0 | 56.2 | 196.3 | 0.99x req/s, 1.17x p50 |
| subsonic/getAlbum | php | 35.9 | 41.4 | 219.8 | 38.4 | 41.6 | 208.4 | 0.95x req/s, 1.07x p50 |
| subsonic/search3 | php | 43.2 | 66.9 | 192.2 | 45.2 | 52.7 | 188.3 | 0.98x req/s, 1.05x p50 |
| subsonic/stream | php | 38.4 | 49.8 | 190.7 | 37.6 | 48.2 | 178.0 | 0.93x req/s, 0.98x p50 |
