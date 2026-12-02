#!/usr/bin/env bash
# Real-client Subsonic smoke check: drives two real OpenSubsonic web clients with agent-browser against a koel
# backend and fails unless each one signs in, browses artists and an album, searches, plays a song with audio
# bytes streamed, and opens a playlist.
#
#   Feishin 1.17.0          signs in with username + API key, which it sends as token auth (u, t, s).
#   subsonic-player 65bd39f signs in with the OpenSubsonic apiKey parameter.
#
# Usage: scripts/subsonic-smoke/run.sh [BASE_URL]      (default http://127.0.0.1:8100, the legacy PHP app)
# Env:   SUBSONIC_USER (default admin@koel.dev), SUBSONIC_API_KEY (default: read from the legacy app),
#        SMOKE_OUT (default .amp/in/artifacts/subsonic-smoke), SUBSONIC_CLIENTS_DIR (default ~/.cache/subsonic-clients)
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(cd "$here/../.." && pwd)"
base_url="${1:-http://127.0.0.1:8100}"
base_url="${base_url%/}"
user="${SUBSONIC_USER:-admin@koel.dev}"
clients_dir="${SUBSONIC_CLIENTS_DIR:-$HOME/.cache/subsonic-clients}"
out="${SMOKE_OUT:-$repo_root/.amp/in/artifacts/subsonic-smoke}"
feishin_dir="$clients_dir/feishin-1.17.0"
player_dir="$clients_dir/subsonic-player-65bd39f"
feishin_port=9180
player_port=9181
playlist_name="Subsonic smoke check"

for dir in "$feishin_dir" "$player_dir"; do
  [[ -f "$dir/index.html" ]] || { echo "Missing client build $dir; run .agents/setup." >&2; exit 2; }
done

api_key="${SUBSONIC_API_KEY:-$(cd "$repo_root/../koel-legacy" && php artisan koel:subsonic:apikey "$user")}"
mkdir -p "$out"
rm -f "$out"/*.log "$out"/*.webm "$out"/*.png

failures=0
pass() { echo "  PASS $*"; }
fail() { echo "  FAIL $*"; failures=$((failures + 1)); }
check() { local name="$1"; shift; if "$@" >/dev/null 2>&1; then pass "$name"; else fail "$name"; fi; }

# The fixtures have no playlist, so make sure one with two known songs exists on the backend under test.
api() {
  local response
  response="$(curl -s "$base_url/rest/$1.view?u=$(jq -rn --arg v "$user" '$v|@uri')&p=$api_key&v=1.16.1&c=koel-smoke&f=json&$2")"
  if ! jq -e '.["subsonic-response"].status == "ok"' >/dev/null 2>&1 <<<"$response"; then
    echo "Seeding the playlist failed: $1 returned ${response:0:300}" >&2
    exit 1
  fi
  echo "$response"
}
playlist_id="$(api getPlaylists '' | jq -r --arg n "$playlist_name" '.["subsonic-response"].playlists.playlist[]? | select(.name == $n) | .id' | head -1)"
if [[ -z "$playlist_id" ]]; then
  song_ids="$(api search3 'query=&songCount=50&albumCount=0&artistCount=0' \
    | jq -r '[.["subsonic-response"].searchResult3.song[] | select(.title == "Lorem" or (.title == "Amet" and .suffix == "mp3")) | "songId=" + .id] | join("&")')"
  playlist_id="$(api createPlaylist "name=$(jq -rn --arg v "$playlist_name" '$v|@uri')&$song_ids" | jq -r '.["subsonic-response"].playlist.id')"
fi
echo "Backend $base_url, user $user, playlist $playlist_id"

# Serve each client with /rest proxied to the backend on the same origin: koel's Subsonic API sends no CORS headers.
cat > "$out/feishin-settings.js" <<JS
"use strict";
window.SERVER_URL = "http://127.0.0.1:$feishin_port";
window.SERVER_NAME = "koel";
window.SERVER_TYPE = "subsonic";
window.SERVER_LOCK = "true";
window.LEGACY_AUTHENTICATION = "false";
window.ANALYTICS_DISABLED = "true";
JS
pids=()
sessions=()
cleanup() {
  for session in "${sessions[@]}"; do AGENT_BROWSER_SESSION="$session" agent-browser close >/dev/null 2>&1 || true; done
  for pid in "${pids[@]}"; do kill "$pid" 2>/dev/null || true; done
  rm -f "$out/feishin-settings.js"
}
trap cleanup EXIT
node "$here/serve.mjs" --root "$feishin_dir" --port "$feishin_port" --backend "$base_url" --log "$out/feishin-requests.log" \
  --settings "$out/feishin-settings.js" &
pids+=($!)
node "$here/serve.mjs" --root "$player_dir" --port "$player_port" --backend "$base_url" --log "$out/subsonic-player-requests.log" \
  --fallback 200.html &
pids+=($!)
for port in "$feishin_port" "$player_port"; do
  for _ in $(seq 50); do curl -sf -o /dev/null "http://127.0.0.1:$port/" && break; sleep 0.1; done
done

ab() { agent-browser "$@"; }
# Runs a browser step the later checks depend on, retrying for up to 10 seconds while the page loads; when it
# still fails, saves a screenshot and the recording and stops.
act() {
  local output
  for _ in $(seq 20); do
    output="$(ab "$@" 2>&1)" && return
    sleep 0.5
  done
  local step="$*"
  echo "  FAIL step: ${step//$api_key/<api key>} -> ${output//$api_key/<api key>}"
  ab screenshot "$out/failure.png" >/dev/null 2>&1 || true
  ab record stop >/dev/null 2>&1 || true
  echo "Subsonic client smoke check FAILED against $base_url; see $out"
  exit 1
}
start_browser() {
  export AGENT_BROWSER_SESSION="subsonic-smoke-$1-$$"
  sessions+=("$AGENT_BROWSER_SESSION")
  ab set viewport 1280 800 >/dev/null
}
# Records each media element the page plays, so playback can be checked even when it is not in the DOM.
hook_media() {
  ab eval 'window.__media = []; const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () { window.__media.push(this); return play.apply(this, arguments); }; true' >/dev/null
}
# Waits until the page shows a link with exactly this text (lists load after the route changes).
link_shown() {
  ab wait --fn "[...document.querySelectorAll('a')].some((a) => a.textContent.trim() === $(jq -n --arg v "$1" '$v'))"
}
playing() { ab wait --fn 'window.__media.some((m) => !m.paused && m.currentTime > 0.5)' >/dev/null; }

# Asserts on a client's proxied requests: every one used the expected auth method, the named endpoints answered
# status ok, and a stream response delivered audio bytes.
check_log() {
  local log="$1" auth="$2"
  shift 2
  check "every request used $auth auth" jq -se --arg a "$auth" 'length > 0 and all(.auth == $a)' "$log"
  for endpoint in "$@"; do
    check "$endpoint answered status ok" jq -se --arg e "$endpoint" 'any(.endpoint == $e and .subsonic == "ok")' "$log"
  done
  check "stream delivered audio bytes" jq -se \
    'any(.endpoint == "stream" and (.status == 200 or .status == 206) and (.type // "" | startswith("audio/")) and .bytes >= 10000)' "$log"
  local failed
  failed="$(jq -sr '[.[] | select(.subsonic == "failed") | "\(.endpoint) (error \(.error))"] | unique | join(", ")' "$log")"
  [[ -z "$failed" ]] || echo "  note: Subsonic errors the client saw and worked past: $failed"
}

echo "Feishin 1.17.0 (username + API key, token auth)"
start_browser feishin
act open "http://127.0.0.1:$feishin_port/"
act record start "$out/feishin.webm" --cursor
act wait --text Username
act find role textbox fill "$user" --name Username
act find role textbox fill "$api_key" --name Password
act find role button click --name Login
check "signs in" ab wait --text "My Library"
# A fresh browser shows Feishin's release notes in a modal once the app has loaded.
for _ in $(seq 10); do ab find role button click --name Dismiss >/dev/null 2>&1 && break; sleep 0.5; done
act wait --fn '!document.querySelector(".mantine-Modal-overlay")'
hook_media
act find role link click --name Artists --exact
check "opens artists" link_shown Koel
act find role link click --name Koel --exact
check "opens artist Koel" link_shown "Koel Testing Vol. 1"
act find role link click --name "Koel Testing Vol. 1" --exact
check "opens album" ab wait --url '**/library/albums/*'
act find first '.fs-play-button-module-wide-text-button' click
check "plays a song" playing
act screenshot "$out/feishin-playing.png"
# The sidebar search box opens a command palette whose input takes focus.
act find placeholder Search click
act wait 500
act keyboard type Lorem
act wait --text "Search for Lorem"
act press Enter
act wait --url '**/search/**'
check "searches" ab wait --text Cuckoo
act find role link click --name "$playlist_name"
check "opens playlist" ab wait --url "**/playlists/$playlist_id/**"
check "playlist lists its songs" ab wait --text Lorem
act screenshot "$out/feishin-playlist.png"
act wait 1500
act record stop
check_log "$out/feishin-requests.log" token ping getArtists getArtist getAlbum search3 getPlaylists getPlaylist
act close

echo "subsonic-player 65bd39f (apiKey auth)"
start_browser player
act open "http://127.0.0.1:$player_port/login"
act record start "$out/subsonic-player.webm" --cursor
act find text "API key" click --exact
act find role textbox fill "http://127.0.0.1:$player_port" --name Server
act find role textbox fill "$api_key" --name "API key"
act find role button click --name Login
check "signs in" ab wait --text Discover
hook_media
act find role link click --name Artists --exact
check "opens artists" ab wait --url '**/artists'
act find role link click --name "Go to artist Koel"
check "opens artist Koel" ab wait --url '**/artist/*'
act find role link click --name "Go to album Koel Testing Vol. 1"
check "opens album" ab wait --url '**/album/*'
act find role button click --name "Play tracks"
check "plays a song" playing
act screenshot "$out/subsonic-player-playing.png"
act find role textbox fill Lorem --name Query
act find role link click --name "View all"
act wait --url '**/search/**'
check "searches" ab wait --text Cuckoo
act find role link click --name "$playlist_name"
check "opens playlist" ab wait --url "**/playlist/$playlist_id"
check "playlist lists its songs" ab wait --text Lorem
act screenshot "$out/subsonic-player-playlist.png"
act wait 1500
act record stop
check_log "$out/subsonic-player-requests.log" apiKey ping getArtists getArtist getAlbum search3 getPlaylists getPlaylist

echo "Clips, screenshots and request logs: $out"
if ((failures)); then
  echo "Subsonic client smoke check FAILED ($failures failed) against $base_url"
  exit 1
fi
echo "Subsonic client smoke check passed against $base_url"
