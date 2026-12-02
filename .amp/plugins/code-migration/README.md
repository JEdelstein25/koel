# code-migration

Skills for running one large end to end code migration from an Amp Space. A Migration Tracker Box is the shared record and dashboard, and threads read and write it through its MCP tools.

Install it by copying this directory into your user or workspace plugins repository. Then ask your Space to start a migration, for example "start a migration of acme/billing from Java 8 to Java 21". The Space starts one intake thread (`code-migration:intake`) in an orb of that repository's project. The intake settles the trunk branch the migration lands on, deploys the tracker, connects its MCP server to the project, commits the Migration section and a copy of these skills (`.amp/plugins/code-migration/`) to the trunk, asks you to add the Space's instructions to the project's Space Instructions, writes the brief and sections with you, and hands off to the Space. From then on every thread in the project loads the skills from the repository and has the tracker's tools, so only the person starting the migration needs it installed.

- How the threads work together: [references/agents-md-section.md](references/agents-md-section.md), which the intake copies into the target repository.
- What the Space does: [references/space-instructions.md](references/space-instructions.md), which you add to the project's Space Instructions.
- What each thread does: one skill per role under [skills/](skills/).
