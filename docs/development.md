---
description: Setting up a local Koel development environment, running the dev server, testing, linting, and contributing.
---

# Local Development

## Koel

:::tip Code Wiki
It's highly recommended to take a look at Koel's
[Code Wiki](https://codewiki.google/github.com/koel/koel) to have a better understanding of the code.
:::

Koel's backend is built with [Laravel Rust](https://laravel.com) and its frontend with Vue.js. To work on it, you need:

* A [Rust](https://www.rust-lang.org/) toolchain, 1.99 or newer. Install it with [rustup](https://rustup.rs); the
  pinned version in `rust/rust-toolchain.toml` is downloaded automatically.
* [Node.js](https://nodejs.org/) (>= 20) and [pnpm](https://pnpm.io/) for the client application.
* A database. SQLite is the easiest for development; MySQL/MariaDB and PostgreSQL work too.

For more requirements, refer to the [Requirements section](./guide/getting-started#requirements).

### Setting Up

First, clone the repository and install the dependencies:

```bash
git clone https://github.com/koel/koel.git
cd koel
pnpm install
```

Then set up the backend in `rust/` — its own Cargo workspace with its own `.env`. Running the install
wizard once configures the database, generates an app key, and creates a default admin user:

```bash
cd rust
cargo run -- koel:init
```

You can also just copy `.env.example` to `.env` and edit it by hand; see
[Environment Variables](/environment-variables) for what each value does.

### Running the Development Server

You need two terminals. In the first one, run the backend server, which serves the API, the Subsonic
API, and the frontend build on one port:

```bash
cd rust
cargo run -- serve
```

If your `.env` configures a queue (anything other than `sync`), run a worker in a second terminal so
queued jobs are processed:

```bash
cd rust
cargo run -- queue:work
```

To work on the client with hot reload, run Vite+'s development server in another terminal:

```bash
pnpm exec vp dev
```

With the Vite dev server running, the backend serves the live-reloading version of the client
instead of the compiled one. Open the address `serve` prints (by default
`http://localhost:8000`) in your browser: every change you make to the client application will be
reflected immediately, and backend changes take effect when you restart `cargo run -- serve`.

### Testing, Linting, Static Analysis, etc.

```bash
# Backend (run from rust/)
cargo test                          # Run the backend test suite
cargo fmt --check                   # Check formatting
cargo clippy --all-targets -- -D warnings   # Lint

# Client code quality tasks
pnpm run build       # Build a production version of the client application
pnpm run test        # Unit testing
pnpm run check       # Format + lint + type check
```

## Koel Docs

Of course, you are welcome to contribute to Koel Docs (this documentation) as well!
Koel's documentation is built with [VitePress](https://vitepress.dev/) and stored under the `docs` directory in the same repository as Koel.
To start the VitePress instance, use the following command:

```bash
pnpm docs:dev
  vitepress v1.0.0

  ➜  Local:   http://localhost:5173/
  ➜  Network: use --host to expose
  ➜  press h to show help
```

The documentation should now be available at `http://localhost:5173`.
For more information on how to work with VitePress, check out its [official website](https://vitepress.dev/).
