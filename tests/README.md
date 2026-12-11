# Testing

Witness has two test suites:

| Suite | Location | Run with |
|---|---|---|
| Frontend logic (TypeScript) | `tests/` | `npm test` |
| Backend (Rust) | `#[cfg(test)] mod tests` at the end of each file in `src-tauri/src` | `cargo test` (from `src-tauri/`) |

`npm run test:coverage` prints line and branch coverage for `src/lib`.

## What to test

Tests describe the behaviour a module promises to its callers. Write a test when a
rule matters to a user or to another module: how input is parsed, how limits and
errors are handled, which requests are allowed through scope or TLS checks, what
survives a save and reload.

For each unit under test, cover:

- the main contract with representative input;
- boundaries that change behaviour: empty input, the largest allowed value, one past it;
- malformed or hostile input, and the error the caller receives;
- security rules (scope, credential handling, certificate checks) explicitly.

Do not test:

- private helpers directly when a public function reaches them cheaply. Testing a private
  function is fine when it holds a decision that would otherwise need a full network
  round trip or an external service to exercise;
- the value of a constant, derived trait output, or trivial getters and setters;
- source code as text (regular expressions over `.svelte` or `.rs` files). The one
  exception is `tests/contract/`, which compares declarations across the Rust and
  TypeScript boundary where no shared schema exists;
- exact error messages, unless the message is shown to the user and is part of the contract.

Coverage numbers are a guide to what was missed, not a target.

## Writing a test

**One behaviour per test.** The name states the rule; the body proves it and nothing else.
If a test needs the word "and" in its name, it is usually two tests.

**Arrange, act, assert**, separated by blank lines. Assert only what the name claims:
compare the field that matters, not a whole object that happens to contain it.

**Meaningful data.** Every value in a test should look like real input and carry its
reason for being there. Use reserved domains (`example.com`, `api.example.com`,
`other.example.com`) and documentation addresses (`192.0.2.1`). Name values whose
role is not obvious (`const expiredAt = ...`). Avoid arbitrary dates, jokes, emoji
and placeholder names; when a date or a Unicode string matters, name the constant
after the reason.

**Table-driven cases** when one rule is checked against several inputs. Each case
has a name, and failures report which case failed.

**Deterministic.** No real network, no wall-clock waits, no randomness. Inject a
clock or use mock timers; bind test servers to `127.0.0.1:0`; write files only to
a temporary directory.

**No narration.** Do not add comments that restate the test name or the code. A short
comment is fine when it explains *why* an input is shaped the way it is.

## TypeScript conventions

- Files live in `tests/lib/`, mirroring `src/lib/`: `src/lib/flows/engine.ts` is
  tested by `tests/lib/flows/engine.test.ts`. Cross-cutting checks live in `tests/contract/`.
- Import order: `node:` modules, then `$lib/...`, then `../support/...`.

  ```ts
  import assert from "node:assert/strict";
  import { describe, test } from "node:test";

  import { inspectJwt } from "$lib/jwt";
  ```

- One `describe` per exported function or object, named exactly after it. Test names
  are lowercase sentences in the present tense, without "should":
  `test("returns null when the payload is not JSON", ...)`.
- Use `test`, not `it`. Use `node:assert/strict` only.
- Type-only imports use `import type`. Tests are run with Node's type stripping, so
  enums, namespaces and constructor parameter properties are not available.
- Use `mock.fn()` and `mock.timers` from `node:test` for doubles and time.
- Shared builders (raw HTTP messages, common records) go in `tests/support/`.
- Tests are type-checked by `npm run check`.

## Rust conventions

- Unit tests live in a `#[cfg(test)] mod tests` block at the end of the file they test,
  with `use super::*;`.
- When a file tests more than one unit, group tests in a nested module per unit,
  named after it:

  ```rust
  #[cfg(test)]
  mod tests {
      use super::*;

      mod parse_request {
          use super::*;

          #[test]
          fn rejects_a_request_without_a_host() { ... }
      }
  }
  ```

- Test names are `snake_case` sentences in the present tense, without `test_` or `should`.
- Prefer `assert_eq!` and `assert!(matches!(...))` over `unwrap()` chains when checking
  results; use `.expect("reason")` where setup is expected to succeed.
- Async tests use `#[tokio::test]`.
- Shared fixtures (temporary databases, sample HTTP messages) live in
  `src-tauri/src/test_support.rs`.
- Cases checked by both the Rust and TypeScript implementations live in
  `tests/fixtures/` and are loaded by both suites.
