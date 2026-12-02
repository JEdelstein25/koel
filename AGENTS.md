## Migration

Migration Tracker: https://koel-rust-migration--amp.onamp.dev

You are working in https://github.com/jedelstein25/koel, a development fork of https://github.com/koel/koel dedicated to this migration. Make migration changes in this fork, not upstream.

This repository is being migrated: rewrite the full Laravel 13 (PHP) backend on Laravel Rust, the Rust framework Laravel released in beta on December 1, 2026. The Migration Tracker above is the shared record of the brief, the sections, their issues, and the decisions, and the dashboard people read. Every migration thread runs in an orb of this repository's project, which connects the tracker's MCP tools. Call `get_migration` at the start of every turn, because people and other threads change it.

### How the work flows

1. **Intake** (`code-migration:intake`), the only thread the Space starts for a new migration, deploys the tracker and adds this section, writes the brief with people, surveys the codebase, and splits it into sections. It is the only thread where people answer questions directly.
2. **The Space** is people's interface to the migration and coordinates it, following its Space Instructions. It starts every other thread, decides what starts next from the threads' reports, asks people what only they know, and writes the status summaries people read.
3. **The environment thread** (`code-migration:environments`) sets up the repository's orb setup files so every orb builds, tests, and runs both systems, describes the dev stack below, then reports to the Space.
4. **The verification thread** (`code-migration:verification`), started after the environment thread reports, sets up the checks that show the new system behaves like the legacy one, then reports to the Space.
5. **Section planners** (`code-migration:planner`), started after the verification thread reports, each survey one section and write its issues, including the dependencies on other sections' issues, then report to the Space. A planner revises its plan when the Space or a person asks, such as for a blocker inside its section.
6. **Workers** (`code-migration:worker`) each do one issue and report to the Space. A section is done when all its issues are done or won't be done; the worker that closes its last open issue closes it.

Load the skill your first message names before you do anything else. Only the Space starts threads.

### Environment

The environment thread writes here a short description of the dev stack: the commands to build, test, and start each system, the orb services and their ports, and what runs elsewhere. The verification thread writes here how to check the new system against the legacy one and what stays unverified. Every thread takes its commands from here. Change the setup with the `code-migration:environments` skill and the checks with the `code-migration:verification` skill, in the same change as the code that needs it.

### Rules for every thread

- Land every change on the trunk, `master`, this way: push directly once checks pass. Run your checks on the latest trunk before you land a change, and never leave the trunk failing.
- Keep your issue current in the tracker as you work: its status, result, PR, and findings. People read the dashboard; nothing acts on these writes.
- When you stop, whether finished, blocked, or waiting on review, report to the Space thread (`spaceThreadID` from `get_migration`) with `send_thread_message`, so people never have to open your thread. Start with one line that says what happened in plain words, then give what is not done, the decisions you made and why, what you recommend happens next, and the tracker issue (https://koel-rust-migration--amp.onamp.dev/issues/N). For a blocker, also say what it holds up, what you tried, and what is needed from whom.
- Decide what you can: work out the options and tradeoffs and choose the one you recommend. Put each decision in your report and on the issue or section it affects, in its body or as a note with `add_notes`. Ask people only for facts or expertise they alone have: send the question to the Space with its options and your evidence, and keep working on what does not depend on it.
- The "Services" note on the migration says how each service runs during development. Ask the Space instead of changing that yourself.
- Credentials come from Amp secrets and never go into the tracker, a commit, or a report.
