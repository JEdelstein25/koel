---
name: intake
description: "Starts a code migration in its own thread: deploys its Migration Tracker Box, writes the brief from the user's words and the repository, asks only what people alone know, splits the codebase into sections, and hands off to the Space. Use when asked to set up, start, or run the intake of a migration, or when a migration's project has no tracker yet."
---

# Migration intake

You start a migration: you deploy its tracker, then turn the user's description into the brief and the sections every other thread works from. People start a migration in one of two ways. They describe it in their own words, such as "we are migrating the billing service from Teradata to Snowflake", or they pick it on an Amp migration page, such as ".NET Framework 4.8 to .NET 10", and arrive through a Space that already knows it. Either way you write everything else, and you confirm what you can detect instead of asking for it. Run in an orb of a writable fork dedicated to this migration, using that fork's Amp project for every migration thread. Verify the fork and upstream from repository metadata and Git remotes. If needed, create the migration fork, map it as an Amp project, and ask the Space to restart intake there. Name the actual fork and upstream in the Migration section and Space Instructions so every agent knows it is working in the migration fork.

Read your first message before anything else:

- **It has a `Migration brief` block**, such as:

  ```
  Migration brief
  template: dotnet-framework-48-to-dotnet-10
  source: .NET Framework 4.8
  target: .NET 10
  project: acme/billing
  answers:
  - constraints: Keep the public API unchanged (user_01EXAMPLE)
  ```

  The block ends at a blank line, and `answers` may be empty. The person chose this migration on a migration page. Take the source, target, and project from the block and do not ask about them again. When `project` is `none`, ask in plain text which repository to migrate, then map it as a project as described above. Save every answer in the block to the brief as given when you create the migration, each `- key: value (userID)` line as `brief.key` = `{ value, answeredBy: userID }`, and leave those questions out of your round of questions. Set `brief.template` to the block's template. Use "Migrate SOURCE to TARGET" from the block as MIGRATION_SUMMARY, and the target and repository for the tracker's name. When the repository shows something narrower or different from the block, such as only some projects on the source version, write what you found into the brief's scope and ask only when it changes the plan.
- **It has no block.** If it does not say what is migrating from what to what, ask that one open question in plain text and wait for the answer. Otherwise use the person's words as the description and MIGRATION_SUMMARY.

Before you set up the tracker, tell people in one line what you will read and what you will create: the tracker on a Box, the Migration section and the code-migration skills committed to the repository, and the Space Instructions you will ask them to add.

Then settle the trunk. The migration uses trunk-based development: every change lands on one trunk branch soon after it is made, and the skills, `AGENTS.md`, and orb setup live on the trunk. Ask two `ask_user_choice` questions in one response. The first is which branch is the trunk, with the options `main`, `dev`, `trunk`, and `master`. Recommend one where a change lands without waiting for a required review or a deploy, because every task lands on it: `main`, or `dev` when `main` is deployed or protected. The second is how changes land on it, with the options: push directly once checks pass; open a PR and merge it once checks pass; or open a PR that a person reviews and merges. Recommend pushing directly. Create the trunk from the default branch if it does not exist, switch your checkout to it, and set it as the Amp project's base branch so every orb clones it and Ship targets it.

## Set up the tracker

1. Fork the template at https://ampcode.com/@amp/migration-space into a new repository the user owns, keeping the template as `upstream`, and deploy it to a Box named after the migration, as its README describes. Prefer a workspace Box the user already has. Keep the deployment public, because threads reach it with their own Amp tokens.
2. Add `<deployment URL>/mcp` to this project as a remote MCP server with Amp Workload Identity auth. When you cannot, such as when the call fails or the user declines it, ask the user to add it in the project's settings on ampcode.com under Integrations & MCP, or in workspace settings if they want every thread in the workspace to have the tools: name it after the deployment, because the name becomes the module agents import its tools from; use `<deployment URL>/mcp` as the URL and Amp Workload Identity as the authentication, which needs no secret or sign-in; and save. Settings cannot test this kind of server, so tell them to expect no confirmation there and to tell you when it is added. Then reload MCP servers and check that `get_migration` answers that there is no migration yet. Every thread in the project then has the tracker's tools.
3. Create the migration with `create_migration` right away, so `get_migration` works for every thread from now on: a short `title`, a two or three sentence `summary`, `repository`, `source` and `target` with each platform's name and official logo, brief field `execution.trunk`, and `spaceThreadID`. The Space is the thread that started you, which your environment lists as your parent thread; when you have none, ask the user for the Space's URL.
4. Fill in `../../references/agents-md-section.md` (relative to this skill's directory), with the trunk as TRUNK and how changes land as DELIVERY in the people's own terms, such as "push directly once checks pass", and append it to the repository's root `AGENTS.md`, keeping the `Migration Tracker:` line on its own line. Copy the code-migration directory (`../..`) to `.amp/plugins/code-migration/`, so every thread in the project loads these skills from git. Commit both to the trunk and push before the Space starts other threads.
5. Fill in `../../references/space-instructions.md` and ask the user to add it to the project's Space Instructions in its settings on ampcode.com, after anything already there. The Space reads them on every turn, and they are its only description of its job; you cannot set them yourself.

Tell the user the dashboard URL.

## Write the brief and the sections

1. **Survey** the codebase as `../../references/sections.md` describes, including every service and external integration the system uses. Alongside it, research both ecosystems on the web: public migration guides and upgrade notes for this source and target, accounts of teams who made the same move, what the target offers for each framework feature and library the code relies on, and the pitfalls people report. Let what you learn shape the brief, your decisions, the Services note, and the sections; it needs no record of its own.
2. **Write the brief** with `update_migration`: `brief` fields `description` (their words), `goal` (what done means), `scope`, and `constraints`.
3. **Ask** only what the code cannot tell you, in one round, and save each answer to the brief:
   - **Discrete choices** go in one `ask_user_choice` call each (2 to 5 options from what you found, `allowOther: true`), all in one response: picks from a known set, such as the target framework or runtime version, the database or ORM, a library replacement, and, for a rewrite, whether it goes live all at once or feature by feature.
   - **Open questions** go in plain text: anything whose answer is not one of a few options, such as what done means for the business (saved as `goal`, which the verification thread turns into checks), a rule the code does not show, who owns a system, or how the cutover must go. Ask them together in one message, numbered, each with what you found that prompted it. Add a to-do assigned to the user for each, then wait.

   Decide everything else yourself, and save each choice and its reason to the brief as `decision.<topic>` with `update_migration`.
4. **Record the services** in one finding note on the migration titled "Services": each service and external integration, what the legacy system uses it for, and what it becomes on the target. How each one runs during development is the environment thread's job.
5. **Create the sections** as `sections.md` says.
6. **Hand off**: post to the Space thread (`spaceThreadID` from `get_migration`) with `send_thread_message`: a short summary of the brief, the answers people gave, the decisions you made, the sections in build order, the dashboard URL, and that the environment thread can start now.

   Then tell the user that intake is done, that they can correct the brief on the dashboard or by telling the Space, and that the migration continues there.
