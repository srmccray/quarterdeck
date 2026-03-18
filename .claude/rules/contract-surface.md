# Contract Surface

## What Is a Contract Surface?

A contract surface defines the public interface between bounded contexts in the project. It specifies type definitions, trait signatures, and function signatures that systems use to communicate.

## Location

`docs/contracts/` in the project root, one file per system boundary.

## File Format

Each contract file uses this structure:

```
# [Context Name] Contracts

## Types Produced

- `TypeName { field: Type, ... }` — produced by [module] when [condition]

## Traits / Interfaces

- `TraitName::method(param: Type) -> ReturnType` — implemented by [modules]

## Public Functions

- `module::function(param: Type) -> ReturnType` — [description]

## Expected Consumers

- [Which bounded contexts consume these types / call these functions]
```

## System Boundaries

| Contract File | Covers |
|--------------|--------|
| `agent_core_contracts.md` | `CoreEvent` types, `CoreEventPayload` variants, `ToolStats`, `Turn`, `Session` — the data shapes the agent produces |
| `agent_adapter_contracts.md` | Adapter-to-core interface: `EventNormalizer` trait, `FileReference`, hook payload shapes |
| `delivery_contracts.md` | Agent-to-server boundary: outbox payload shape, `POST /api/v1/events` request/response, batch semantics, idempotency key format |
| `classification_contracts.md` | `Classifier` trait, `AgentClassification`, `ServerClassification`, `ClassificationMethod` enum, scoring function signatures |
| `intelligence_contracts.md` | Intelligence query function signatures, response types, consent-gating behavior |
| `identity_contracts.md` | `AuthenticatedUser`, `JwksCache` public API, role enum, `RequireManager`/`RequireAdmin` guard behavior |
| `dashboard_api_contracts.md` | OpenAPI-derived TypeScript types, fetch wrapper signatures, auth token flow |

## Rules

1. Contracts are derived from the SPEC, not from code. The spec defines what the interface should be.
2. When code and contracts disagree, the contract wins. Fix the code.
3. Implementing agents MUST read the relevant contract file before writing any cross-context function call or type reference.
4. The auditor verifies contract compliance mechanically (method exists, signature matches).
5. Contract tests provide machine-checkable verification of cross-context interfaces.
