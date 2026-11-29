# Routine source review authorization

The October 25 standing user instruction permits bounded, read-only source
reviews for previously registered and verified project conversations. Use public
source or explicitly authorized private source, preserve native project work,
and never publish secrets. This instruction is not a platform permission bypass.

The first implementation uses exact frozen message batches in the **existing
project WebWork ledger**, `.catdesk/web-work/<project>.json`. There is no second
project registry. Each grant records the action category, exact paired URL,
generation and digest, approval-evidence digest, expiration, message-count and
execution limits. A message records its request ID, event ID, wire digest and
`reviewKey`: a digest of the material review scope (repository, base/head commits
and fixed review template). Do not include timestamps or generated request IDs
in that material scope. A new C-number must not evade an existing review key.

## Supported local operator commands

Use a qualified controller containing this change. Existing installed/selected
versions do not gain these commands merely because source tests pass.

```text
<controller> operator web review authorize --project-id <id> --input-file <grant.json>
<controller> operator web review preflight --project-id <id> --input-file <review.json>
<controller> operator web review run --project-id <id> --input-file <review.json>
<controller> operator web review resume --project-id <id> --input-file <review.json>
<controller> operator web review revoke --project-id <id> --input-file <revoke.json>
<controller> operator web review reconcile --project-id <id> --event-id <existing-submitting-id>
<controller> operator web review diagnose --project-id <id> --event-id <existing-submitting-id>
```

Grant input is `{projectId, authorization}`. `authorization` contains `grantId`,
`category: "READ_ONLY_SOURCE_REVIEW"`, `target: {generation,url,digest}`,
`expiresUtc` (Unix seconds), `maxMessages` (1â€“32), `maxExecutionSeconds` (1â€“180),
`approvalEvidenceSha256` and `messages`. Each message has `requestId`, `eventId`,
`messageSha256`, and `reviewKey`, all immutable. Expiration is at most 31 days
from grant creation. A batch may contain more messages than its allowed count.

Review input is `{projectId, grantId, reviewKey, request}`. `request` is the existing
Web work input: `{projectId, requestId, expectedTargetGeneration,
expectedTargetSha256, taskText}`. Freeze the complete rendered wire payload
before authorizing its digest. `taskText` uses the existing normalization and
1024-byte limit. Revocation input is `{projectId, grantId}`. Revocation preserves
the original grant and every reservation; it cannot be undone by replaying the
grant. It remains available after a target change or rollover quarantine.

## Delivery and recovery

Preflight checks the current paired registry/Wake target, rollover admission,
activation/history cutoff, existing work/events and outstanding response timers.
It refuses changed payloads, destinations, expired/revoked/exhausted grants and
previously reserved requests. It does not launch a browser or grant platform
permission. Only grant creation/revocation writes consent state.

Run reserves a message once under the existing project registration lock, then
publishes its existing stable WebWork event with a typed grant reference. It
uses stopped-host ownership and the shared browser lock for one event only,
with an absolute execution deadline. It never starts the recurring scheduler,
changes Wake control state, or runs native project code. Ordinary Wake scheduling
cannot submit an unsent scoped-review event. Immediately before submission,
the operator rechecks the exact grant, target and payload and durably consumes
the dispatch before Wake commits `SUBMITTING` and sends one acknowledgment.

A failure does not refund the reservation. Explicit `resume` may continue the
same reserved identity only before its durable dispatch-start record, with a
still-valid grant, no conflicting work, no timer and no `SUBMITTING`/`SENT`
delivery. It neither spends another count nor clears attention. Generic work
publication cannot take over an ID listed by a review grant. Inspect the existing work ledger,
Wake delivery, timer and receipt. `SUBMITTING` or an unknown outcome is never
permission to retry. Use existing read-only review observation and supported
reconciliation; retain predecessor history. A confirmed pre-submit failure is
also held for an explicit decision, not automatically resubmitted. Completed
response observation and work resolution remain separate from authorization.

The explicit `reconcile` command handles one existing `SUBMITTING` source-review
event with the host stopped. It checks the current paired target, exact event
and message, and original consumed grant under the existing registry lock. An
expired or revoked grant may prove historical dispatch; it never grants another
send. The existing cooperative adapter reads for an exact persisted receipt,
without typing, pressing Enter, clicking Send or invoking response retry. Its
90-second browser/cleanup budget is absolute. A negative or unavailable read
retains the unknown outcome; `SCOPED_RECONCILE_RECEIPT_UNPROVEN` does not prove
that the message was never submitted.

Only positive receipt evidence permits the existing timer and `SENT` transition.
If no timer existed, its start is the newly verified receipt time; the original
submission-start witness remains unchanged. An I/O failure during these existing
multi-file writes may retain partial positive evidence, which must be inspected
without rollback or resend. Reconciliation does not verify a response, resolve
work, refund a grant or establish production acceptance.

`diagnose` uses the same exact pending-event and historical-dispatch checks but
has no receipt-commit path. With a qualified adapter it compares the saved draft
through the existing text-data reader and legacy layout getter, and reports
fixed classes, bounded counts and agreement flags only. It never returns draft
text or unrelated draft hashes. It cannot establish global message absence,
clear a draft or authorize replay. An unsupported adapter is refused before any
browser starts, preserving older packages and their pending work.

Compatibility: scoped events use the dedicated `source_review` event type,
which old Wake hosts reject instead of treating it as unrestricted work. New
hosts also refuse ordinary submission of these events without the grant callback.
Old ledger files deserialize unchanged and omit the optional
grant field when empty. Older controllers that reject unknown ledger fields
must not write a ledger after grants have been added. Qualify the new controller
before creating live grants; do not silently downgrade that writer. This does
not require replacing the selected browser profile or protected installation.

## Remaining approvals and release authority

Mandatory platform approvals remain mandatory. New/unregistered destinations,
credentials/authentication, protected deletion, external security tests,
financial actions, ownership/binding changes outside an authorized rollover,
and production promotion outside its separately approved scope are not covered.
Existing protected disclosure grants and signed install approvals are unchanged.

Production review validation requires an acknowledged, `COMPLETED_VERIFIED`
record, exact approved contract, attributable post-baseline artifacts, source
remeasurement and a matching build attestation. It does not inherently require
a new ChatGPT Web message. A genuinely independent qualified reviewer can supply
evidence through the existing supported contract path. Local verifier output,
an advisory record, a send receipt or this consent grant must never be relabeled
as independent review or release authority. Existing C208 attestation remains
distinct from newer source and its promotion owner requirement is unchanged.

## November 28 observed standing workflow and source verdict gate

Recorded 2026-11-28T22:45:13.485978+00:00. Routine public-source followups were performed under the
existing standing user instruction in the same verified reviewer conversation.
A new bounded, frozen grant in the existing WebWork ledger recorded that consent;
it did not expand a consumed exact batch or claim a new individual operator
decision. The material review key names genuinely different remaining source
coverage. This does not bypass any platform-required approval.

Native review-start approval is separate. A source change changes its approved
contract hash where the contract requires exact start approval. The current
minimal source received that actual decision before claim. Ordinary followup
message consent supplies neither a native start decision nor a review verdict.

Qualified development source `90f67536` and minimal `bcd48ea8` require, for the
exact `independent-web-source-review` profile, one approved report artifact and
explicit complete cumulative PASS fields tied to the approved contract/source.
Bounded bytes and before/after hashes are checked. Ordinary ACK marks unread=false;
local file-verification PASSED is not independent semantic acceptance. A genuine
INCONCLUSIVE response may complete a Web message, but must not be finalized or
ACKed as passing release authority. Terminal finalization binds report hashes in
the committed snapshot, and producer admission validates that exact authority.

This parser does not authenticate authorship or prove assertions truthful.
Genuine attributable review, contract admission and producer/release safeguards
remain necessary. Other typed/legacy profiles are unchanged. The selected
controller and protected installation have not been upgraded by these source
tests. [Source verdict gate and controlled review evidence](docs/verification/INDEPENDENT_SOURCE_REVIEW_VERDICT_GATE_2026_11_28.json).


## Standing authorization for native review initiation

The November 28 user instruction explicitly asks routine, previously authorized
reviews to proceed without another discretionary decision unless their scope
or effects materially change. Source hash changes still require fresh native
hash binding; they do not by themselves change a report-only review's effects.

The existing direct-ChatGPT validator requires exact approval even when the
general startApprovalRequired flag is false. Keep that guard. An eligible
operator workflow can call the existing autonomy_contract_approve API under
the actual standing user decision, then claim using the existing CAS and
idempotency keys. Do not relabel standing consent as a newly received individual
decision, reuse an old approved hash, or self-approve an independent verdict.

Before using standing consent, verify the existing registered destination and
current generation/digest, authorized source/repository, report-only isolated
write scope, fixed Git inspection commands, no native-model delegation, no
source-edit/publication/install/signing authority, and bounded lease/messages.
Freeze the exact contract and payloads. Preserve the dated user decision and
its scope with the exact contract hash and existing journal/authorization
receipts. Use the existing grant count, expiry, revocation, material review-key,
rollover and unknown-submission checks. Do not introduce another registry.

A new destination, sensitive disclosure, broader write/command scope,
credential action, destructive action or release effect needs its appropriate
separate authority. Mandatory platform approvals remain mandatory. A policy
refusal holds the affected operation; it does not invalidate unrelated work.

This is an operating decision to reuse supported exact-hash approval calls,
not a change to native validation or protected release authority. Genuine
independent PASS, committed source/output snapshots, producer attestation,
promotion checks and installed acceptance remain separate requirements.

## November 29 same-scope initiation qualification

2026-11-29T03:49:06.865025+00:00. A fresh short-workspace binding for unchanged source 78d05a9 passed no-send admission, existing exact-hash native approval and claim under actual standing user authorization. One new frozen message to the same verified reviewer obtained its own genuine unchanged-source judgment; the original contract and reports remained intact. The response was read automatically, 47 reported source blobs matched Git, its COMPLETE message was closed, and the new native record reached COMPLETED_VERIFIED and ACK. No new discretionary user decision, self-authored verdict, copied authority, second connection or relaxed guard was used. Producer attestation, protected promotion and installed acceptance remain separate. Source changes still need exact new hash binding; materially broader effects still need their appropriate authority.

## Bounded exact review inputs

When a review source reader exposes only a limited number of lines, split larger
inputs into explicitly numbered, contiguous pieces that fit that observed limit.
Keep their source commit, Git blob, original ranges and content hashes. Preserve
completed reads and send only the missing coverage. The November 29 reader
inspected only 240 of 458 lines; a separate 218-line tail avoids rereading the
accepted prefix. Input preparation remains inert and supplies no independent
verdict, producer or installation authority.


## November 29 proportional controller followups

The source52 completed-handoff delta and source205 expired-unclaimed-preflight delta each obtained a genuine report-only PASS through one fresh frozen prompt to the same verified reviewer. Existing standing consent supplied scoped message authorization; no new discretionary decision or native review contract was invented. Original failed/inconclusive reports remain preserved. Exact source/blob readback, completion, message closure and independent verdict checks still apply. This qualifies routine initiation, not release confirmation or installed Web acceptance.
