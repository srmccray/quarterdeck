# Spec Rendering Loop

When asked to render a spec to code, follow this protocol:

## Phase 0: Interface Specification

Before any code generation, dispatch a `contract-writer` agent with the spec directory. It produces `docs/contracts/*.md` — one file per system boundary — defining method signatures, signal declarations, and parameter types derived from the spec. This is the source of truth that all subsequent phases must respect.

**Output**: `docs/contracts/` directory with contract files.

## Phase 1: Skeleton Pass

Dispatch `render-agent` in skeleton mode with:
- The full spec
- The `docs/contracts/` directory as interface reference
- Target project directory

The skeleton pass MUST include:
- All base classes, enums, and autoloads
- `BlessingEffect` base Resource with abstract `apply()/remove()` methods
- `RelicEffect` and `CurseEffect` base Resources (same pattern)
- `BlessingManager`, `CurseManager`, `RelicManager` as dedicated autoloads (not lumped into RunManager)
- A minimal main gameplay scene that instantiates bike + track + HUD (even if stub)
- Domain objects in `scripts/domain/` for engine-independent logic: `blessing_effect.gd`, `relic_effect.gd`, `curse_effect.gd`, `combo.gd`

Wait for completion.

## Phase 2: Contract Tests

Dispatch `contract-writer` agent in test-generation mode with:
- The `docs/contracts/` directory
- The skeleton project directory

It produces 8-10 test files in `tests/unit/contracts/` that mechanically verify:
- Every cross-system method call resolves to an existing method with matching signature
- Every signal connection resolves to a declared signal with correct parameters
- Main gameplay scene can instantiate and wire core systems
- BlessingEffect subclasses exist for each blessing ID in BlessingData

These tests are the machine-checkable spec. The render loop converges when they pass.

## Phase 3: First Audit

Dispatch `render-auditor` with the spec, contracts, and project directory. It writes a gap list JSON (default: `render-audit.json`). The auditor now also runs contract tests and includes failures as `integration` tier gaps.

## Phase 4: Iterate While Gaps Remain

a. Filter the gap list to actionable items (`deps_met: true`).
b. If no actionable items exist but gaps remain, report blocked gaps and stop.
c. Group actionable gaps by tier. Process highest-priority tier:
   `compile_error` > `integration` > `infrastructure` > `depth` > `content` > `polish`
d. Dispatch `render-agent` with the tier's gaps as the work order.
e. For `content` tier only: if gaps are independent files, dispatch multiple render-agents in parallel.
f. After render completes, dispatch `render-auditor` to produce an updated gap list.
g. Compare total gap count to prior pass. If no decrease after 2 consecutive passes, surface for human review and stop.

## Termination

- Gap list empty AND contract tests green = DONE
- Stalled (2 passes, no decrease) = report remaining gaps with blocked_by info

## Invariants

- Every render-agent invocation receives the actual project directory path
- Each pass reads and builds on real artifacts from prior passes — never a cached description
- The `docs/contracts/` files are the single source of truth for cross-system interfaces
- Render agents MUST read contract files before implementing any cross-system method call
