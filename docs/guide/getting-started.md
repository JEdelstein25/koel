---
description: Requirements, installation methods (release archive, source, Docker, Railway), configuration, background processes, upgrading from PHP, and downgrading Koel.
---

# Getting Started

## Requirements

Koel consists of two parts: the server and the client. The server is a single compiled binary — the Koel
application built on [Laravel Rust](https://laravel.com) — acting as the API, and the client is a Vue.js
application responsible for the user interface. The server serves both: the Vue app, the REST API, the
Subsonic API, and media streaming all come from one process on one port.

### Server

* 64-bit Linux or macOS. Pre-compiled archives are available for 64-bit Linux; on macOS and other
  platforms, [build from source](#building-from-source).
* [FFmpeg](https://ffmpeg.org) — transcoding, song previews, and
  [volume normalization and waveforms](../plus/volume-normalization).
* The `dav1d` library — decodes AVIF images for artwork processing.
* The `libmagic` library with its magic database — detects file types (for streaming and downloads).
* One of the databases Koel has been tested with: MySQL, MariaDB, PostgreSQL, or SQLite.
* If you're [building Koel from source](#building-from-source), make sure to have a
  [Rust](https://www.rust-lang.org/) toolchain (1.99 or newer — the pinned version in
  `rust/rust-toolchain.toml` is installed automatically by `rustup`), Git, Node.js >= 20 with
  [pnpm](https://pnpm.io/), and [Vite+](https://viteplus.dev/) (`pnpm install` sets it up locally).

The table below lists the package names. The `-dev` variants are only needed to compile Koel from
source; a [release archive](#using-a-pre-compiled-archive) links against the runtime libraries only.

| | Debian / Ubuntu | Alpine | Fedora | macOS (Homebrew) |
|---|---|---|---|---|
| FFmpeg | `ffmpeg` | `ffmpeg` | `ffmpeg` (from [RPM Fusion](https://rpmfusion.org)) | `ffmpeg` |
| dav1d (runtime) | `libdav1d7`<sup>*</sup> | `dav1d` | `dav1d` | `dav1d` |
| dav1d (build) | `libdav1d-dev` | `dav1d-dev` | `dav1d-devel` | `dav1d` |
| libmagic (runtime) | `libmagic1 libmagic-mgc` | `file` | `file-libs` | `libmagic` |
| libmagic (build) | `libmagic-dev` | `file-dev` | `file-devel` | `libmagic` |

<sup>*</sup> On older Debian and Ubuntu releases the dav1d library package is named after its ABI
version instead, such as `libdav1d6` or `libdav1d5` — install the one your distribution provides.

On Debian or Ubuntu:

```bash
sudo apt install ffmpeg libdav1d7 libmagic1 libmagic-mgc
```

On macOS, with [Homebrew](https://brew.sh/):

```bash
brew install ffmpeg dav1d libmagic
```

### Client

* Koel has been tested on Chrome 47, Firefox 42, Safari 8, Opera 34, and Edge, but having the latest version is always
  recommended.

## Installation

There are four methods to install and start using Koel:

### Using a Pre-Compiled Archive

Koel supports installing from a pre-compiled archive, which eliminates the need of manually compiling
the front-end assets and the server.

First, go to the [Releases page](https://github.com/koel/koel/releases) on GitHub, download either the
`.tar.gz` or `.zip` file found under "Assets," and extract it into the destination directory. The
archive keeps the server binary inside the `rust/` folder, next to the client's build in `public/`:

```text
koel/
├── public/          # The compiled Vue app
├── rust/
│   ├── koel         # The Koel server binary
│   ├── resources/   # Server templates
│   └── .env.example
├── storage/         # Writable runtime data
├── .version
├── LICENSE.md
└── README.md
```

From there, run the server binary's install wizard:

```bash
cd koel/rust
./koel koel:init

# Follow the wizard to populate necessary configurations

./koel serve
```

:::tip
Koel finds its frontend and its storage relative to the `rust/` directory, so run the binary from
there (or pass the paths through the environment).
:::

:::warning SQLite
If you choose SQLite as your database, create the database file before running `koel:init` —
for example `mkdir -p database && touch database/koel.sqlite` — so the database connection can
open it.
:::

In both cases, you should now be able to visit http://localhost:8000 in your browser and start using Koel.

### Building from Source

From your console, run the following commands:

```bash
cd <KOEL_ROOT_DIR>
git clone https://github.com/koel/koel.git .
git checkout latest # Check out the latest version at https://github.com/koel/koel/releases

pnpm install && pnpm build # Compile the frontend
cd rust && cargo build --release # Compile the server

./target/release/koel koel:init

# Follow the wizard to populate necessary configurations

./target/release/koel serve
```

### Using Docker

Koel has an official Docker image: [koel/docker](https://github.com/koel/docker). Please refer to the repository for
detailed instructions and issue reporting.

### Using Railway (community)

To deploy Koel with PostgreSQL on [Railway](https://railway.com), use this community-maintained template:

[![Deploy on Railway](https://railway.com/button.svg)](https://railway.com/deploy/koel?utm_medium=integration&utm_source=button&utm_campaign=koel)

This is not an official Koel offering — please report template issues to the maintainers at
[osbytes/template-koel](https://github.com/osbytes/template-koel). After the first deploy, change the default admin
password immediately (`admin@koel.dev` / `KoelIsCool`).

## Running the Server

`koel serve` listens on `127.0.0.1:8000` by default. Set `SERVER_HOST` and `SERVER_PORT` in your `.env`
to change that — `SERVER_HOST=0.0.0.0` to accept connections from other machines — or pass them
directly:

```bash
./koel serve --host 0.0.0.0 --port 8000
```

The process serves the entire application: the Vue app, the REST API, the Subsonic API, media
streaming, and uploads. For production, keep it under a process supervisor (see below) and, if you
like, put a reverse proxy in front of it — the process is no different from any standard web
application. Koel ships starter configs at the project root: `nginx.conf.example` for nginx and
`Caddyfile.example` for [Caddy](https://caddyserver.com).

### Run as a systemd service (Ubuntu)

For a production deployment, run Koel under `systemd` so it starts on boot and restarts on failure.
Place the extracted archive somewhere stable (e.g. `/opt/koel`) and create
`/etc/systemd/system/koel.service`:

```ini
[Unit]
Description=Koel
After=network.target

[Service]
Type=simple
User=koel
WorkingDirectory=/opt/koel/rust
ExecStart=/opt/koel/rust/koel serve --host 127.0.0.1 --port 8000
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

Adjust `WorkingDirectory`, `User`, and the paths to match your host. Then enable and start it:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now koel
sudo journalctl -u koel -f
```

## Configuration

Koel's configuration is stored in the `.env` file at the root of the project, which is created during the installation
process
by copying the `.env.example` file and filling it with sensible values.
You can always modify the values to suit your environment.
For a full list of Koel-specific configuration options, refer to [Environment Variables](/environment-variables).

### Configure a Mailer

Though Koel can work without a mailer, certain features like "forgot password" and user invitation require a mailer to
be set up.
To determine if that's the case, Koel relies on the `MAIL_MAILER` value in the `.env` file.
Any non-empty value other than `log` or `array` is considered a proper mailer.
As such, if you don't need email-required features, you can simply set `MAIL_MAILER` to `log` or `array` and leave the
rest of the mailer-related values empty,
and Koel will know to remove/disable these features.

## Background Processes

Two background processes keep a Koel installation running properly. Both are set up for you by
`koel:init` where possible; see [CLI Commands](../cli-commands.md#background-processes) for the
details, including systemd and Supervisor configurations.

* **The scheduler.** A cron entry runs `schedule:run` every minute, which executes the daily tasks —
  scanning, pruning, podcast syncing, and clean-ups. `koel:init` installs it unless you pass
  `--no-scheduler`.
* **The queue worker.** If `QUEUE_CONNECTION` is anything other than `sync`, a worker process must run
  `queue:work` — otherwise queued jobs never run. Uploading songs, transcoding, sending emails, and
  background processing all queue their work.

## Upgrade

:::danger Backup your database
Remember to always back up your database before upgrading.
:::

Check out [Releases](https://github.com/koel/koel/releases) for upgrade guides corresponding to your Koel version and
installation method.
In general, the upgrade process involves replacing the server binary and running database migrations.

### Upgrade an installation from an earlier Koel release

Koel versions up to the last PHP-based release were PHP applications. If you're upgrading from one of
those:

1. Upgrade your PHP installation to the **last PHP-based release** and run its migrations — either via
   its install wizard (`composer koel:init`) or directly (`php artisan migrate --force`). The Rust
   server builds on the database schema that release creates, and it refuses a database from an older
   koel release.
2. Back up your database.
3. Install the runtime packages listed under [Requirements](#server) that a PHP install doesn't have:
   `dav1d` and `libmagic` alongside FFmpeg.
4. Install the Koel binary, following the [installation guide](#installation), and point it at the same
   database. Copy `APP_KEY` from your old `.env` file into the new one: Koel uses it to decrypt values
   stored by the PHP application, such as integration credentials.
5. Run `./koel koel:init` to run the Rust migrations and finish the setup.
6. Replace the PHP background processes:
   * Your `php artisan queue:work` worker must be replaced by one running `./koel queue:work`. A worker
     from the PHP application can't run Koel's jobs.
   * Your `php artisan schedule:run` cron entry must be replaced by
     `* * * * * cd /path-to-koel/rust && /path-to-koel/rust/koel schedule:run >> /dev/null 2>&1`.
     Note that running `koel:scheduler:install` won't do this for you: it recognizes the PHP
     scheduler's cron entry as already installed and adds nothing.
7. Restart everything.

### Upgrade an installation from source

If you installed Koel from source, upgrading is as simple as running the following commands:

```bash
cd <KOEL_ROOT_DIR>
git pull
git checkout latest

pnpm install && pnpm build
cd rust && cargo build --release

./target/release/koel koel:init
```

### Upgrade a pre-compiled archive installation

For pre-compiled archive users, download the latest archive, extract it, and replace the existing files
with the new ones. Keep your `.env` file, `storage/` directory, and media files; replace everything
else.

```bash
cd <KOEL_ROOT_DIR>
# assuming we're upgrading to v7.0.0
wget -qO- https://github.com/koel/koel/releases/download/v7.0.0/koel-v7.0.0.tar.gz | tar -xvzC . --strip-components=1
cd rust && ./koel koel:init
```

Then restart the server. If your systemd service or cron entry points at the old binary path, update
it to the new one.

### Upgrade a Docker installation

For Docker users, the upgrade process is as simple as pulling the latest image and restarting the container.

:::tip Always read release notes
Again, no matter which installation method, always read the [release notes](https://github.com/koel/koel/releases) for
specific guides
as well as other important changes you might be missing.
:::

## Downgrade

Koel does not provide a built-in downgrade mechanism.
In the unlikely event that you need to downgrade, simply restore your database from a backup and follow the installation
guide for the version you want to downgrade to.
