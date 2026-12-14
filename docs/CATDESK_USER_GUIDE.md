# CatDesk user guide

Updated December 13, 2026. Use the existing CatDesk Local Tunnel v5 connection. The [backend promotion](verification/WEB_BACKEND_PROMOTED_2026_12_13.json) and [Web readiness check](verification/WEB_A1_INSTALLED_READINESS_2026_12_13.json) passed. The December 3 cycle required recovery. Three uninterrupted cycles, two-project execution, logon recovery and guarded rollback still need installed verification.

## Check startup

Open ordinary PowerShell 7 in the verified installation root. Leave development checkouts and test profiles separate.

```powershell
$root = (Get-Location).Path
.\catdesk.ps1 status -Workspace $root
.\catdesk.ps1 autostart status -Workspace $root
.\catdesk.ps1 doctor -Workspace $root -Human
```

Look for `READY` and `AUTOSTART_ENABLED`. The standard-user monitor runs without a permanent console. `doctor` reads local metadata. For active protocol checks, run `.\catdesk.ps1 diagnose -Workspace $root` and read the primary layer and gate. A separate `CODEX_CLI` warning concerns optional delegation. The direct Web workflow uses no native Codex model calls.

Check each project without printing the full registry. Keep raw output local.

```powershell
$controller = Join-Path $root 'target\release\catdesk.exe'
$web = & $controller operator web status | ConvertFrom-Json -ErrorAction Stop
if ($LASTEXITCODE -ne 0 -or $web.action -cne 'web_status' -or $web.readOnly -ne $true -or $web.runtimeMode -cne 'INSTALLED_STORE') {
    throw 'Check the controller and serving workspace before continuing'
}
$web.projects | ForEach-Object {
    $queue = $_.rollover.automation
    [pscustomobject]@{
        Project = $_.projectId
        Pair = $_.wake.status
        Stage = $queue.stage
        Reason = $queue.reason
        NextAttemptUtc = $queue.retry.nextAttemptUtc
    }
}
```

Expect `PAIRED` for each configured Web project. Older doctor scripts suggest `operator web projects` or a development login. Use the status command above first. Never switch profiles to work around a failed check.

## Register and pair one project

Use an unused project ID and a verified Git checkout. Run the following **templates** through the qualified controller from the serving control workspace. Substitute the reviewed inputs for this project only. Skip registration for an existing project.

```text
<controller> operator web project register --project-id <id> --workspace <absolute-source-checkout> --git-identity <verified-origin>
<controller> operator web initialize prepare --project-id <id> --intent-id <unique-intent> --input-file <approved-initialization.json>
```

After checking the prepared destination and submission authority, use `operator web initialize execute --project-id <id>` once. Check `operator web initialize status --project-id <id>` and `operator web target read --project-id <id>` locally. Match the actual conversation URL, target generation and digest against the paired Wake entry. Stop on a mismatch or uncertain creation. If manual setup is required, select v5 from the @ menu once in the new chat. Keep a separate conversation, execution worktree and assignment for each project.

## Run and verify a task

1. Specify the change, allowed files, test profile and local checkpoint scope. The coordinator binds one request to the frozen assignment and project. Enable manual self-Wake for that task. Registration alone grants no write access.
2. Deliver the readiness invitation once. A fresh `catdesk_transport_status` result from the paired chat verifies that client. Check the assigned execution route and grant separately.
3. Prepare the private context for the same task. The supported `context-send` step shares the assignment and a scoped execution key with that conversation. Verify the exact destination and permission for that disclosure before sending once. Never paste a key manually or put it in a report.
4. Let the assigned chat apply the edit, run the approved checks, record a scoped Git checkpoint and request its self-Wake using the supplied calls. Keep the general WakeHost stopped during exclusive scoped delivery. Leave the owned browser open through generation, completion and guarded refresh.
5. Check the native file receipts, test result, commit, changed paths and final file hashes. Require `EXACT_USER_MESSAGE_APPENDED`, `SENT` and a completed response timer for the self-Wake. Confirm the next turn acknowledges the same checkpoint and closes the original task. A local checkpoint does not publish to GitHub.

Use a clean linked worktree from the registered project repository. A matching commit in another clone fails `PROJECT_TASK_WORKTREE_IDENTITY_MISMATCH`. Preview and apply one file per patch with a distinct patch ID. Verify the combined diff before a single scoped checkpoint.

For new files, verify absence at the assigned clean base. Use create-only patch previews with an empty old value and stop on drift. A failed read alone cannot establish that a path is safe to create.

For a second project, keep the queued request intact until the existing owner yields or finishes. Verify each project against its own target, Git branch, files and receipts. Never transfer a task key between projects.

Keep linked checkouts locked during assigned work and receipt verification. If a directory disappears, preserve the original branch and record its checkpoint. A recreated checkout can establish Git contents. It cannot establish the old filesystem identity or inherit a task grant. Verify the original journal and registered workspace separately.

## Recover the affected layer

| Observation | Next action |
| --- | --- |
| Recovery preview | From the installed root, run the [read-only plan](../CATDESK_IMPORTANT_COMMANDS.md) using the fingerprint from the current promotion record. A healthy result does not confirm a Web delivery. An unexpected release hash requires reconciliation before recovery. The separate [fallback exercise](verification/WEB_RECOVERY_SLOTS_2026_12_13.json) used isolated copies. |
| Local backend unavailable | Check the existing monitor, listener identity, active operations and rollback authority. For authorized backend-only recovery use `.\catdesk.ps1 recover -Workspace $root -BackendOnly`. Then verify status and authenticated MCP separately. `LOCAL_BACKEND_READY` covers only the backend. |
| Web call fails while the daemon is healthy | Retain the exact error and check the existing tunnel owner and authentication. Avoid restarting a healthy service or creating a new connection. |
| Browser needs attention | Verify ownership and pairing first. For the installed profile use `operator web browser inspect --project-id <id>` when eligible. For confirmed authentication expiry use `operator web browser login-preflight --project-id <id>` before the bounded `login` procedure. Sign in only in the browser. |
| AWAITING_TARGET with WEB_TARGET_WAKE_CONFIG_BUSY | A configuration writer held the target lock. Let the scheduler finish its bounded admission checks. Do not rebind or resend. [Second-read correction](verification/WEB_MANUAL_WAKE_ADMISSION_2026_12_13.json) is development-only. |
| A self-Wake reaches the generation deadline | [Development only](verification/WEB_AUTO_RECEIPT_2026_12_13.json). With both automatic manual Wake and automatic observation enabled, CatDesk can make one registered receipt check. A SENT result with an observing timer means the reply is still unverified. Do not send again or close the task on that evidence. |
| WEB_TASK_MANUAL_WAKE_DELIVERY_HELD after rollback | Preserve the original delivery and expiry evidence. If the previous version cannot validate a proof-bound expiry, restore a [compatible reviewed reader](verification/WEB_CONTINUATION_CUMULATIVE_2026_12_14.json) through guarded promotion. Do not change the owner label or resend. |
| Wake recovery reports a bounded helper output drain timeout | Check the live owner and intended state before acting. An earlier host may have started successfully. Preserve any receipts and pending delivery. Do not repeat start or resend. [Windows recovery fix](verification/WAKE_CONDITIONAL_OWNER_2026_12_14.json) is qualified in isolation only. |
| A queued self-Wake shows AWAITING_QUIESCENCE | [Development only](verification/WEB_QUEUED_WAKE_TIMER_2026_12_13.json). The previous coding reply may still be pending. Both automatic manual Wake and observation must be enabled for the same conversation. The scheduler can check that reply within the original timer budget. Wait for a separate delivery receipt before treating the Wake as sent. |
| Self-Wake appears delayed | Check the task journal, stage, reason and retry time. The installed scheduler can report `PROJECT_TASK_ARCHIVE_UNAVAILABLE` before the first call. The [development correction](verification/WEB_SELF_WAKE_JOURNAL_WAIT_2026_12_13.json) waits with `AWAITING_TASK_JOURNAL`. Keep the original schedule intact. |
| Prior turn blocks a queued self-Wake | For [this verified case](verification/WEB_TIMERS_AND_SCOPED_REVIEW_2026_12_13.json), first distinguish the coding event from the queued Wake. A scoped assigned submission stuck at `SUBMITTING` needs exact no-send `review reconcile-submission`. Independent reviews use `review reconcile`. Only after `SENT`, use the qualified `operator web review reobserve` command on the coding event. Preserve any active generation, ambiguous evidence or mismatched target. Leave delivery to the existing scheduler. |
| Claimed Wake expired | Preserve the delivery, queue and draft. Never resend that event. The follow-up development path binds the exact pre-submit refusal and preserves its original bytes. It leaves the task open and cannot create a receipt. Any evidence of submission requires reconciliation instead. [Expiry evidence](verification/WEB_EXPIRY_BOUNDARY_2026_12_13.json) |
| Manual Wake timed out | Preserve the exact task, event and target. For `SUBMITTING` use the registered operator `review reconcile-submission` once. A committed receipt proves delivery only. For `SENT` use `review reobserve`, then `review read` to verify the answer against the checkpoint. If the assistant is absent, leave the task open and continue another project. [B4 evidence](verification/WEB_PAIRING_MAINTENANCE_2026_12_13.json) |
| Unknown delivery or failed response | Preserve the event, request, draft and receipts. Use no-send reconciliation and the exact response observer. Never resend a delivered USER message to repair an assistant failure. |

Full-stack `start` or `recover` can start the general Wake owner. Use them only when that transition is intended and no exclusive work is pending. Keep signing, installation and rollback on the existing reviewed release path.

[Operator commands](../CATDESK_IMPORTANT_COMMANDS.md) | [Project handoff](../CATDESK_PROJECT_HANDOFF.md) | [Release and recovery](architecture/CATDESK_RELEASE_AND_RECOVERY.md)
