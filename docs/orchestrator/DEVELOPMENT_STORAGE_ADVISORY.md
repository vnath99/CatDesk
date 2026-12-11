# Ordinary development storage advisory

## Owner workflow adoption — November 30, 2026

CatDesk adopts the shared `StorageGovernance/STORAGE_POLICY.md` operating standard in the operator's Codex documents directory. Its `storage_guard.py` supplies task-boundary capacity checks; this repository does not duplicate that tool or add a scanning service. The historical advisory described below remains an advisory and does not implement the new admission policy.

Before substantial build, clone, download or fixture allocation, record task identity, exact write roots, peak additional bytes, retained output, rollback requirements and existing reusable outputs. Run the shared tool's `preflight` with `--owner`, `--task-id`, the corresponding `--peak-gib`, `--retained-gib`, `--rollback-gib` and absolute `--write-root` arguments, and honor its exit status. Record existing reuse opportunities with `--reuse-root`. The December 11 shared policy removes the blanket 50 GiB default reserve. Admission still requires measured free capacity covering the declared peak plus rollback and any separately applicable project reserve; below 100 GiB warns. This launcher supplies no reserve override and verifies the shared zero-default receipt. Ordinary bounded source edits, metadata diagnostics and essential recovery remain eligible; `--lightweight` covers at most 16 MiB of peak plus rollback and is never used for compiler work.

Reuse compatible, owner-serialized Cargo targets and the existing local-target support outside cloud-synchronized storage when already qualified. The existing verification command sets `CARGO_INCREMENTAL=0`; do not create another full target for routine review. Initial review budgets are 20 GiB per reusable target and 50 GiB across compiler caches, with owner attribution required for growth above 10 GiB in 24 hours. These thresholds do not authorize deleting an existing cache.

At task completion, preserve essential outputs and immutable evidence, reconcile generated scopes, retire only verified current-task scratch within its authorized lifecycle, and record retained bytes and background-inclusive free-space readback. Historical caches, shared hardlinks, OneDrive effects, protected releases, symbols needed for rollback, profiles, journals and uncertain outcomes retain their separate clearance requirements. Logical file size and allocated bytes are not proof of physical recovery. Carry unresolved retention holds into the next task's admission.

The CatDesk owner acknowledgment is maintained privately in the shared standard's `owners` directory. It records bounded candidate identities, measured allocation, active-writer limitations and reconstruction requirements. No historical cleanup, production change or broad regression is implied by this adoption.

## Ordinary launcher integration — November 30, 2026

The current source `catdesk-dev-lane.ps1 build` and `verify` require `-StorageBudget`: a four-field hashtable with `taskId`, positive numeric `peakGiB`, numeric `retainedGiB` and numeric `rollbackGiB`. Retained output cannot exceed peak allocation; no default estimate is invented. Set these values from the actual task plan before invoking the facade.

Both the default source target and `-UseLocalTarget` invoke the shared guard as heavy work, with the exact source/target write roots, before compiler execution. Local admission also precedes target, lease and journal creation. Zero advisory threshold cannot disable admission. Neither route forwards a lightweight, lowered-reserve or authorization override. The default route reuses the local-target inherited-environment policy and refuses Cargo configuration that makes the default target uncertain. Non-C volumes remain unqualified by the current shared guard. Read-only `status` and `storage-status` require no build budget.

A nonzero or malformed guard result fails closed. The facade retains its nine-field operation receipt and writes a separate bounded, timestamped admission summary to stderr, excluding private paths and tool exceptions. Retain that summary in the task's existing private evidence record. Failed admission does not create a local-target operation to replay.

| Entry point | Current integration and remaining hold |
| --- | --- |
| `catdesk-dev-lane.ps1 build / verify` | Mandatory shared preflight in current source; declared budgets, fixed source target and existing offline recipes. |
| The same facade with `-UseLocalTarget` | Mandatory preflight before managed state creation; existing physical identity, lease, journal, compiler-owner and uncertain-outcome safeguards remain. |
| `catdesk-dev-local-target.ps1` legacy planner | Existing build/verify refusal remains: execution owner unqualified. No new allocation route enabled. |
| Raw Cargo, release candidate provisioning and CI | Workflow admission only; direct commands are not intercepted. Budget separately before running. CI configuration is unchanged. |
| Reviewed producer and `wake/install.ps1` build/install paths | Named protected-integration hold. Change requires their existing source-bound qualification; frozen installer, producer and release inputs are unchanged. |

Completion accounting remains task-owned. Existing local-target finish/close records and environment restoration are preserved; they do not authorize `cargo clean` or historical cache deletion. No compiler cache is automatically retired by this integration. Carry exact retention holds forward and use the existing owner-specific lifecycle for any newly generated disposable scope.

Qualification uses focused PowerShell mocks, including the real local-engine admission callback, with no Cargo or native filesystem fixture. A bounded real shared-guard check refused the default compiler route at low capacity while Cargo was intercepted and never reached. This establishes source-launcher admission only, not a build, protected release, installed Web acceptance or automatic cleanup. Use `test-catdesk-dev-lane-admission.ps1` for the focused gate matrix.

## Historical source advisory

Source-only command, added November 3, 2026:

```powershell
.\scripts\catdesk-dev-lane.ps1 storage-status
.\scripts\catdesk-dev-lane.ps1 storage-status -StorageWarningFreeBytes 34359738368
```

The default warning threshold is 64 GiB (68,719,476,736 bytes); the second example uses 32 GiB. A warning is true strictly below the threshold. Zero disables low-space warnings. A negative threshold is invalid input.

This opt-in operation reports one timestamped local-volume snapshot, its volume GUID/root, free and capacity bytes, and the source workspace's default `target` reference path. `effectiveCargoTargetVerified=false`: it does not resolve Cargo configuration, environment overrides, junction destinations or actual build allocation. It issues one volume metadata query and performs no directory scan, compiler invocation, repair, cleanup or scheduling.

`state=AVAILABLE` includes the advisory boolean `warning`. A counter failure or unsupported/ambiguous volume produces `state=UNAVAILABLE`, `warning=null` and a fixed reason without exposing the provider exception. Neither result is permission to delete files or a build/benchmark admission decision. No automatic action follows a warning.

Callers can retain separate snapshots before and after an independently authorized operation. Compare only the same volume identity, and label any free-space difference as **background-inclusive volume change**, never target allocation or storage consumed by that operation alone. Capacity/free counters include concurrent activity.

Compatibility review found the original development receipt contract specifies a fixed field set. Consequently `status`, `build` and `verify` retain their existing receipt fields, command arguments, exception behavior and verification environment restoration. Storage observations are deliberately a separate opt-in command; they are not injected into those existing receipts or failed command paths. No existing historical receipt is rewritten.

Qualification is synthetic source coverage only: focused tests exercise volume failures, threshold boundaries/configuration, legacy source/receipt preservation and verification failure/environment restoration. No real storage facade invocation or Cargo workload was used for this change. The installed canonical scripts/executable and protected reviewed-build worker remain separately qualified versions.

Run the focused synthetic test with an existing supported PowerShell host:

```powershell
.\scripts\test-catdesk-dev-lane-storage.ps1
```

Evidence: `docs/verification/DEVELOPMENT_STORAGE_ADVISORY_SOURCE_2026_11_03.json`.
