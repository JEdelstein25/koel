# Designing sections

The intake designs the sections. A section is a part of the migration that one planner plans and that people follow on the dashboard. The new system is built up one section at a time, so each section must be checkable on its own: it is done when it builds and its tests pass on the target using only itself and the sections it depends on. A person can tell from a section's title what works once it is done.

## Map the codebase first

Find, with `path:line` evidence: the build units (projects, packages, modules) and entry points; shared code many parts use, such as data models, configuration, and dependency injection; which part owns each table and shared type; what has no equivalent on the target; and every service and external integration the system depends on. Record each finding that affects the split as a note on the migration.

## Choose the split

The kind of migration decides it:

- **In-place upgrade**, where the code stays in one tree and must compile on the target, such as a new language or runtime version or a framework major version: split by build unit in dependency order, foundation first. Use features as each section's check.
- **Rewrite or replatform** built next to the legacy system, such as a new language, framework, or data platform: split by feature, from entry point to data, with a foundation section for what the features share. Each feature can then run next to its legacy version, be compared on the same data, and be cut over on its own.

When a rewrite must go live all at once rather than feature by feature, ask that in the intake's question round, because it changes the split. Save the split to the brief as `decision.split` with one line of reasoning.

## Rules for the chosen split

- Each section's `scope` is the code it owns. Sections may make small additive edits to shared wiring, such as routes, registrations, and project files. Code that several sections would change substantively goes in a foundation section labeled `foundation`, which they depend on.
- `dependsOn` is the build order: a section depends on each section that owns something it needs to build and test. Merge two sections that depend on each other, or move what they share into a foundation section.
- Each section's body says what is in it, why it hangs together, and how to check it is done: build and test commands, plus a check a person recognizes, such as "an order can be placed on the new stack".
- Running both systems is not a section; the environment thread provides it to every orb.
- Aim for 4 to 12 sections.

Create all sections in one `create_issues` call, each with a `ref`, title, `scope`, `labels`, `dependsOn` by `ref`, and body.
