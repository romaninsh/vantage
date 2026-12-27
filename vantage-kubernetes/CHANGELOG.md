# Changelog

## 0.10.0 — 2026-12-26

- A column declared `TimeDelta` reads the API server's durations (`metav1.Duration`, such as `1h30m0s`) as lengths of time. A number in such a column is an error: declare a field that holds seconds, such as `timeoutSeconds`, as an integer.

## 0.9.0 — 2026-11-27

- **Breaking:** kube 5.2 (was 0.99) and k8s-openapi 0.29 (was 0.24). `KubernetesCluster::new`
  takes a kube 5 `kube::Client`, so callers that build their own client must upgrade kube too.
  Clears RUSTSEC-2026-0600 (kube-client 0.99.0). No code change.
- With no `certificate-authority` in the kubeconfig, kube 5 checks the server certificate with
  the OS verifier (rustls-platform-verifier) instead of loading native roots.

## 0.8.2 — 2026-11-26

- Requires vantage-table 6.0.0. No code change.

## 0.8.1 — 2026-11-22

- Cargo.lock refreshed: it lacked vantage-api-pool's dependencies. url 2.5.9, rustls 0.23.46
  and rustls-webpki 0.103.17 clear their advisories. No code change.

## 0.8.0 — 2026-11-22

- **Breaking:** `insert_table_value` returns `Inserted<…>` (vantage-table 5). Kubernetes tables
  still refuse inserts.
- API calls fail `Unavailable` when the API server couldn't be reached (connection, TLS stream,
  timeout) or answered a retryable status (`408`, `429`, `5xx`). Other answers, such as
  `Forbidden` or `NotFound`, are not.
- Requires vantage-api-pool 1.4.0, vantage-core 1.4.0, vantage-dataset 2.0.0, vantage-table 5.0.0,
  vantage-vista 3.0.0.

## 0.7.5 — 2026-11-17

- Lockfile follows the published feedback round-up crates; no code changes.

## 0.7.4 — 2026-11-16

- Requires vantage-table 4.0.0.

## 0.7.3 — 2026-11-14

- A Kubernetes Vista takes `add_order`: the listing is sorted in memory by every column in turn.
  Requires vantage-vista 2.11.0.

## 0.7.2 — 2026-10-31

- Requires vantage-vista 2.6.0. Inside an `atomic` block the Kubernetes vista writes directly and
  is reported as having no transactions.

## 0.7.1 — 2026-10-18

- Requires vantage-table 3.0.0.

## 0.7.0 — 2026-10-14

### Breaking changes

- The shell implements `TableShell` 2.0 and advertises `Order`, `Search`, `Window` and
  `Traverse`: the page-number `fetch_next`, `fetch_page` and `set_page_size` are gone.
- A condition takes `Eq` on a declared column; any other operator is `unsupported(FilterOps)`, and
  an unknown column is an error.
- `set_order` on an unknown column is an error.
- Join traversal is strict. Pods declare `ownerName` and `ownerDeployment`, and replicasets
  declare `ownerName`, as hidden columns, so the deployment and replicaset drills narrow.
- A dotted path into a declared column is refused as `Unimplemented`.
- Quicksearch no longer matches the row id. It is a case-insensitive substring of any cell's
  text, numbers, bools and nested values included.
- Quicksearch reads the columns flagged `Searchable`, or every column when none is (every field
  when the table declares no columns). No column is flagged by default, and a table that declares
  columns no longer searches undeclared fields.
- Ordering ties break on id, and null cells sort last in both directions.

### Other changes

- Vista 2.0 driver cleanup: builds against vantage-vista 2.0.0 and vantage-table 2.0.0.
- `get` and `count` honour the search.
- `fetch_window` slices the listing and sets `total`.

Migration guide: https://vantage-ui.com/book/migration-2.0.html

## 0.6.5 — 2026-10-07

- `ExprDataSource` builds on `vantage_expressions::execute_by_resolving` and `defer_execute`.

## 0.6.4 — 2026-10-04

- Parameters resolve through `vantage_expressions::resolve_param`.

- Vista metadata comes from `Table::vista_metadata`.
- Depends on `vantage-expressions` 1.0.1, `vantage-table` 1.1.1, `vantage-vista` 1.1.1.

## 0.6.3 — 2026-10-03

- `Table::add_computed_column` columns reach the Vista.
- Depends on `vantage-table` 1.1.0, `vantage-vista` 1.1.0.

## 0.6.2 — 2026-10-03

- Depends on `vantage-core` 1.0.0, `vantage-types` 1.0.0, `vantage-expressions` 1.0.0,
  `vantage-dataset` 1.0.0, `vantage-table` 1.0.0, `vantage-vista` 1.0.0, `vantage-cli-util` 0.6.2.

## 0.6.1 — 2026-08-16

- `KubeTableShell` implements `preview_query`, naming the collection it lists and
  reporting that search and ordering are applied to the returned rows rather than
  pushed to the API server.
- **Version:** this crate jumps from 0.1.x to the 0.6 line its dependents already
  require. The old number could never satisfy a `0.6` requirement, so consumers
  silently resolved the registry copy instead of a local path patch.
- `KubeTableShell::preview_query` reports the shell's `page_size`.

## 0.1.2 — 2026-08-12

- **Bug fix:** `KubeTableShell::get_ref_target` resolves relations whose target
  constructor returns a typed table. It went through an entity-typed downcast
  that failed, so a reference field's list of eligible rows came back as an
  error.
- The vantage dependencies carry a `path` next to their version, like
  `vantage-aws` and `vantage-cmd`. This crate sits outside the workspace, so it
  used to build against whatever crates.io last published — a change made here
  and in `vantage-table` in one commit could not compile together. It now builds
  against the sources beside it, and still publishes by version.

## 0.1.1 — 2026-07-23

- `KubeTableShell` implements `get_ref_target` (the bare relation target via the
  factory), matching `get_ref`. Fills the eligible-rows dropdown path that
  previously returned `Unimplemented`.

## 0.1.0 — 2026-06-28

Initial release — a native Kubernetes `TableSource` backend for Vantage,
incubating in the `vantage` repo (workspace-excluded) and publishable to
crates.io. Modeled on `vantage-aws`.

### Added

- `KubernetesCluster` — wraps a `kube::Client` (kubeconfig / in-cluster auth +
  rustls), with a default namespace. Installs the ring crypto provider once.
- Native API access: resources are fetched as raw JSON and run through a
  per-resource **projector** that flattens nested objects, derives array fields
  (`ready` "2/3", restart sums, node addresses), parses quantity strings
  (`"16331752Ki"`, `"250m"`) into numbers, and assigns stable ids + join keys.
- `impl TableSource for KubernetesCluster` with post-fetch filtering, so nested
  and label/owner-derived fields can drive relations.
- Resource models: pods, nodes, namespaces, services, configmaps, secrets,
  events, deployments, replicasets, jobs, and `metrics.k8s.io` node/pod metrics,
  with `with_many` relations (namespace → children, node → pods,
  deployment → replicasets → pods).
- Vista stack: `KubeVistaFactory` + `KubeTableShell` implementing ordering,
  quicksearch and pagination client-side over the materialized listing;
  capabilities advertise count/order/search/page/window. K8s-specific Rhai
  helpers.
- `k8s-cli` example (mirrors `aws-cli`) for listing/filtering/traversing live
  resources.
- minikube + Helm integration-test harness (`scripts/{start,ingress,stop}.sh`)
  and a `.github/workflows/kubernetes.yaml` CI job; integration tests gated by
  `RUN_K8S_INTEGRATION`.

### Notes

- Depends on the crates.io `vantage-*` 0.6 line (no path deps), so its types
  unify with downstream consumers without a `[patch]`.
- Read-only for v1: writes/actions, server-side selector pushdown, and the
  expansion resource set are follow-ons.
