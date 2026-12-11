# CatDesk user guide

Updated December 11, 2026 local time. This is the pre-release operating guide for the existing canonical v5 connection. Three uninterrupted installed coding cycles, two-project execution, normal reboot/logon and guarded rollback acceptance are still open. The December 3 recovered cycle remains valid evidence of recovery, rather than an uninterrupted run.

**Check startup.** In PowerShell, change to the canonical installation:

```powershell
Set-Location -LiteralPath 'C:\Users\Volap\OneDrive\Desktop\Projects\CatDesk-codex-loop'
.\catdesk.ps1 status -Workspace (Get-Location).Path
.\catdesk.ps1 autostart status -Workspace (Get-Location).Path
```

The current expected states are READY and AUTOSTART_ENABLED. The existing hidden standard-user monitor survives closure of its launching terminal. Keep the single existing v5 app and Secure MCP connection. Normal reboot/logon recovery still needs its separate acceptance check.

For one bounded diagnostic:

```powershell
.\catdesk.ps1 doctor -Workspace (Get-Location).Path -Human
```

Read the failed layer. A listener, authenticated MCP response, tunnel readiness and a successful tool call from the actual Web conversation prove different things. A stored RUNNING label can be stale. When serving is ready, a single fresh `catdesk_transport_status` call in the affected v5 chat checks that client; it does not authorize project work.

**Register a project once.** Use a verified Git checkout and an unused project ID. The supported operator command shape, run through the qualified controller in the correct serving control workspace, is:

```text
<qualified-controller> operator web project register --project-id <new-project-id> --workspace <absolute-source-workspace> --git-identity <verified-origin>
```

This is an operator template, not a ready-to-paste command. Use the [current project procedure](../CATDESK_IMPORTANT_COMMANDS.md#november-22--recover-a-development-or-disposable-web-workspace-from-github) for controller and control-root selection. A task's isolated execution worktree remains distinct from the registered source checkout.

The existing qualified initializer can create the project's ChatGPT conversation and bind its actual URL, generation and digest. Its December 10 second-project initialization succeeded without manual chat creation. Select CatDesk Local Tunnel v5 once in a manually created new conversation when manual setup is specifically needed. A chat title or an enabled app alone does not establish project identity. Registration and pairing grant no file execution.

**Run assigned work after its installed release is qualified.** The coordinator associates one frozen assignment and scoped execution grant with the registered project and exact request. The assignment specifies the task worktree, allowed files, verification profiles and checkpoint scope. CatDesk provides the scoped task context through its supported bound delivery. Keep credentials local, and do not copy execution keys into other conversations or reports.

In that project's paired chat, ask it to complete the assigned local task, run the assigned verification, create its scoped Git checkpoint and request its task self-Wake. Native Codex delegation is optional and is not part of this acceptance workflow. A queued work-request receipt proves neither file execution nor completion. A missing catalog name is not by itself permission to create a replacement plugin or execute an improvised shell command; use the supported advertised task route and frozen arguments.

At the end of the turn, keep the owned browser open through response completion. CatDesk observes the exact delivered exchange, its completion controls and qualified refreshed-page evidence. A draft, an assistant response-load failure, active generation, target drift and an unknown submission require their distinct guarded outcomes. Confirmed USER-message delivery is never a reason to send another wake when the assistant response fails.

A complete cycle needs native edit and verification records, a matching checkpoint and postimages, an exact SENT self-Wake receipt, completed next-turn observation and correct task closure. The development inventory's optional `--task-project PROJECT --task-id TASK` checks the native record/Git portion only; its PASS does not infer the remaining cycle evidence. A Git checkpoint is local unless a separate granted publication step succeeds. Add `--include-cycle` with the same exact task selection to correlate original/self-Wake receipts, completed response timers and recorded closure. That optional readback still leaves semantic acknowledgement, uninterrupted operation and live acceptance unproven; use the exact native response observer for the answer itself.

**Use multiple projects.** Each chat retains its own registered target, assignment, worktree and receipts. When an eligible project waits behind another execution owner, retain the queued work. Supported yield/resume and quiescence checks control ownership transitions; blocked or uncertain work must retain its audit evidence. Project A's context or grant cannot authorize project B.

**Recover the failed layer.** Preserve the exact error and original task/event IDs. Read-only diagnosis and event-bound response observation come before any replay decision. The existing no-send reconciliation can prove a previously unknown original submission and completion; it does not authorize another USER message. Browser text is not a native execution receipt.

When diagnosis identifies an eligible local serving failure, the established release-only recovery command is:

```powershell
.\catdesk.ps1 recover -Workspace (Get-Location).Path
```

Use it under the current lifecycle/release authority and active-work safeguards. It is not a reason to restart a healthy daemon after a Web UI timeout. Missing or damaged authority requires reconciliation. Signing, installation, root migration and guarded rollback use their current reviewed release procedure; retain the previous verified release and original transaction. Historical one-time bootstrap/selection commands and expired signatures are audit evidence, not routine startup instructions.

See [important commands](../CATDESK_IMPORTANT_COMMANDS.md), [current handoff](../CATDESK_PROJECT_HANDOFF.md) and [release and recovery](architecture/CATDESK_RELEASE_AND_RECOVERY.md). The formatter promotion and compatible automatic self-Wake release remain prerequisites for new uninterrupted installed acceptance; this guide supplies no execution or release approval.