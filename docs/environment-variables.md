---
description: Comprehensive reference of all Koel .env variables for storage, scanning, streaming, integrations, SSO, and more.
---

# Environment Variables

This page documents the environment variables specific to Koel. These variables are typically set in the `.env` file
at the root of your Koel installation.

:::info Framework Variables
Koel's backend is a [Laravel Rust](https://laravel.com/docs) application, which has its own set of environment
variables that behave exactly as the framework documents them — for example `APP_ENV`, `APP_DEBUG`, `APP_KEY`,
`APP_PREVIOUS_KEYS`, `SESSION_*`, `FILESYSTEM_DISK`, the read/write-splitting knobs (`DB_MAX_CONNECTIONS`,
`DB_READ_HOSTS`, `DB_WRITE_URL`, `DB_STICKY`), the queue internals (`DB_QUEUE_*`, `REDIS_QUEUE*`, `CACHE_PREFIX`,
`DB_CACHE_*`), and the mail queue (`MAIL_QUEUE*`). These are not documented here. The variables below are the ones
Koel reads or gives its own meaning.
:::

## Application

| Variable | Description | Default |
|---|---|---|
| `APP_NAME` | The application name. The backend's own name is fixed to Koel, but the variable is still read for the prefix of the cache the two backends share while they run side by side. | `Koel` |
| `APP_URL` | The address people use to reach Koel, e.g. `https://music.example.com`. Links in emails, such as password resets and invitations, point here, so make sure it is correct. | `http://localhost` |
| `APP_BASE_PATH` | The directory the backend treats as its base: where `.env` is read and written, and where the `public` directory is resolved from for local image storage. | the working directory |
| `TRUSTED_HOSTS` | A comma-separated list of hostnames allowed to access Koel. Requests for any other hostname are rejected. Prefix a hostname with `*.` to allow any of its subdomains. Leave empty to allow any hostname. Example: `localhost,192.168.0.1,yourdomain.com,*.yourdomain.com` | _(empty)_ |
| `TRUSTED_PROXIES` | A comma-separated list of IP addresses or ranges of the reverse proxies in front of Koel. Koel trusts `X-Forwarded-*` headers only from these. Set it if your proxy is on a public IP, such as Cloudflare. | `PRIVATE_SUBNETS` |
| `FORCE_HTTPS` | Force Koel to use HTTPS URLs. Set to `true` if automatic detection fails. | `false` |
| `KOEL_DEMO` | Whether Koel runs as the public demo: a fresh, restricted account per visitor and a read-only interface. | `false` |
| `AUDITING_ENABLED` | Whether model writes made during a request are recorded in the audit log. | `true` |
| `CDN_URL` | A CDN URL mapped to Koel's home URL, used to serve media files. No trailing slash. | _(empty)_ |
| `ASSET_URL` | Where Koel's static assets are served from when there is no CDN — set it when the assets live on another host, such as an object store or a separate web server. No trailing slash. | _(empty)_ |

## Database

| Variable | Description | Default |
|---|---|---|
| `DB_CONNECTION` | The default database connection: `mysql` (MySQL/MariaDB), `mariadb`, `pgsql` (PostgreSQL), `sqlite` (the `database/database.sqlite` file) or `sqlite-persistent` (the `database/koel.sqlite` file). Microsoft SQL Server is not supported. | `mysql` |
| `DB_HOST` | The database host. | `127.0.0.1` |
| `DB_PORT` | The database port. | `3306` |
| `DB_DATABASE` | The database name, or the path of the SQLite file. | `koel` |
| `DB_USERNAME` | The database user. | _(empty)_ |
| `DB_PASSWORD` | The database password. | _(empty)_ |
| `DB_CHARSET` | The MySQL connection charset. | `utf8mb4` |
| `DB_COLLATION` | The MySQL connection collation. | `utf8mb4_unicode_ci` |
| `DB_SOCKET` | A Unix socket to connect to MySQL through, instead of `DB_HOST` and `DB_PORT`. | _(empty)_ |
| `DATABASE_URL` | A database URL, such as `mysql://user:password@host/database`, which replaces the `DB_*` values of the default connection. Some providers (e.g. Heroku) provide one. | _(empty)_ |
| `DB_URL` | Rust only. The same as `DATABASE_URL`, but it takes precedence when both are set. | _(empty)_ |
| `MYSQL_ATTR_SSL_CA` | The absolute path to the root CA bundle to connect to MySQL over TLS with. | _(empty)_ |

## Cache and Redis

| Variable | Description | Default |
|---|---|---|
| `CACHE_DRIVER` | The cache store. `file` and `memcached` use the database's `cache` tables, `apc` and `array` an in-process store, `redis` the Redis server, `database` the database's `cache` tables under their own name. Values are not shared with another Koel backend. | `file` |
| `CACHE_STORE` | Laravel's newer name for `CACHE_DRIVER`. When both are set, `CACHE_DRIVER` wins. | _(empty)_ |
| `REDIS_PREFIX` | The prefix Redis keys get. Set it when several Koel installs share one Redis server. | derived from `APP_NAME` |
| `REDIS_URL` | A Redis URL, which replaces the separate `REDIS_*` values. | _(empty)_ |
| `REDIS_HOST` | The Redis server host. | `127.0.0.1` |
| `REDIS_PORT` | The Redis server port. | `6379` |
| `REDIS_USERNAME` | The Redis username, when the server authenticates. | _(empty)_ |
| `REDIS_PASSWORD` | The Redis password, when the server authenticates. | _(empty)_ |
| `REDIS_DB` | The Redis database the default connection uses. | `0` |
| `REDIS_CACHE_DB` | The Redis database the cache connection uses. | `1` |

## Queue and Scheduler

| Variable | Description | Default |
|---|---|---|
| `QUEUE_CONNECTION` | The queue connection: `sync` (run jobs inline — the default), `database` (the `jobs` table), `redis` or `sqs`. `beanstalkd` has no driver: a job sent to it fails with a message that says so. With anything but `sync`, keep `koel queue:work` running (for example under systemd or Supervisor); every job joins the `koel-rust` queue, so a worker started for it also covers `koel-rust-<name>` queues such as the audio analysis one. | `sync` |
| `SQS_QUEUE` | The SQS queue name. Create the `koel-rust` queue (with `SQS_SUFFIX`, if set) next to it. | `default` |
| `SQS_PREFIX` | The SQS queue URL prefix, such as `https://sqs.us-east-1.amazonaws.com/your-account-id`. | _(empty)_ |
| `SQS_SUFFIX` | The SQS queue URL suffix, such as `.fifo`. | _(empty)_ |

SQS authentication uses the same `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN` as S3 storage.

### The scheduler

Koel's daily tasks (scanning, pruning, podcast sync and the cleanups) run from the schedule, which is always on. A
cron entry must call the binary's `schedule:run` every minute; `koel:init` and
[`koel:scheduler:install`](cli-commands#koel-scheduler-install) write it for you:

```cron
* * * * * cd /path/to/koel && /path/to/koel schedule:run >> /dev/null 2>&1
```

The variable that used to turn the scheduler on and off is gone — it is on whenever the cron entry calls the binary.
If your crontab still runs `php artisan schedule:run` from an older, PHP-based install, replace that line: the
installer counts it as already installed and will not add its own.

## Storage

| Variable | Description | Default |
|---|---|---|
| `STORAGE_DRIVER` | The storage driver for your media files. Valid values: `local`, `sftp`, `s3` (Koel Plus), `dropbox` (Koel Plus), `webdav` (Koel Plus). See [Cloud Storage Support](plus/cloud-storage-support). | `local` |
| `MEDIA_PATH` | The absolute path to your media directory. Required when using `STORAGE_DRIVER=local`. Can also be changed via the web interface. | _(empty)_ |
| `ARTIFACTS_PATH` | The absolute path to store Koel artifacts (transcoded files, podcast episodes, temporary downloads, etc.). If empty, uses the system's temporary directory. | _(empty)_ |

### S3 / S3-Compatible

Required when `STORAGE_DRIVER=s3`. Remember to set your CORS policy to allow access from Koel's domain.

| Variable | Description | Default |
|---|---|---|
| `AWS_ACCESS_KEY_ID` | Your AWS (or S3-compatible service) access key ID. Leave it and `AWS_SECRET_ACCESS_KEY` empty to reach the bucket with the AWS SDK's default credential chain (profiles, web identity, container and instance roles). | _(empty)_ |
| `AWS_SECRET_ACCESS_KEY` | Your AWS secret access key. | _(empty)_ |
| `AWS_SESSION_TOKEN` | An optional temporary session token, when the keys come from one. | _(empty)_ |
| `AWS_REGION` | The region of your bucket. Set to `auto` for Cloudflare R2. Note that Koel reads `AWS_REGION`, not Laravel Rust's `AWS_DEFAULT_REGION`. | `us-east-1` |
| `AWS_ENDPOINT` | The endpoint URL for S3-compatible services. | _(empty)_ |
| `AWS_BUCKET` | The name of your S3 bucket. | _(empty)_ |
| `AWS_USE_PATH_STYLE_ENDPOINT` | Set to `true` for services that address buckets as path-style URLs (e.g. MinIO). | `false` |
| `AWS_URL` | The bucket's public URL, when it is served from a CDN or another domain. | _(empty)_ |
| `PRESIGNED_UPLOAD_MAX_SIZE` | The largest file in MB that can be uploaded. Files go straight to the bucket without passing through Koel's server. | `2048` |

### Dropbox

Required when `STORAGE_DRIVER=dropbox`. Run `koel:storage:dropbox` and follow its instructions to set all
Dropbox-related variables.

| Variable | Description | Default |
|---|---|---|
| `DROPBOX_APP_KEY` | Your Dropbox app key. | _(empty)_ |
| `DROPBOX_APP_SECRET` | Your Dropbox app secret. | _(empty)_ |
| `DROPBOX_REFRESH_TOKEN` | Your Dropbox refresh token. | _(empty)_ |

### SFTP

Required when `STORAGE_DRIVER=sftp`.

| Variable | Description | Default |
|---|---|---|
| `SFTP_HOST` | The SFTP server hostname. | _(empty)_ |
| `SFTP_PORT` | The SFTP server port. | `22` |
| `SFTP_ROOT` | The absolute path on the SFTP server to store media files. | _(empty: the login directory)_ |
| `SFTP_USERNAME` | The SFTP username. | _(empty)_ |
| `SFTP_PASSWORD` | The SFTP password. | _(empty)_ |
| `SFTP_PRIVATE_KEY` | The contents of a private key, or the path of a file holding it, for key-based authentication (alternative to password). | _(empty)_ |
| `SFTP_PASSPHRASE` | The passphrase for the private key. | _(empty)_ |

### WebDAV

Required when `STORAGE_DRIVER=webdav`.

| Variable | Description | Default |
|---|---|---|
| `WEBDAV_BASE_URL` | The WebDAV base URL. For NextCloud, this looks like `https://your-nextcloud.example/remote.php/dav/files/<username>/`. | _(empty)_ |
| `WEBDAV_USERNAME` | The WebDAV username. For NextCloud, use a dedicated [app password](https://docs.nextcloud.com/server/latest/user_manual/en/session_management.html#managing-devices) rather than the account password. | _(empty)_ |
| `WEBDAV_PASSWORD` | The WebDAV password (or NextCloud app password). | _(empty)_ |
| `WEBDAV_PATH_PREFIX` | Optional path prefix beneath the base URL where Koel stores its media (no leading or trailing slash). For example: `Music`. | _(empty)_ |

## Images

Where Koel keeps artwork — album covers, artist images, avatars — and the images users upload.

| Variable | Description | Default |
|---|---|---|
| `IMAGE_STORAGE_DRIVER` | The filesystem driver for artwork. Use `s3` to keep them on S3 or an S3-compatible service such as Cloudflare R2, reusing the `AWS_*` settings. | `local` |
| `IMAGE_STORAGE_DIR` | Where artwork is stored: a path under Koel's `public` directory for the `local` driver, or a key prefix inside the bucket otherwise. | `storage/images` |
| `IMAGE_STORAGE_BUCKET` | A separate, public bucket for artwork, so media can stay private. | _(`AWS_BUCKET`)_ |
| `IMAGE_STORAGE_URL` | The public URL artwork is served from. Required when the driver is not `local`. No trailing slash. | _(empty)_ |

## Media Scanning

| Variable | Description | Default |
|---|---|---|
| `APP_MAX_SCAN_TIME` | The maximum scan time in seconds when scanning via the browser. Does not affect `koel:scan`. | `600` |
| `MEMORY_LIMIT` | The memory limit in MB for the scanning process. Example: `2048`. | _(empty)_ |
| `SCAN_JOBS` | The number of parallel workers for scanning. Set to `1` to disable parallel scanning. Can be overridden with `--jobs` flag. | `4` |
| `IGNORE_DOT_FILES` | Whether to ignore dot files and folders when scanning. Greatly improves performance if your media root has folders like `.git` or `.cache`. | `true` |
| `SYNC_LOG_LEVEL` | The verbosity of sync logs (found under `storage/logs/`). Options: `all`, `error`. | `error` |
| `SCAN_LOG_MAX_FILES` | How many scan logs to keep under `storage/logs/`. A scan with nothing to report writes none. `0` keeps them all. | `30` |
| `ANALYZE_AUDIO_ON_SCAN` <PlusBadge /> | Whether to analyze each song's loudness and waveform as soon as it's scanned or uploaded. The analysis runs as a queue job if a queue is configured. Requires FFmpeg. See [Volume Normalization & Waveforms](plus/volume-normalization). | `false` |
| `AUDIO_ANALYSIS_QUEUE` <PlusBadge /> | The queue for the audio analysis jobs. Set it (e.g. to `analysis`) and run a worker for the `koel-rust-analysis` queue as well (see [Queue and Scheduler](#queue-and-scheduler)), so that uploads are always handled before the analysis. | _(empty: the default queue)_ |

## Streaming & Transcoding

| Variable | Description | Default |
|---|---|---|
| `STREAMING_METHOD` | The streaming method. Options: `php`, `x-sendfile`, `x-accel-redirect`. See [Streaming Music](usage/streaming). Using `x-sendfile` or `x-accel-redirect` is highly recommended for better performance. | `php` |
| `TRANSCODE_FLAC` | Whether to transcode FLAC to AAC on the fly. Set to `false` to stream FLAC as-is. | `true` |
| `TRANSCODE_ON_SCAN` | Whether to transcode songs that need it as soon as they're scanned or uploaded, instead of on their first play. Songs uploaded to cloud or remote storage are transcoded while the upload is processed; others use a queue job if a queue is configured. | `false` |
| `PREVIEWS_ON_SCAN` | Whether to create a 30-second, lower-quality preview of each song as soon as it's scanned or uploaded. Embeds in Preview mode <PlusBadge /> play it instead of the full song. To create previews for songs already in your library, run [`koel:create-song-previews`](cli-commands#koel-create-song-previews). | `false` |
| `TRANSCODE_BIT_RATE` (was `OUTPUT_BIT_RATE`) | The bit rate (in kbps) for transcoded audio. Higher values mean better quality but slower streaming. | `128` |
| `TRANSCODE_AAC_FAST` | Whether to use FFmpeg's faster AAC coding algorithm. Set to `false` to use its default AAC coder. Has no effect when FFmpeg has the `libfdk_aac` encoder, which Koel then uses instead. | `true` |
| `FFMPEG_PATH` | The full path to the ffmpeg binary. Automatically detected if left empty. See [FFmpeg](usage/ffmpeg). | _(auto-detected)_ |
| `TRANSCODE_TIMEOUT` | The maximum time in seconds allowed for transcoding a single file. Increase for very large files. `0` disables the timeout. | `300` |

## Downloading

| Variable | Description | Default |
|---|---|---|
| `ALLOW_DOWNLOAD` | Whether to allow song downloading. | `true` |
| `BACKUP_ON_DELETE` | Whether to create a backup of a song when deleting it from the filesystem. | `true` |

## Features

| Variable | Description | Default |
|---|---|---|
| `MEDIA_BROWSER_ENABLED` | Whether to enable the media browser (experimental Koel Plus feature). | `false` |
| `CLEAN_URLS_ENABLED` | Whether to use plain URLs like `/albums` instead of `/#/albums`. | `false` |
| `EMBED_ENABLED` | Whether to allow embedding songs, albums, artists, and playlists on external sites. Set to `false` to hide the "Embed…" menu entries and disable both creation and rendering of embed widgets. | `true` |
| `PODCASTS_ENABLED` | Whether to enable podcasts. Set to `false` to hide podcasts from the interface and stop serving them over both Koel's own API and Subsonic. Existing subscriptions and episodes are left untouched. | `true` |
| `RADIO_ENABLED` | Whether to enable radio stations. Set to `false` to hide radio from the interface and stop serving it over both Koel's own API and Subsonic. Existing stations are left untouched. | `true` |
| `AI_ENABLED` <PlusBadge /> | Whether to enable the AI assistant. It is configured per organization under **Settings → AI Assistant**; see [AI Assistant](./plus/ai-assistant#setup). | `false` |
| `LYRICS_SERVICES` | The lyrics sites to link to when editing a song's lyrics, as a comma-separated list. Available: `genius`, `azlyrics`, `musixmatch`, `lrclib`. Leave empty to show no links. | `genius,azlyrics,musixmatch,lrclib` |

## Search

| Variable | Description | Default |
|---|---|---|
| `SCOUT_DRIVER` | The search driver name, kept so existing `.env` files keep working. The backend answers every driver's queries on the database engine, so no separate search service is needed; naming Meilisearch, Algolia or another service logs a notice at startup that it is searched on the database instead. | `tntsearch` |

## Service Integrations

Also see [Service Integrations](service-integrations) for detailed setup instructions.

| Variable | Description | Default |
|---|---|---|
| `USE_MUSICBRAINZ` | Whether to use MusicBrainz for metadata fetching. | `true` |
| `MUSICBRAINZ_USER_AGENT` | The user agent for MusicBrainz API requests. Auto-generated if empty. | _(auto-generated)_ |
| `LASTFM_API_KEY` | Your Last.fm API key. Required for artist/album info and scrobbling. | _(empty)_ |
| `LASTFM_API_SECRET` | Your Last.fm API secret. | _(empty)_ |
| `LISTENBRAINZ_API_ENDPOINT` | The ListenBrainz API root. Change this only if you run your own ListenBrainz server. | `https://api.listenbrainz.org` |
| `SPOTIFY_CLIENT_ID` | Your Spotify application client ID. Used for fetching artist and album images. | _(empty)_ |
| `SPOTIFY_CLIENT_SECRET` | Your Spotify application client secret. | _(empty)_ |
| `USE_ITUNES` | Whether to fetch song and album information from the iTunes Store. Set to `false` to turn the iTunes links off. | `true` |
| `YOUTUBE_API_KEY` | Your YouTube API key. See [YouTube integration](service-integrations#youtube). | _(empty)_ |
| `TICKETMASTER_API_KEY` | Your Ticketmaster API key. See [Ticketmaster](plus/ticketmaster). | _(empty)_ |
| `TICKETMASTER_DEFAULT_COUNTRY_CODE` | Fallback country code for Ticketmaster when IP-based lookup fails. See [ISO 3166-1 alpha-2](https://en.wikipedia.org/wiki/ISO_3166-1_alpha-2). | `US` |
| `IPINFO_TOKEN` | Your IPinfo token, used to look up the user's country for Ticketmaster. | _(empty)_ |

### Development and testing

These variables exist only so tests and side-by-side checks can point the backend at a fake service. No PHP-era
variable sets them; leave them alone in production.

| Variable | Description | Default |
|---|---|---|
| `LASTFM_ENDPOINT` | The Last.fm API root. | `https://ws.audioscrobbler.com/2.0` |
| `ITUNES_ENDPOINT` | The iTunes Store API root. | `https://itunes.apple.com` |
| `TICKETMASTER_ENDPOINT` | The Ticketmaster Discovery API root. | `https://app.ticketmaster.com/discovery/v2` |
| `IPINFO_ENDPOINT` | The IPinfo API root. | `https://api.ipinfo.io` |
| `KOEL_LICENSE_API_URL` | The Koel Plus license API root. | `https://licenses.koel.dev/v1/` |
| `KOEL_LICENSE_STORE_ID` | The store ID an activated license must come from. | `62685` |
| `KOEL_LEGACY_URL` | Temporary, until the PHP backend is removed: the URL of the PHP app the backend forwards the routes it doesn't serve yet to. | `http://127.0.0.1:8100` |

## Broadcasting

Koel broadcasts through Pusher once `PUSHER_APP_KEY` is set, unless `BROADCAST_CONNECTION` says otherwise. Pusher
powers the remote controller and live updates while uploads are processed in the background. See
[Remote Controller](usage/remote-controller).

| Variable | Description | Default |
|---|---|---|
| `BROADCAST_CONNECTION` | The broadcast connection: `pusher`, `reverb`, `null` (no broadcasting) or `log`. `ably` isn't supported and logs its broadcasts with an error instead. | `pusher` once `PUSHER_APP_KEY` is set, otherwise `null` |
| `PUSHER_APP_ID` | Your Pusher app ID. | _(empty)_ |
| `PUSHER_APP_KEY` | Your Pusher app key. | _(empty)_ |
| `PUSHER_APP_SECRET` | Your Pusher app secret. | _(empty)_ |
| `PUSHER_APP_CLUSTER` | Your Pusher app cluster, e.g. `eu` or `ap1`. | _(empty)_ |
| `PUSHER_HOST` | The Pusher API host, when you don't use a cluster's default. | derived from `PUSHER_APP_CLUSTER` |
| `PUSHER_PORT` | The Pusher API port. | `443` |
| `PUSHER_SCHEME` | `https` or `http`. | `https` |
| `REVERB_APP_ID` | Your Reverb app ID. Any value you choose. | _(empty)_ |
| `REVERB_APP_KEY` | Your Reverb app key. Any value you choose. | _(empty)_ |
| `REVERB_APP_SECRET` | Your Reverb app secret. Any value you choose; keep it private. | _(empty)_ |
| `REVERB_HOST` | The public host name browsers connect to, e.g. `ws.example.com`. | `localhost` |
| `REVERB_PORT` | The public port browsers connect to. | `443` |
| `REVERB_SCHEME` | `https` or `http`. | `https` |

Run your own server instead of Pusher by setting `BROADCAST_CONNECTION=reverb` and keeping `koel reverb:start` running
behind your web server.

## Mail

| Variable | Description | Default |
|---|---|---|
| `MAIL_MAILER` | The mailer: `smtp` (default) or `array`, which writes emails to the log. `MAIL_ENCRYPTION` has no effect: port 465 uses implicit TLS, and any other port upgrades with STARTTLS when the server offers it. | `smtp` |
| `MAIL_HOST` | The SMTP server host. | `smtp.mailgun.org` |
| `MAIL_PORT` | The SMTP server port. | `587` |
| `MAIL_USERNAME` | The SMTP username. The transport signs in only when it is set. | _(empty)_ |
| `MAIL_PASSWORD` | The SMTP password. | _(empty)_ |
| `MAIL_EHLO_DOMAIN` | The domain sent with EHLO. | the system's hostname |
| `MAIL_FROM_ADDRESS` | The address emails are sent from. | `hello@example.com` |
| `MAIL_FROM_NAME` | The name emails are sent from. | `Example` |

## SSO (Single Sign-On)

Koel Plus only. See [Single Sign-On](plus/sso).

| Variable | Description | Default |
|---|---|---|
| `SSO_GOOGLE_CLIENT_ID` | Your Google OAuth client ID. | _(empty)_ |
| `SSO_GOOGLE_CLIENT_SECRET` | Your Google OAuth client secret. | _(empty)_ |
| `SSO_GOOGLE_HOSTED_DOMAIN` | The Google Workspace domain users must belong to. When it is set, accounts outside it are refused. | _(empty)_ |
| `SSO_OIDC_ISSUER` | Issuer URL of an OpenID Connect IdP (Authentik, Authelia, Keycloak, Zitadel, …). Koel reads `<issuer>/.well-known/openid-configuration` for endpoint discovery. | _(empty)_ |
| `SSO_OIDC_CLIENT_ID` | OAuth client ID registered with the IdP. | _(empty)_ |
| `SSO_OIDC_CLIENT_SECRET` | OAuth client secret. | _(empty)_ |
| `SSO_OIDC_BUTTON_LABEL` | Label shown on the OIDC login button. | `OpenID Connect` |
| `SSO_DEFAULT_ROLE` | The role given to a user on their first SSO or reverse-proxy login: `user`, `guest`, `manager` or `admin`. | `user` |

## Proxy Authentication

Koel Plus only. See [Proxy Authentication](plus/proxy-auth).

| Variable | Description | Default |
|---|---|---|
| `PROXY_AUTH_ENABLED` | Whether to enable proxy authentication. | `false` |
| `PROXY_AUTH_USER_HEADER` | The header containing the unique user identifier. | `remote-user` |
| `PROXY_AUTH_PREFERRED_NAME_HEADER` | The header containing the user's preferred display name. | `remote-preferred-name` |
| `PROXY_AUTH_ALLOW_LIST` | A comma-separated list of allowed proxy IPs or CIDRs. If empty, no requests are allowed. | _(empty)_ |

## AI Assistant

Koel Plus only. An admin turns the assistant on under **Settings → AI Assistant** and adds the provider's API key
there — the keys are not read from the environment. See [AI Assistant](./plus/ai-assistant#setup).

| Variable | Description | Default |
|---|---|---|
| `AI_ENABLED` | Whether the AI assistant is available at all. See [Features](#features). | `false` |
| `AI_CONVERSATIONS_GENERATE_TITLE` | Whether a new conversation's title comes from the model or is the prompt cut to 50 characters. | `true` |
| `AI_PROVIDERS_<LAB>_MODELS_TEXT_CHEAPEST` | The model a lab's assistant work uses, instead of its cheapest text model. `<LAB>` is one of `OPENAI`, `ANTHROPIC`, `GEMINI`, `DEEPSEEK`, `GROQ`, `MISTRAL`, `OPENROUTER` or `XAI`, e.g. `AI_PROVIDERS_DEEPSEEK_MODELS_TEXT_CHEAPEST=deepseek-reasoner`. | _(the lab's cheapest text model)_ |

## Logging

| Variable | Description | Default |
|---|---|---|
| `LOG_CHANNEL` | Where logs go: `single` or `stack` write `storage/logs/laravel.log`, `daily` writes dated files there keeping 7 days, and `stderr` (also `errorlog`) writes to standard error. | `stack` |
| `KOEL_LOG_CHANNEL` | Rust only. The same as `LOG_CHANNEL`, but it takes precedence when both are set. | _(empty)_ |
| `LOG_LEVEL` | The minimum level logs are written at (`debug`, `info`, `notice`, `warning`, `error`, `critical`, …). Without it, Koel's own debug lines are kept and the framework's (every query, cache key and request) are not. | `info`, with Koel's own `debug` lines kept |
| `RUST_LOG` | The `tracing` filter `LOG_LEVEL` falls back to, when you need per-target control such as `app=debug,sqlx=warn`. | _(empty)_ |
| `LOG_FORMAT` | The log output format. | _(empty)_ |

## Error Reporting

| Variable | Description | Default |
|---|---|---|
| `SENTRY_LARAVEL_DSN` | Report unhandled exceptions to [Sentry](https://sentry.io). Leave empty to disable reporting entirely; set it but blank to disable it even when `SENTRY_DSN` is set. Events are tagged with `APP_ENV`, so one Sentry project can serve several installations. | _(empty)_ |
| `SENTRY_DSN` | The same DSN, used when `SENTRY_LARAVEL_DSN` is unset. | _(empty)_ |
| `SENTRY_ENVIRONMENT` | The environment traces and events are tagged with. | `APP_ENV` |
| `SENTRY_RELEASE` | The release traces and events are tagged with. | _(empty)_ |
| `SENTRY_SAMPLE_RATE` | The share of errors sent. | `1.0` |
| `SENTRY_TRACES_SAMPLE_RATE` | The share of requests, commands and jobs whose traces are sent. None without it; the traces go to the DSN's OTLP endpoint unless OpenTelemetry's standard `OTEL_*` variables name an endpoint of their own or turn exporting off. | _(empty)_ |

## Miscellaneous

| Variable | Description | Default |
|---|---|---|
| `SERVER_HOST` | The host the `koel serve` command listens on. | `127.0.0.1` |
| `SERVER_PORT` | The port the `koel serve` command listens on. | `8000` |
| `GRAVATAR_URL` | The base URL of the Gravatar service avatars are looked up on. Point it at your own server to self-host avatars. | `https://www.gravatar.com/avatar` |
| `GRAVATAR_DEFAULT` | The image Gravatar shows for an email without an avatar: a keyword or an image URL. | `robohash` |
| `PASSKEYS_USER_HANDLE_SECRET` | A secret used to derive passkey user handles. Leave empty to derive it from `APP_KEY`; set it when `APP_KEY` may rotate, so existing passkeys keep working. | _(empty)_ |

## Variables the Rust backend no longer reads

Several variables the PHP backend read have no effect anymore. Leaving them in an existing `.env` is harmless.

- `RUST_SCHEDULER_ENABLED` — the scheduler is always on; see [Queue and Scheduler](#queue-and-scheduler).
- `TNTSEARCH_BOOLEAN`, `TNTSEARCH_FUZZINESS`, `ALGOLIA_APP_ID`, `ALGOLIA_SECRET`, `MEILISEARCH_HOST`,
  `MEILISEARCH_KEY` — search runs on the database engine, and the Meilisearch and Algolia drivers are not supported
  yet.
- `IMAGE_DRIVER` — images are processed by the backend's own image code, with no `gd`/`imagick` choice.
- `LARAVEL_STORAGE_PATH` — logs stay in the application's `storage/` directory and artwork follows
  `IMAGE_STORAGE_DIR`, so there is no storage-path override.
- `SESSION_DRIVER`, `SESSION_LIFETIME` and the other `SESSION_*` variables — the backend keeps its own session in an
  encrypted cookie, which only the SSO state and the demo account use.
- `DB_FOREIGN_KEYS` — foreign keys are always enforced on SQLite.
- `DB_QUEUE`, `DB_QUEUE_CONNECTION`, `REDIS_QUEUE`, `REDIS_QUEUE_CONNECTION` — every queued job joins the
  `koel-rust` queue.
- `SQS_PUBLIC_KEY`, `SQS_SECRET_KEY`, `SQS_QUEUE_NAME`, `SQS_QUEUE_REGION` — use `SQS_QUEUE` and the `AWS_*`
  credentials instead.
- `BEANSTALKD_QUEUE*` — beanstalkd has no driver; see [Queue and Scheduler](#queue-and-scheduler).
- `MAIL_ENCRYPTION` — see [Mail](#mail).

The Nightwatch and Ray PHP dev tools have no runtime role; errors and traces go to Sentry
(see [Error Reporting](#error-reporting)).
