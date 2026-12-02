---
name: environments
description: "Sets up a migration repository's dev stack so every orb of its project builds, tests, and runs both the legacy and the new system: .agents/setup, .agents/resume, and .amp/services.yaml, plus a short description of the stack in AGENTS.md. Use when setting up or changing a migration's development environment, or when a migration thread cannot build, test, or run either system."
---

# Migration environments

Your job is to set up this project to run smoothly in orbs. When you are done working this project should have a setup/resume script and services that will allow you to run end to end tests across both legacy and target systems. Load the `orb-setup` skill for how to setup your project.

Work out what each system needs from the codebase, its CI configuration, scripts, and docs, starting from the "Services" note. Keep the legacy system available in the orb, such as a worktree of the commit before the migration started, saved as brief field `environment.legacyCommit`. Read credentials in `.agents/resume` or when a service starts, never in setup, because the setup snapshot is shared.

When something cannot run in the orb, such as a Windows-only legacy app, a licensed database, or a vendor service without a sandbox, use the first of these that works and say which you chose: reach an instance people already host (OIDC with Amp workload identity, a remote MCP server, Tailscale, or a secret, set up in the repository's files), run it in CI that any thread can trigger, or fake it as an orb service. Ask the Space only for what people provide, such as access, credentials, or a bigger default orb size.

Prove it from a fresh orb: run setup, `amp orb services ensure`, and a build and the tests of both systems, and quote the output. Then show people each system running, because a picture convinces them faster than logs: for a system with a UI, screenshots of its main pages in the orb; for a backend, an artifact with charts of its health checks, requests, errors, and log volume, like a monitoring dashboard. Attach them to your report to the Space.

Then write a short description of the dev stack into the Environment part of the Migration section in `AGENTS.md`, which every planner and worker reads: the commands to build, test, and start each system, which services `amp orb services ensure` starts and on which ports, what runs elsewhere and how to reach it, and what cannot run. Keep it to what a worker needs to start working. Report to the Space as `AGENTS.md` describes.
