# Maintaining Cytoscapers and its guide

A change is complete when a maintainer can explain it, run an example and find the test that protects it. Documentation evolves in the same change as the plan or implementation. The [guide](docs/README.md) is the reading order. Keep the original HTML and PDF study as historical evidence.

## When proposing a feature

1. Give the change a place in the [plan](docs/plan.md). Describe the user problem, prerequisites, scope, acceptance checks and documentation deliverable. Add a milestone only when the existing ones do not fit.
2. **Update the relevant chapter immediately.** For a new topic, copy the [feature template](docs/feature-template.md) to `docs/features/<topic>.md`. Label it proposed, link it from the plan and guide, and link back. For an extension, rewrite the existing explanation so readers find one current account.
3. Identify the reference version, source mechanism and observable behavior. Describe the Rust alternative and why it is worth maintaining. For Rust-only work, state the new contract and why a Cytoscape comparison does not apply.
4. Include a small input and expected output. Run the reference wherever practical. Label unimplemented Rust snippets as sketches and state what remains unverified. A proposal can have open questions. Record the test or measurement that would resolve them.

## When implementing or changing behavior

- Replace design sketches with working code and a runnable example. Link the actual module, public symbol, fixture and regression test. Put API preconditions, errors and a minimal example in rustdoc when an API exists.
- Trace a normal operation across components. Describe ownership, lifetimes, ordering, invariants, invalidation, failure paths and complexity where relevant. Include at least one boundary case.
- Revise the upstream comparison, architecture and dependent chapters if their explanations changed. Record intentional divergences and migration steps. For a removal, delete obsolete instructions and repair links.
- Update the plan status and guide index together. Keep the root overview accurate. Fixes within an existing contract can update its example or troubleshooting section directly.
- When adapting upstream source, record the exact upstream file and version and preserve applicable attribution with the implementation.

## Review before merging

- [ ] The plan, guide and chapter link to one another. Each claim distinguishes reference, prototype, proposal and implementation.
- [ ] A reader can reproduce the example from the stated starting directory, including expected results and prerequisites.
- [ ] Behavior changes have a passing regression test. The chapter explains how a mismatch would be diagnosed.
- [ ] Measurements include workload, hardware, runtime, method and uncertainty. Any unsupported case or remaining limitation is visible.
- [ ] Run `node docs/check-links.mjs` and [the reference examples](docs/examples/README.md) from the project root. As the workspace lands, also run the affected Rust, rustdoc and browser tests.

The link check covers local Markdown links and simple heading fragments. It reports absent sibling projects separately so a standalone checkout stays usable. Review external references, numerical claims and example meaning by hand.

## Where information belongs

| Question | Authoritative location |
| --- | --- |
| What problem are we solving? | [Recommendation](docs/design.md) |
| What does upstream do? | [Cytoscape.js internals](docs/cytoscape-internals.md) |
| Which subsystem owns this state? | [Rust architecture](docs/architecture.md) |
| What will ship and how will we check it? | [Implementation plan](docs/plan.md) |
| How does one operation work? | [Feature chapters](docs/README.md#follow-a-feature) |
| How do I call it and handle errors? | Public rustdoc and linked [examples](docs/examples/README.md) |
