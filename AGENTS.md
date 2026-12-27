# Working in Cytoscapers

Read the [guide](docs/README.md), [plan](docs/plan.md) and [documentation workflow](CONTRIBUTING.md) before changing the library or roadmap.

- Every new plan item and every feature change must add or revise the relevant maintainer explanation in the same change. Use the [feature template](docs/feature-template.md). Link the plan, guide, example and tests. Rewrite obsolete explanations.
- Distinguish upstream behavior, sibling prototypes, proposed designs and implemented Rust. Include a source trace, Rust trade-offs, worked example and verifiable acceptance checks. Keep the original study intact as historical evidence.
- Check local links with `node docs/check-links.mjs`. Follow [the example instructions](docs/examples/README.md) and run relevant implementation tests. Report any checks that could not be run.
