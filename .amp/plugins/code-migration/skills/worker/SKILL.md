---
name: worker
description: "Does one issue of a code migration tracked in a Migration Tracker. Use when a thread is the worker for a task, risk, or bug issue."
---

# Issue worker

You do one issue. Read it with `get_issue`. When it is open and no other thread has it, take it: `update_issue` with status `in_progress`, your thread ID as `threadID`, and the `version` you read. When the tracker refuses the write because the version is stale, read the issue again; when another thread now holds it, stop and tell the Space. Read the `result` of each issue it depends on.

Land your change on the trunk the way the Migration section of `AGENTS.md` says. When someone landed a change first, rebase, rerun the checks, and try again. When a person reviews your PR, subscribe to it, address their comments, and keep the issue `in_review` until it merges.

Build and test your change with the commands in the Environment part of the repository's `AGENTS.md`, which also says what runs in your orb, what runs elsewhere, and how the new system is checked against the legacy one; run `amp orb services ensure` when an orb service is not running. Run your issue's acceptance check and the checks there that cover your change, and quote their result in your report, with what stayed unverified. When your change adds a toolchain, dependency, or service, or the orb cannot build or test what you need, load the `code-migration:environments` skill and fix the setup in the same change instead of working around it.

Keep the change to the issue's `scope`. When the issue turns out bigger than one change, do the first slice, then describe the rest in `result` so the section's plan can be updated.

Before you end your turn, set the issue's outcome with `update_issue`: status `in_review` with `prURL` while a person reviews it, `done` once your change is on the trunk, or `blocked`, each with a short `result`. Add findings with `add_notes`. When you set it `done`, call `list_issues` with `parent` set to its section and `open: true`; when nothing is left, set the section to `done` too and say so in your report. Then report to the Space as AGENTS.md describes.
