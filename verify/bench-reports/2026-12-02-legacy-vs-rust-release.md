# Legacy PHP against the Rust release build, 2 December 2026

> Superseded by [2026-12-02-same-conditions.md](2026-12-02-same-conditions.md): this run timed the dev PHP server (no OPcache, debug mode) against a release Rust build, so it overstates Rust's lead.

Run on master at aeb52cdae with `verify/bench.py --target legacy=http://127.0.0.1:8100 --rust-release`, on a 2-CPU, 3 GB orb with the Creative Commons library seeded (`scripts/cc-library/seed.py`). Legacy is `php artisan serve` with 4 workers, sync queues, the file cache and TNTSearch; Rust is the release binary in front of that same PHP. Both read the shared MariaDB `koel` database. The numbers compare the two backends on this machine; they are not production figures.

## Findings

- **Rust serves 15 of the 24 cases.** On those it answers in 0.7 to 8.7 ms at the median, where PHP takes 24 to 86 ms. It handles 3.4x to 11.8x more requests per second, or 41x for the Subsonic `ping`. The largest gains are library lists and records: albums (11.4x), album (11.8x), artists (11.2x), songs by title (10.8x) and song (10.5x). Much of PHP's cost here is Laravel booting for every request, about 20 to 25 ms even for `ping`.
- **Streaming a whole file is slower in Rust** (fixed in 231cbde0c, see the same-conditions report). A 5 MB file takes 148 ms at the median against PHP's 36 ms, and throughput is 0.38x (about 95 MB/s against 250 MB/s). Ranged requests are faster in Rust (4.1x and 3.8x req/s), so the cost grows with file size. The likely cause is `file_body` in `rust/src/services/streamer/local.rs`. It reads the file in 16 KiB chunks (`CHUNK_SIZE`, copied from Symfony's `BinaryFileResponse`), and each chunk is a `tokio::fs` read that runs on the blocking thread pool into a newly allocated `Vec`. That is about 310 round trips for 5 MB. The per-chunk cost works out to about 0.46 ms, which also predicts the 256 KiB range timings (9 to 14 ms). Larger chunks, such as 256 KiB to 1 MiB, or `tokio_util::io::ReaderStream` with a big buffer, should close the gap without changing the response. This is not yet verified by rerunning with that change.
- **Nine cases still pass through to PHP:** overview, the three searches, and every Subsonic endpoint except `ping` (including `stream`). These run at 0.89x to 1.01x PHP's throughput, with medians within about 10%. The extra hop through Rust's proxy costs a few milliseconds and adds no other overhead.

Library: 705 songs, 115 albums, 123 artists. 30 sequential requests for latency (p50, p95 in ms), then 4 clients for 5 s for throughput (requests per second). Targets: legacy (http://127.0.0.1:8100), rust-release (http://127.0.0.1:8201). "Served by" is who answered on rust-release: Rust itself, or PHP behind Rust's proxy. The last column divides rust-release's throughput and median by legacy's (above 1x req/s and below 1x p50 is faster).

### Served by Rust

| Case | Served by | legacy p50 | legacy p95 | legacy req/s | rust-release p50 | rust-release p95 | rust-release req/s | rust-release vs legacy |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| library/initial data | rust | 43.3 | 50.2 | 44.1 | 7.6 | 9.3 | 244.1 | 5.54x req/s, 0.18x p50 |
| library/songs by title | rust | 63.9 | 82.3 | 30.0 | 7.4 | 8.8 | 324.6 | 10.82x req/s, 0.12x p50 |
| library/songs page 5 | rust | 57.2 | 79.1 | 29.8 | 8.2 | 10.2 | 273.8 | 9.19x req/s, 0.14x p50 |
| library/albums | rust | 85.5 | 106.2 | 26.5 | 8.7 | 11.7 | 302.5 | 11.42x req/s, 0.10x p50 |
| library/artists | rust | 63.2 | 82.5 | 33.3 | 4.6 | 5.0 | 371.7 | 11.16x req/s, 0.07x p50 |
| library/album | rust | 32.3 | 37.3 | 60.1 | 2.8 | 3.2 | 706.0 | 11.75x req/s, 0.09x p50 |
| library/album songs | rust | 41.1 | 48.1 | 44.6 | 5.4 | 6.2 | 398.3 | 8.93x req/s, 0.13x p50 |
| library/artist albums | rust | 31.8 | 38.0 | 59.2 | 3.5 | 4.0 | 548.7 | 9.27x req/s, 0.11x p50 |
| library/genres | rust | 28.5 | 35.2 | 78.7 | 6.6 | 6.9 | 267.3 | 3.40x req/s, 0.23x p50 |
| library/genre songs | rust | 35.1 | 41.8 | 57.9 | 6.1 | 7.6 | 376.0 | 6.49x req/s, 0.17x p50 |
| library/song | rust | 46.5 | 56.1 | 49.8 | 3.6 | 7.7 | 524.7 | 10.54x req/s, 0.08x p50 |
| streaming/whole file | rust | 36.1 | 44.3 | 49.7 | 148.1 | 166.7 | 18.9 | 0.38x req/s, 4.10x p50 |
| streaming/first 256 KiB | rust | 35.4 | 40.9 | 55.2 | 8.8 | 13.4 | 227.3 | 4.12x req/s, 0.25x p50 |
| streaming/seek mid file | rust | 35.2 | 41.3 | 55.1 | 13.7 | 15.8 | 207.8 | 3.77x req/s, 0.39x p50 |
| subsonic/ping | rust | 24.6 | 37.0 | 80.4 | 0.7 | 0.8 | 3344.4 | 41.60x req/s, 0.03x p50 |

### Passed through to PHP

| Case | Served by | legacy p50 | legacy p95 | legacy req/s | rust-release p50 | rust-release p95 | rust-release req/s | rust-release vs legacy |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |
| library/overview | php | 103.3 | 123.0 | 18.8 | 111.5 | 164.7 | 16.8 | 0.89x req/s, 1.08x p50 |
| search/excerpt artist name | php | 47.8 | 60.6 | 42.4 | 46.4 | 61.2 | 39.7 | 0.94x req/s, 0.97x p50 |
| search/excerpt common word | php | 40.0 | 56.2 | 46.7 | 39.7 | 45.7 | 47.2 | 1.01x req/s, 0.99x p50 |
| search/songs | php | 33.5 | 44.5 | 56.2 | 34.2 | 41.6 | 51.0 | 0.91x req/s, 1.02x p50 |
| subsonic/getArtists | php | 34.8 | 38.1 | 57.7 | 33.1 | 36.7 | 52.9 | 0.92x req/s, 0.95x p50 |
| subsonic/getAlbumList2 | php | 43.2 | 54.3 | 44.5 | 43.7 | 54.8 | 42.8 | 0.96x req/s, 1.01x p50 |
| subsonic/getAlbum | php | 40.8 | 71.0 | 46.3 | 46.1 | 57.7 | 43.0 | 0.93x req/s, 1.13x p50 |
| subsonic/search3 | php | 44.2 | 50.1 | 44.5 | 49.0 | 63.4 | 40.1 | 0.90x req/s, 1.11x p50 |
| subsonic/stream | php | 40.5 | 63.9 | 42.3 | 42.3 | 53.4 | 37.9 | 0.90x req/s, 1.04x p50 |
