# Feature title in terms of a user operation

[Guide](README.md) · [Plan](plan.md) · [Contribution workflow](../CONTRIBUTING.md)

Copy the sections below into a new feature chapter or use them to revise an existing chapter. Adjust relative links for the destination. Replace prompts with concrete explanations. See [Graph queries](features/graph-queries.md) for a worked proposal.

## Contract and status

Identify the milestone and whether this is proposed, prototyped or implemented. State the problem, observable result, supported inputs, exclusions and compatibility promise. Link related chapters and list open decisions.

## Cytoscape.js mechanism

Pin a version and link its public API and relevant source symbols. Trace a representative input through the reference code. Identify ordering, defaults, errors and surprising cases. For a Rust-only feature, explain what motivates the new contract.

## Rust mechanism and trade-offs

Trace the same input through Rust modules. Explain data layout, ownership, invariants, lifecycle, cost and invalidation. State what is reused or changed, why, and what evidence would justify revisiting the decision. Link implementation symbols as they land.

## Worked example

Provide prerequisites, a small fixture, a command from a named directory, expected output and an explanation. Include an edge or failure case. Mark prospective API sketches explicitly. Replace sketches with executable examples at implementation.

## Checks and failure diagnosis

Link tests and fixtures. State exact comparisons or justified tolerances. Explain how to isolate an incorrect result. For performance claims give reproduction steps and limits. Record known differences, migrations and unresolved work.
