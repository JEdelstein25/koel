---
name: verification
description: "Works out how a migration proves the new system behaves like the legacy one, and sets up those checks: side-by-side comparison when both systems run, and offline checks from recorded behavior, ported tests, or contracts when they cannot. Use when setting up or changing a migration's end-to-end checks, or when writing acceptance checks for end-to-end and data tasks."
---

# Migration verification

Give every planner and worker checks that show the new system behaves like the legacy one, and say plainly what they leave unverified. You run after the environment thread reports and before the section planners start, because they write their tasks' acceptance checks from yours. Read the Environment part of the Migration section in `AGENTS.md` for what runs where, and the brief's `goal` for what done means to people.

## Find out first

Answer these from the codebase, its tests, data, and docs, with `path:line` evidence:

- What tests exist, what do they cover, and which could serve as the definition of correct on the target?
- What could show the two systems match: integration tests, sample data, recorded traffic or logs, reports or exports with known output?
- What data can checks use: fixtures, seed scripts, sample-data installers, anonymized dumps?
- Which paths matter most to people: the pages, API calls, jobs, reports, and messages the `goal` names?

Ask people only what the code cannot tell you, such as which reports must match exactly or where production traffic can be recorded.

## Choose how to check

When both systems run, compare them on the same data: replay the requests, pages, exports, and jobs people care about against each, and report differences, ignoring values that change on every run.

When the legacy system cannot run where the new one does, check offline:

- **Recorded behavior.** Capture the legacy system's outputs once wherever it does run, such as a CI job, staging, a person's machine, or production logs, and check the new system against those recordings.
- **Ported tests.** Run the legacy system's own tests, translated to the target, as the definition of correct.
- **Contracts.** Check the new system against the interfaces the legacy one exposes: API specs, message and file formats, database schema.

For each check, say which of these it relies on. What none of them covers is reported as unverified, never as matching.

## Propose, then build

Report to the Space the checks you recommend for the `goal`, what each costs, and what stays unverified. Ask the Space only for what people provide, such as recordings from production or a machine where the legacy system runs, and build the rest meanwhile.

Build the harness, then write into the Environment part of the Migration section in `AGENTS.md` how to run each check, where it runs, and what it leaves unverified. Run every check from a fresh orb and quote the output. Show people the result as well: for a UI, screenshots of the legacy and the new system side by side on the same data; for a backend, an artifact with charts of the compared requests, mismatches, response times, and errors, like a monitoring dashboard. Attach them to your report to the Space. When you stop, report to the Space as `AGENTS.md` describes.

When a worker loads this skill to add a check its task needs, build it the same way and record it in `AGENTS.md`.
