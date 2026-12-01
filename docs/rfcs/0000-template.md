# RFC 0000: <Short Title>

- **Status**: Draft | Proposed | Accepted | Implemented | Superseded
- **Author(s)**: <name>
- **Created**: YYYY-MM-DD
- **Target Milestone**: M2a / M2b / M3 / ...

## 1. Problem

What concrete problem or ambiguity does this proposal solve? Why must it be decided now?

## 2. Proposed Semantics

Specify exact syntax, typing/resolution rules, edge cases, and failure behavior.

## 3. Alternatives Considered

Briefly explain rejected designs and the trade-offs behind the chosen approach.

## 4. Compatibility & Migration Impact

Does this break existing `.wf` files, CLI commands, crate APIs, or MSRV?

## 5. Acceptance Tests

List concrete unit, integration, and manual/GPU verification cases required before marking complete.

---

*Core RFC numbering:*
- `0001-reactive-scheduling.md` (implemented: Push-Pull scheduling, per-path causal pruning, unwind safety)
- [0002-wf-style-and-modules.md](0002-wf-style-and-modules.md) (implemented in M2a, covering hex colors, ordered style overlays and bounded module resolution)
- [0003-hot-reload-state-identity.md](0003-hot-reload-state-identity.md) (M2b, covering typed state identity, dependency watching, frame commit and failure recovery)
