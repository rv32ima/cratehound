<p align="center">
  <img src="assets/logo.svg" alt="cratehound logo" width="128" />
</p>

# cratehound

Rate-limit-safe Rust daemon + embedded Preact/Vite/TS web UI bridging **Lidarr**, **slskd (Soulseek)**, and **Tidal (`tiddl`)**.

## Why

- **No Soulseek bans**: single-flight search queue, persisted cooldown + random jitter, rolling hourly/daily caps stored in SQLite (survives restarts), and automatic circuit breaker on slskd errors or disconnects.
- **Proper local indexing**: syncs wanted albums + tracklists from Lidarr into SQLite with per-album exponential backoff (1d -> 3d -> 7d -> 14d -> 30d) instead of blindly re-searching unfindable albums.
- **Tidal (`tiddl`) waterfall**: optionally searches Tidal first and downloads lossless FLAC via `tiddl` before ever touching Soulseek, keeping search volume low.
- **Cached candidates**: inspect scored candidates and manually grab any peer/folder (or paste a Tidal album URL) from the web UI without burning another search.
- **Async download & import tracking**: polls slskd transfers and Lidarr `DownloadedAlbumsScan` commands asynchronously; denylists stalled/failed directories automatically.
- **Prometheus metrics**: exposes operational metrics (album states, search/download totals, rate-limit budgets, circuit breakers, sync status, transcode checks, HTTP requests) at `GET /metrics` in Prometheus text format.

## Development

```bash
nix develop
# build frontend
(cd ui && npm install && npm run build)
# run backend tests
cargo test
# run daemon
cargo run -- --config config.toml
```
