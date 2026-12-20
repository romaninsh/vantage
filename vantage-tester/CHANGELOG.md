# Changelog

## 0.5.0 — 2026-12-19

- Breaking: `Do::Action` gains a field `request: Option<Box<RequestFacts>>`, so an exhaustive match or a struct literal must handle it (`request: None` keeps the old behaviour). In a scenario it is written `do: { action: …, request: { ip, country, headers, cookies } }`, every key optional and no other key allowed. A host gives the action's body those facts as `request`, as if a client sent them. Without it, the body sees an internal request. `RequestFacts` is exported from the crate root.

## 0.4.0 — 2026-12-06

- Breaking: `Do` gains `Workflow(name)`, written `do: { workflow: <name> }`, so exhaustive matches need an arm. The host runs the workflow's passes in the step. A `workflow:` map takes no other key.

## 0.3.0 — 2026-12-03

- Steps take `db:`, a script that installs callbacks on the store for that step only. It is refused without `do:`, and on a scenario (a scenario still refuses unknown keys). `ResolvedStep` gains `db`. A what-if's first step inherits `db:` from the step it replaces, as it does `before:` and `do:`; one left with `db:` but no `do` after inheriting is refused too.
- Breaking: `StepReport` and `StepRun` gain `assumed` (`Assumed { table, id, column, value }`) and `assumed_deletes` (`AssumedDelete { table, id }`). A column a callback set to the value now in the diff moves out of `writes` into `assumed`, and a write left with no columns is dropped. A row a callback deleted moves into `assumed_deletes`. `StepReport` skips either list when empty.
- Requires vantage-memory 5.2.0.

## 0.2.0 — 2026-11-28

- Breaking: `ClockUnit` gains `Seconds`, so exhaustive matches need an arm. The scenario clock
  takes seconds (`+15s`). An unquoted `assert:` item
  containing `: ` (which YAML reads as a map) is refused with a hint to quote the assert.

## 0.1.0 — 2026-11-14

- Scenario file model: `load(root, path)`, `parse`, `ScenarioFile`, `Scenario`, `Step`, `VarDef`,
  `Session`, `Do`, `WhatIf`, `ClockOffset`. Unknown keys are refused; the stored path is
  project-relative and normalised (`..` resolved), and a file outside the root is an error.
- `plan` builds the what-if `Tree`: `extends` resolved, what-ifs anchored at the step naming them,
  first-step inheritance of `clock`, `as`, `before`, `do`, `stub` and `assert`, `Branch::Missing`
  for an unwritten what-if, `Tree::step_count`. Refuses `extends` and what-if cycles, duplicate
  step sentences, a what-if that sets its own `session`, `clock` or `extends`, a step variable
  shadowing a file variable, an empty `fails:`, and Rhai that YAML cut short at ` #` (comments
  skipped). Errors name the file and scenario.
- `ScenarioHost` trait (`load` once per file, `root`, async fallible `fork`, `advance`, `before`,
  `run`, `assert`, `declare`) and `walk`: forks before each what-if and each `fails:` step, runs
  the steps above a what-if once, and reports green, yellow or red with each step's result and
  writes. Harness errors (`StepFailure::harness`) never satisfy `fails:`. After a red step, later
  what-if subtrees are reported with every step not run. Every step, run or not, emits
  `Event::StepFinished`, so a progress counter reaches `FileStarted`'s total.
- `StepReport::who`: who the step ran as, from `Session::label` (`desktop`, or the session's
  values and `@api`: `Marta · manager · south @staff`); absent when no session is named.
- `seed(path, scenario)`: stable FNV-1a seed per root scenario.
- `Report::to_junit`, with a skipped case per unwritten what-if.
