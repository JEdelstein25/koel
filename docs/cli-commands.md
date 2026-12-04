---
outline: [2, 3]
description: Reference for all Koel CLI commands including scanning, syncing, pruning, search indexing, storage setup, the scheduler, and the queue worker.
---

# CLI Commands

Koel comes with a set of handy CLI commands to help you manage your installation.
These commands are available via the Koel server binary itself, so there is no separate command line
tool to install.

:::tip Where the binary lives
In a [pre-compiled archive](/guide/getting-started#using-a-pre-compiled-archive) installation, the
binary is `rust/koel` inside the extracted archive, and the commands below are run from that
`rust/` directory. In a [source](/guide/getting-started#building-from-source) installation, it's
`rust/target/release/koel`. Below, `./koel` stands for that binary, run from the directory that
holds it.
:::

You can run `./koel list` from your Koel installation directory and pipe the output to `grep` to filter out those under the `koel` namespace:

```bash
./koel list | grep koel
 koel
  koel:admin:change-password  Change a user's password
  koel:doctor                 Check Koel setup
  koel:init                   Install or upgrade Koel
  koel:license:activate       Activate a Koel Plus license
  koel:license:deactivate     Deactivate the currently active Koel Plus license
  koel:license:status         Check the current Koel Plus license status
  koel:podcasts:sync          Synchronize podcasts.
  koel:prune                  Remove empty artists, albums, and genres
  ...
```

In order to get help on a specific command, run `./koel <command> -h`.

## Available Commands

:::warning Warning
Always run commands as your web server user (e.g. `www-data` or `nginx`), **never** as `root`.
Otherwise, Koel might encounter issues with file permissions (e.g. with cache and storage files) and you might end up with a broken installation.

With the Docker installation, for example, run the command as the `www-data` user:

```bash
docker exec --user www-data <container_name_for_koel> <path-to-koel> <command>
```
:::

### `koel:admin:change-password`

Change a user's password.

#### Usage

```bash
./koel koel:admin:change-password [<email>]
```

#### Arguments
| Name    | Description                                                  |
|---------|--------------------------------------------------------------|
| `email` | The user's email. If empty, will get the default admin user. |

### `koel:admin:set-user-role`

Set a user's role.

#### Usage

```bash
./koel koel:admin:set-user-role <email>
```

#### Arguments
| Name    | Description       |
|---------|-------------------|
| `email` | The user's email. |

### `koel:announce-update`

Let open Koel tabs know that a new version has been deployed. `koel:init` runs it for you.

#### Usage

```bash
./koel koel:announce-update
```

### `koel:clean-up-duplicate-uploads`

Remove stale duplicate upload entries and their associated files. Koel holds an upload back as a
"duplicate" when its file matches a song the uploader already has, until you either keep or discard
it — see [Music Discovery](usage/music-discovery.md#upload-via-the-web-interface). Entries you never
answer stay in the database; this command discards the stale ones.

#### Usage

```bash
./koel koel:clean-up-duplicate-uploads [--days=<days>]
```

#### Options
| Name      | Description                                        |
|-----------|----------------------------------------------------|
| `--days=` | Remove entries older than this many days. Defaults to 7. |

### `koel:clean-up-temp-files`

Remove temporary files older than a certain age. Examples of temporary files include temporarily downloaded files,
transcoded files, and so on.

#### Usage

```bash
./koel koel:clean-up-temp-files
```

#### Options
| Name     | Description                                                                   |
|----------|-------------------------------------------------------------------------------|
| `--age=` | The age of temporary files to remove in minutes. Defaults to 1440 (one day).  |

### `koel:create-song-previews`

Create 30-second previews of songs that don't have one yet. Embeds in Preview mode <PlusBadge /> play these instead of the full songs.
Requires [FFmpeg](./usage/ffmpeg).

#### Usage

```bash
./koel koel:create-song-previews
```

### `koel:doctor`

Check Koel setup.

#### Usage

```bash
./koel koel:doctor
```

### `koel:extract-folders`

Extract the folder structure from the existing song paths and store it in the database.
This command needs to be run only once. Subsequent scans will take care of this functionality automatically.

#### Usage

```bash
./koel koel:extract-folders
```

### `koel:fetch-artwork`

Attempt to fetch missing album covers and artist images from the available sources (the Cover Art Archive, Spotify,
Last.fm, and Wikipedia).
You'll need to configure and enable the corresponding [3rd-party integrations](./service-integrations.md) for this
command to work.

The Cover Art Archive finds covers by MusicBrainz identifier, so run [`koel:fetch-mbids`](#koel-fetch-mbids) first to
fill in the albums that do not have one yet.

To avoid hitting rate limits, Koel pauses between requests. By default, this delay is 1 second, but you can customize it
with the `--delay` option.

#### Usage

```bash
./koel koel:fetch-artwork
# Or with a custom delay (in seconds) between requests:
./koel koel:fetch-artwork --delay=2
```

### `koel:fetch-mbids`

Attempt to fetch missing MusicBrainz identifiers for albums, artists and songs. Koel reads these
identifiers from your files when it scans them, and looks up the rest when you open an album or an
artist. Run this command to look up everything that is still missing in one go, so songs you have not
browsed to also carry an identifier when Koel submits a listen to ListenBrainz or answers a Subsonic
client.

A song's identifier is found through its album, so an album is revisited when any of its songs is still
missing one, even if the album itself already has one.

MusicBrainz accepts one request per second, so a large library takes a while. You can stop the command at
any time and run it again later: it only looks up what is still missing, and it never replaces an
identifier your files already supplied.

#### Usage

```bash
./koel koel:fetch-mbids
```

### `koel:fill-file-sizes`

Fill in missing song file sizes so **Storage used** on the Statistics screen is accurate. Nothing is downloaded.

#### Usage

```bash
./koel koel:fill-file-sizes
```

### `koel:generate-small-covers`

Create the small album covers that Koel shows in song lists, the queue, and the footer. Koel makes these by itself
whenever an album gets a new cover. Run this command once after upgrading to make them for the covers you already
have. Until then, Koel shows the full covers, so nothing looks broken.

#### Usage

```bash
./koel koel:generate-small-covers
```

### `koel:init`

Install or upgrade Koel: write the `.env` file, run the database migrations, create the default admin
user and seed data, and install the scheduler.

#### Usage

```bash
./koel koel:init [options]
```

#### Options
| Name             | Description                     |
|------------------|---------------------------------|
| `--no-assets`    | Do not compile front-end assets |
| `--no-scheduler` | Do not install scheduler        |

### `koel:license:activate`

Activate a Koel Plus license.

#### Usage

```bash
./koel koel:license:activate <key>
```

#### Arguments

| Name  | Description                  |
|-------|------------------------------|
| `key` | The license key to activate. |

### `koel:license:deactivate`

Deactivate the currently active Koel Plus license.

#### Usage

```bash
./koel koel:license:deactivate
```

### `koel:license:status`

Check the current Koel Plus license status.

#### Usage

```bash
./koel koel:license:status
```

### `koel:podcasts:sync`

Synchronize podcasts.

#### Usage

```bash
./koel koel:podcasts:sync
```

### `koel:prune`

Remove empty artists, albums, and genres.

#### Usage

```bash
./koel koel:prune
```

### `koel:release`

Tag and release a new version of Koel. This is a development command for Koel's own maintainers, not
something a running installation needs.

#### Usage

```bash
./koel koel:release
```

### `koel:scan`

Scan for songs in the configured directory. Optionally, pass a single watch record (as
[`inotifywait`](https://linux.die.net/man/1/inotifywait) prints it) to scan only the file that record
names — see [Music Discovery](usage/music-discovery.md#watch-the-media-directory).

#### Usage

```bash
./koel koel:scan [options] [<watch record>]
./koel koel:sync [options] # Alias, deprecated
```

#### Options:

| Name             | Description                                                                                                                                                                   |
|------------------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `O`, `--owner=`  | The ID of the user who should own the newly scanned songs. Defaults to the first admin user.                                                                                  |
| `P`, `--private` | Whether to make the newly scanned songs private to the user.                                                                                                                  |
| `I`, `--ignore=` | The comma-separated tags to ignore (exclude) from scanning. Valid tags are `title`, `title_sort`, `album`,`artist`, `albumartist`, `track`, `disc`, `year`, `genre`, `lyrics`, and `cover`. |
| `--only=`       | The comma-separated tags to scan, ignoring all others. Takes the same tags as `--ignore`. Can't be used with `--ignore`. Add `--force` to also rescan unchanged files. |
| `F`, `--force`   | Force re-scanning even unchanged files.                                                                                                                                       |
| `J`, `--jobs=`   | The number of files to read in parallel. Defaults to the `SCAN_JOBS` setting (4). Set to `1` to disable parallel scanning.                                                     |

### `koel:scheduler:install`

Install the command scheduler. Refer to [Command Scheduling](#command-scheduling) for more information.

### `koel:search:import`

Import all searchable entities into the search engine. Koel keeps the search index up to date by itself
on every write, so you normally never need this — run it once to backfill the index after importing a
library or restoring a database. Refer to [Instant Search](./usage/search) for more information.

#### Usage

```bash
./koel koel:search:import
```

### `koel:storage`

Set up and configure Koel's storage.

#### Usage

```bash
./koel koel:storage
```

### `koel:storage:dropbox` <PlusBadge />

Set up Dropbox as the storage driver for Koel.

#### Usage

```bash
./koel koel:storage:dropbox
```

### `koel:storage:local`

Set up the local storage for Koel. A "local storage" is simply a directory on the server where Koel is installed.

#### Usage

```bash
./koel koel:storage:local
```

### `koel:storage:s3` <PlusBadge />

Set up Amazon S3 or a compatible service (DigitalOcean Spaces, Cloudflare R2, etc.) as the storage driver for Koel.

#### Usage

```bash
./koel koel:storage:s3
```

### `koel:storage:webdav` <PlusBadge />

Set up WebDAV (NextCloud, ownCloud, or a plain WebDAV server) as the storage driver for Koel.

#### Usage

```bash
./koel koel:storage:webdav
```

:::tip
To set up the storage driver for Koel, simply use `koel:storage`. Internally, it calls `koel:storage:local`, `koel:storage:s3`, `koel:storage:dropbox`, or `koel:storage:webdav` based on your input.
:::

### `koel:subsonic:apikey`

Show a user's Subsonic API key, the one their Subsonic clients authenticate with. Refer to
[Subsonic](usage/subsonic.md) for more information.

#### Usage

```bash
./koel koel:subsonic:apikey <email>
```

#### Arguments
| Name    | Description           |
|---------|-----------------------|
| `email` | The user's email address. |

### `koel:tags:collect`

Collect additional tags from existing songs. This is a legacy command and is no longer needed for new installations.

#### Usage

```bash
./koel koel:tags:collect
```

## Server and Deployment Commands

Besides the commands above, the binary ships the commands that keep a Koel installation running.
These are the ones a deployment script or process manager calls directly:

| Command | Description |
|---|---|
| `serve` | Serve the application: the web interface, the APIs, and media streaming, all on one port. |
| `migrate` | Run the pending database migrations. Pass `--force` in production. `koel:init` runs it for you. |
| `schedule:run` | Run the due scheduled tasks. The cron entry calls this every minute — see [Command Scheduling](#command-scheduling). |
| `schedule:list` | List the scheduled tasks. |
| `queue:work` | Process jobs on the queue — see [Background Processes](#background-processes). |
| `queue:restart` | Signal the running queue workers to restart themselves after they finish their current jobs. Run it after replacing the binary with a new version, so the workers pick it up. |
| `reverb:start` | Start the [Reverb](https://reverb.laravel.com) WebSocket server for live updates — see [Remote Controller](usage/remote-controller.md#using-your-own-server). |
| `cache:clear` | Clear the application cache. |
| `key:generate` | Generate an application key and print it. `koel:init` writes one into `.env` for you. |

## Command Scheduling

Some commands, such as `koel:scan`, `koel:prune`, and `koel:clean-up-temp-files` can be scheduled to run at regular intervals.
Instead of setting up individual cron jobs, you can use Koel's built-in scheduler to handle them automatically.

Every install method sets the scheduler up for you, so most users have nothing more to do. `koel:init`
runs `koel:scheduler:install` for both the pre-compiled archive and build-from-source paths.

If you ran `koel:init` with `--no-scheduler` and want to install it on its own, run as the web server user (e.g. `www-data` or `nginx`):

```bash
./koel koel:scheduler:install
```

If you'd rather edit the crontab directly (for example, with `sudo crontab -u www-data -e`), add this line:

```bash
* * * * * cd /path-to-koel/rust && /path-to-koel/rust/koel schedule:run >> /dev/null 2>&1
```

Either way, the scheduler runs every minute and executes any scheduled commands as needed.
By default, `koel:scan`, `koel:prune`, and `koel:podcasts:sync` run every day at midnight.
You can check the schedule with `./koel schedule:list`.

## Background Processes

Besides the web server, a Koel installation runs background processes depending on its configuration:

### The queue worker

As soon as `QUEUE_CONNECTION` is anything other than `sync`, Koel queues work — transcoding scanned
songs, sending emails, processing uploads in the background, and more. Queued jobs only run when a
worker is running, so **a deployment must run at least one queue worker next to the web server**:

```bash
./koel queue:work
```

Without a worker, nothing crashes — but the work quietly never happens. For example, with a queue
configured, the songs an added playlist collaborator uploaded stay invisible to the playlist's owner
until a worker processes the job that makes them public.

If you configured a separate [audio analysis queue](environment-variables.md#audio-analysis-queue), let
the worker take that queue too, after the default one:

```bash
./koel queue:work --queue=default,analysis
```

After replacing the binary with a new version, run `./koel queue:restart` so the workers exit and
restart on the new version once their current jobs finish.

:::warning Upgrading from PHP
If your previous Koel release ran a `php artisan queue:work` worker, it must be replaced by one
running `./koel queue:work`. A worker from the PHP application can't run Koel's jobs, and Koel's
worker can't run the old PHP jobs — drain or discard the old queue before switching.
:::

#### systemd unit (Ubuntu)

Create `/etc/systemd/system/koel-worker.service`:

```ini
[Unit]
Description=Koel queue worker
After=network.target
Requires=koel.service

[Service]
Type=simple
User=koel
WorkingDirectory=/opt/koel/rust
ExecStart=/opt/koel/rust/koel queue:work
Restart=always
RestartSec=1

[Install]
WantedBy=multi-user.target
```

Then enable and start it:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now koel-worker
sudo journalctl -u koel-worker -f
```

#### Supervisor program

With [Supervisor](http://supervisord.org) instead, add this program to your configuration (for example
in `/etc/supervisor/conf.d/koel-worker.conf`):

```ini
[program:koel-worker]
command=/opt/koel/rust/koel queue:work
directory=/opt/koel/rust
user=koel
autostart=true
autorestart=true
stopasgroup=true
killasgroup=true
redirect_stderr=true
stdout_logfile=/var/log/koel-worker.log
stopwaitsecs=3600
```

Then load it:

```bash
sudo supervisorctl reread
sudo supervisorctl update
sudo supervisorctl start koel-worker
```

Adjust the paths and the `user` to match your host, and remember to run the worker as the same user as
the web server — never as `root`.

### The scheduler

The daily tasks — `koel:scan`, `koel:prune`, `koel:podcasts:sync`, `koel:clean-up-temp-files`,
`koel:clean-up-duplicate-uploads`, and database pruning — run through the scheduler's single cron
entry, described in [Command Scheduling](#command-scheduling). `koel:init` installs it for you; a
deployment that manages its own crontabs should ship the `schedule:run` entry above.
