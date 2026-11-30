# Ordinary development storage advisory

## Owner workflow adoption — November 30, 2026

CatDesk adopts the shared `StorageGovernance/STORAGE_POLICY.md` operating standard in the operator's Codex documents directory. Its `storage_guard.py` supplies task-boundary capacity checks; this repository does not duplicate that tool or add a scanning service. The historical advisory described below remains an advisory and does not implement the new admission policy.

Before substantial build, clone, download or fixture allocation, record task identity, exact write roots, peak additional bytes, retained output, rollback requirements and existing reusable outputs. Run the shared tool's `preflight` with `--owner`, `--task-id`, the corresponding `--peak-gib`, `--retained-gib`, `--rollback-gib` and absolute `--write-root` arguments, and honor its exit status. Record existing reuse opportunities with `--reuse-root`. The standard reserve is 50 GiB, warnings begin below 100 GiB, and heavy allocation below 50 GiB requires a separately authorized exact budget. Ordinary bounded source edits, metadata diagnostics and essential recovery remain eligible; `--lightweight` covers at most 16 MiB of peak plus rollback below the usual reserve. This is an owner workflow requirement; automatic enforcement in every existing launcher has not been established.

Reuse compatible, owner-serialized Cargo targets and the existing local-target support outside cloud-synchronized storage when already qualified. The existing verification command sets `CARGO_INCREMENTAL=0`; do not create another full target for routine review. Initial review budgets are 20 GiB per reusable target and 50 GiB across compiler caches, with owner attribution required for growth above 10 GiB in 24 hours. These thresholds do not authorize deleting an existing cache.

At task completion, preserve essential outputs and immutable evidence, reconcile generated scopes, retire only verified current-task scratch within its authorized lifecycle, and record retained bytes and background-inclusive free-space readback. Historical caches, shared hardlinks, OneDrive effects, protected releases, symbols needed for rollback, profiles, journals and uncertain outcomes retain their separate clearance requirements. Logical file size and allocated bytes are not proof of physical recovery. Carry unresolved retention holds into the next task's admission.

The CatDesk owner acknowledgment is maintained privately in the shared standard's `owners` directory. It records bounded candidate identities, measured allocation, active-writer limitations and reconstruction requirements. No historical cleanup, production change or broad regression is implied by this adoption.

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
