"""Persistent browser owner; installed beside an immutable reviewed primitives copy.

Rust owns config, events, claims and receipts. This adapter receives one exact
event at a time and cannot submit until Rust acknowledges its durable boundary.
No browser or authentication data is written to diagnostic output.
"""
import contextlib
import importlib.util
import json
import os
import sys
import time
from pathlib import Path

CHANNEL = sys.stdout
ROOT = Path(sys.argv[1])
MAX_BOOTSTRAP_REQUEST_BYTES = 32 * 1024
SOURCE_SNAPSHOT_RESPONSE_BYTES = 64 * 1024
SOURCE_REVIEW_SNAPSHOT_RESPONSE_BYTES = 128 * 1024
BOOTSTRAP_RESPONSE_LIFECYCLE_V1 = True
INITIALIZATION_READBACK_DIAGNOSTICS_V1 = True
INITIALIZATION_READBACK_HOME_ONLY_V1 = True
INITIALIZATION_READBACK_FAILURE_CODES_V1 = True
INITIALIZATION_READBACK_SURFACE_V1 = True
INITIALIZATION_READBACK_TAB_SELECTION_V1 = True
INITIALIZATION_READBACK_NAVIGATION_V1 = True
INITIALIZATION_READBACK_FAILURE_CODES = frozenset({
    "INITIALIZATION_READBACK_USER_UNPROVEN", "INITIALIZATION_READBACK_FIXED_NAVIGATION_UNAVAILABLE",
    "RESPONSE_TARGET_DRIFT", "RESPONSE_USER_DOCUMENT_NOT_HYDRATED", "RESPONSE_STATE_QUERY_FAILED",
    "BOOTSTRAP_INITIALIZATION_ACK_UNVERIFIED", "LOGIN_OR_PROFILE_REQUIRED", "CAPTCHA_OR_SECURITY_CHECK",
    "EXISTING_DRAFT", "BOOTSTRAP_HOME_NOT_READY", "BOOTSTRAP_HOME_HAS_TURNS", "BOOTSTRAP_HOME_DRIFT",
    "BOOTSTRAP_DRAFT_SERIALIZATION_UNVERIFIED", "BOOTSTRAP_RICH_DRAFT_UNVERIFIED", "CHATGPT_NOT_IDLE",
    "RESPONSE_LOAD_ERROR", "RESPONSE_REFRESH_DRAFT_OR_EDITOR_UNPROVEN", "RESPONSE_PERSISTENCE_UNPROVEN",
    "OBSERVATION_UNPROVEN",
    "INITIALIZATION_READBACK_TARGET_TAB_UNPROVEN",
})


def emit(value):
    CHANNEL.write(json.dumps(value, separators=(",", ":")) + "\n")
    CHANNEL.flush()


def read_request():
    line = sys.stdin.buffer.readline(8193)
    if not line:
        raise EOFError()
    if len(line) > 8192 or not line.endswith(b"\n"):
        raise ValueError("invalid request")
    return json.loads(line)


def read_job_request():
    """Allow one bounded handoff only in the explicit bootstrap mode."""
    line = sys.stdin.buffer.readline(MAX_BOOTSTRAP_REQUEST_BYTES + 1)
    if not line or len(line) > MAX_BOOTSTRAP_REQUEST_BYTES or not line.endswith(b"\n"):
        raise ValueError("invalid job request")
    request = json.loads(line)
    if not isinstance(request, dict) or (not any(request.get(kind) is True for kind in
            ("bootstrap", "bootstrapProbe", "bootstrapDraftInspect", "bootstrapDraftArchive",
             "bootstrapDraftRepair", "bootstrapQuarantineInspect", "initializationReadback")) and len(line) > 8192):
        raise ValueError("invalid job request")
    return request


def load_primitives():
    path = Path(__file__).resolve().parent / "wake_bridge.py"
    spec = importlib.util.spec_from_file_location("wake_primitives", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def prepare_cdp_target(bridge, sb, url):
    """Open the exact target through the proven CDP smoke path.

    A healthy already-active CDP page may navigate itself directly. A fresh
    SeleniumBase context enters CDP mode on the exact protected URL in one
    operation; do not add a UC warm-up first, because that double transition
    can leave ChatGPT HOME selected even when both calls return successfully.
    """
    cdp = getattr(sb, "cdp", None)
    direct_get = getattr(cdp, "get", None) if cdp is not None else None
    if callable(direct_get):
        emit({"stage": "CDP_REUSE_BEGIN"})
        try:
            direct_get(url)
            emit({"stage": "CDP_REUSE_DONE"})
            return cdp
        except Exception:
            pass

    # Match the independently proven CDP smoke path: a fresh
    # SeleniumBase context enters CDP mode directly on the protected target.
    # The previous UC-open -> CDP double transition could leave ChatGPT HOME
    # selected even though each operation individually succeeded.
    emit({"stage": "CDP_ACTIVATE_BEGIN"})
    try:
        sb.activate_cdp_mode(url)
    except Exception as error:
        raise bridge.Attention("BROWSER_SESSION_UNAVAILABLE") from error
    emit({"stage": "CDP_ACTIVATE_DONE"})
    cdp = getattr(sb, "cdp", None)
    if cdp is None:
        raise bridge.Attention("BROWSER_SESSION_UNAVAILABLE")
    return cdp


def attempt(bridge, sb, event, target, *, cooperative=False):
    url = bridge.canonical_conversation_url(target["url"])
    if url != target["url"] or bridge.digest(url) != target["digest"]:
        raise bridge.Attention("TARGET_IDENTITY_MISMATCH")
    if event["targetGeneration"] != target["generation"]:
        raise bridge.Attention("TARGET_GENERATION_STALE")
    record_id, message = event["eventId"], event["message"]
    typed_message = bridge.keyboard_safe_message(message)
    sink = bridge.CdpSink(url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, url)
    emit({"stage": "TARGET_OPEN"})
    def readiness_observer(route, reason):
        emit({"stage": "READINESS_OBSERVED", "route": route, "reason": reason})
    cdp = sink.wait_for_page_readiness(sb, cdp, observer=readiness_observer)
    emit({"stage": "PAGE_READY"})
    sink.wait_for_idle(cdp, sink.ui_timeout)
    emit({"stage": "CHAT_IDLE"})
    sink.pre_typing_ready(cdp)
    emit({"stage": "PREWRITE_READY"})
    message_digest = bridge.digest(bridge.normalize_message(message))
    prior = sink.pre_submit_receipt_snapshot(cdp, message)
    emit({"stage": "RECEIPT_BASELINE_READY"})
    sink.best_effort_present_browser(cdp)
    sink.pre_typing_ready(cdp)
    emit({"stage": "PREWRITE_CONFIRMED"})
    # CDP text entry itself can synthesize Enter. The parent must persist its
    # uncertain-submission boundary before the first possible browser write.
    emit({"stage": "BEFORE_SUBMIT"})
    if read_request() != {"submit": True}:
        raise bridge.Attention("SUBMISSION_NOT_AUTHORIZED")
    if not sink.exact(cdp.get_current_url()):
        raise bridge.Attention("TARGET_IDENTITY_MISMATCH")
    sink.pre_typing_ready(cdp)
    # Carry the exact validated selector through typing and the native-Enter
    # fallback; alternate ChatGPT composers need not expose bridge.EDITOR.
    editor_selector = sink.editor_selector(cdp, prevalidated=True)
    sink.insert_empty_conversation_draft(cdp, typed_message)
    if bridge.normalize_message(sink.text(cdp)) != bridge.normalize_message(message):
        raise bridge.Attention("TYPING_NOT_CONFIRMED")
    send_selector = sink.wait_for_send_control(cdp, 20)
    if not sink.exact(cdp.get_current_url()):
        raise bridge.Attention("TARGET_IDENTITY_MISMATCH")
    if bridge.normalize_message(sink.text(cdp)) != bridge.normalize_message(message):
        raise bridge.Attention("TYPING_NOT_CONFIRMED")
    if not sink.exact(cdp.get_current_url()):
        raise bridge.Attention("TARGET_IDENTITY_MISMATCH")
    if bridge.normalize_message(sink.text(cdp)) != bridge.normalize_message(message):
        raise bridge.Attention("TYPING_NOT_CONFIRMED")
    send_selector = sink.wait_for_send_control(cdp, 5)
    sink.smoke_path_submit(cdp, send_selector, sink.ui_timeout, editor_selector)
    accepted_at = sink.wait_for_submission_accepted(
        cdp, prior, message_digest, message, accept_response_load_error=True
    )
    # Accepted submission starts the passive response timer but is not a
    # durable receipt and cannot transition delivery to SENT.
    emit({"stage": "SUBMISSION_ACCEPTED"})
    # Negotiating the cooperative protocol must not close the owned browser
    # while Stop/Pause remains active. Keep existing native submit/ACK fencing;
    # independent project/tool work does not need this shared browser lease.
    try:
        sink.wait_for_response_completion(
            cdp, message, observer=lambda stage: emit({"stage": stage})
        )
    except bridge.PostSubmitUnknown as error:
        if str(error) != "RESPONSE_LOAD_ERROR":
            raise
        # This exact response is no longer generating. The existing
        # refresh guard still requires a clean composer and no Stop button.
    sink.durable_receipt_round_trip(cdp, completed_response=True)
    outcome = sink.wait_for_persisted_response(cdp, message, allow_load_error=True)
    if outcome not in {"RESPONSE_COMPLETE", "RESPONSE_LOAD_ERROR"}:
        raise bridge.PostSubmitUnknown("RESPONSE_PERSISTENCE_UNPROVEN")
    receipt = sink.confirm_exact_receipt(
        cdp,
        prior,
        message_digest,
        record_id,
        message,
        wall_time=lambda: accepted_at,
    )
    receipt_payload = {
        "schemaVersion": 1, "eventId": receipt.record_id,
        "targetGeneration": target["generation"], "targetDigest": receipt.target_sha256,
        "messageDigest": receipt.message_sha256, "sentUtc": int(receipt.browser_sent_at_unix),
        "evidence": "EXACT_USER_MESSAGE_APPENDED",
    }
    emit({"stage": "USER_MESSAGE_APPENDED", "receipt": receipt_payload})
    if outcome == "RESPONSE_LOAD_ERROR":
        emit({"stage": "SENT_PENDING_RESPONSE", "receipt": receipt_payload,
              "responseError": "RESPONSE_LOAD_ERROR"})
    else:
        emit({"stage": "SENT", "receipt": receipt_payload})


def attention_frame(bridge, error, request=None):
    """Keep the legacy error contract; bind only native pre-input proof."""
    reason = "BROWSER_ATTEMPT_FAILED"
    if isinstance(error, bridge.Attention):
        candidate = str(error)
        if candidate and len(candidate) <= 100 and all(c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789" for c in candidate):
            reason = candidate
    else:
        error_class = "".join(c if c.isalnum() else "_" for c in type(error).__name__.upper())[:48]
        if error_class:
            reason = f"BROWSER_ATTEMPT_{error_class}"
    frame = {"stage": "ATTENTION", "reason": reason}
    proof = getattr(error, "pre_edit_refusal", None)
    if (reason != "CONVERSATION_DRAFT_INSERT_UNVERIFIED_PRE_STRUCTURE"
            or not isinstance(request, dict) or request.get("cooperative") is not True
            or set(request) != {"event", "target", "cooperative"}
            or not isinstance(proof, dict)
            or set(proof) != {"schemaVersion", "nativeInputAttempted", "composerStructure"}
            or type(proof["schemaVersion"]) is not int or proof["schemaVersion"] != 1
            or proof["nativeInputAttempted"] is not False
            or not bridge.valid_composer_structure_diagnostic(proof["composerStructure"])
            or proof["composerStructure"]["reason"] in {
                "PLAIN", "UNAVAILABLE", "EDITOR_UNAVAILABLE", "EDITOR_AMBIGUOUS", "DOCUMENT_LOADING"}):
        return frame
    event, target = request["event"], request["target"]
    if (not isinstance(event, dict) or not isinstance(target, dict)
            or set(target) != {"url", "digest", "generation"}
            or event.get("eventType") != "source_review"
            or not isinstance(event.get("projectId"), str) or not bridge.SAFE_ID.fullmatch(event["projectId"])
            or not isinstance(event.get("eventId"), str) or not bridge.SAFE_ID.fullmatch(event["eventId"])
            or not isinstance(event.get("message"), str) or not event["message"]
            or len(event["message"].encode("utf-8")) > bridge.MAX_USER_MESSAGE_CHARS
            or type(target.get("generation")) is not int or target["generation"] <= 0
            or type(event.get("targetGeneration")) is not int
            or event.get("targetGeneration") != target["generation"]):
        return frame
    try:
        if (bridge.canonical_conversation_url(target["url"]) != target["url"]
                or bridge.digest(target["url"]) != target["digest"]):
            return frame
    except Exception:
        return frame
    frame["preEditRefusal"] = {
        "schemaVersion": 1, "eventId": event["eventId"], "projectId": event["projectId"],
        "targetGeneration": target["generation"], "targetDigest": target["digest"],
        "messageDigest": bridge.digest(event["message"]), "nativeInputAttempted": False,
        "composerStructure": proof["composerStructure"],
    }
    return frame


def bootstrap_message_scope(bridge, request, initial):
    """Normalize explicit unbound initialization or the unchanged source target."""
    source = request["source"]
    if initial:
        registration = request.get("registrationDigest")
        if (source is not None or not isinstance(registration, str) or
                len(registration) != 64 or any(c not in "0123456789abcdef" for c in registration)):
            raise bridge.Attention("BOOTSTRAP_INITIALIZATION_INVALID")
        message = bridge.compose_initialization_message(
            request["projectId"], request["intentId"], registration, request["handoff"])
        return None, {"generation": 0, "digest": registration}, message
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("BOOTSTRAP_REQUEST_INVALID")
    source_url = bridge.canonical_conversation_url(source["url"])
    if (source_url != source["url"] or bridge.digest(source_url) != source["digest"] or
            type(source["generation"]) is not int or not 0 <= source["generation"] < 2**63):
        raise bridge.Attention("BOOTSTRAP_SOURCE_INVALID")
    return source_url, source, bridge.compose_bootstrap_message(
        request["projectId"], request["intentId"], source_url, request["handoff"])


def bootstrap_attempt(bridge, sb, request):
    """Submit exactly one handoff from an empty native New Chat page."""
    cooperative = request.get("cooperative") is True
    initial = type(request.get("bootstrapProtocol")) is int and request["bootstrapProtocol"] == 3
    protocol_v2 = type(request.get("bootstrapProtocol")) is int and request["bootstrapProtocol"] in {2, 3}
    resume_draft = request.get("resumeDraft") if protocol_v2 else False
    resume_progress = request.get("resumeProgress") if protocol_v2 else None
    expected_fields = {"bootstrap", "projectId", "intentId", "source", "handoff"}
    if initial:
        expected_fields.add("registrationDigest")
    if protocol_v2:
        expected_fields.update({"cooperative", "bootstrapProtocol", "resumeDraft"})
        if "resumeProgress" in request:
            expected_fields.add("resumeProgress")
        if (not cooperative or type(resume_draft) is not bool or
                (resume_draft and (not isinstance(resume_progress, str) or
                                   resume_progress not in {"TEXT_ENTRY_AUTHORIZED", "DRAFT_READY"})) or
                (not resume_draft and resume_progress is not None)):
            raise bridge.Attention("BOOTSTRAP_REQUEST_INVALID")
    elif cooperative:
        expected_fields.add("cooperative")
    if set(request) != expected_fields or request["bootstrap"] is not True:
        raise bridge.Attention("BOOTSTRAP_REQUEST_INVALID")
    project_id, intent_id = request["projectId"], request["intentId"]
    source_url, source, message = bootstrap_message_scope(bridge, request, initial)
    typed_message = bridge.keyboard_safe_message(message)
    message_digest = bridge.digest(bridge.normalize_message(message))
    sink = bridge.NewConversationSink(source_url, ROOT / "browser-profile", 30, 20)
    existing_draft = False
    if protocol_v2 and resume_draft:
        # A new adapter process opens the fixed home once to load this profile's
        # saved composer. Never navigate to the source first or clear the draft.
        cdp = prepare_cdp_target(bridge, sb, bridge.NEW_CONVERSATION_HOME)
        observed = sink.wait_home_draft(cdp, message)
        if observed["classification"] == "EMPTY_HOME":
            raise bridge.Attention("BOOTSTRAP_DRAFT_MISSING")
        if observed["classification"] != "EXACT_OWNED":
            raise bridge.Attention("BOOTSTRAP_DRAFT_MISMATCH")
        existing_draft = observed["classification"] == "EXACT_OWNED"
        emit({"stage": "BOOTSTRAP_HOME_READY"})
    elif initial:
        cdp = prepare_cdp_target(bridge, sb, bridge.NEW_CONVERSATION_HOME)
        observed = sink.wait_home_draft(cdp, message)
        if observed["classification"] != "EMPTY_HOME":
            raise bridge.Attention("EXISTING_DRAFT")
        sink.check_empty_home(cdp)
        emit({"stage": "BOOTSTRAP_HOME_READY"})
    else:
        cdp = prepare_cdp_target(bridge, sb, source_url)
        cdp = sink.wait_for_page_readiness(sb, cdp)
        sink.wait_for_idle(cdp, sink.ui_timeout)
        sink.pre_typing_ready(cdp)
        if not sink.exact(cdp.get_current_url()):
            raise bridge.Attention("BOOTSTRAP_SOURCE_DRIFT")
        emit({"stage": "BOOTSTRAP_SOURCE_READY"})
        sink.open_empty_home(cdp)
        emit({"stage": "BOOTSTRAP_HOME_READY"})
        sink.check_empty_home(cdp)
    if protocol_v2:
        emit({"stage": "TEXT_ENTRY_AUTHORIZED", "projectId": project_id,
              "intentId": intent_id, "sourceGeneration": source["generation"],
              "messageDigest": message_digest})
        if read_request() != {"textEntry": True}:
            raise bridge.Attention("TEXT_ENTRY_NOT_AUTHORIZED")
    else:
        # Legacy requests retain their old unknown-outcome behavior. They may
        # never use the v2 draft-resume path after a prior submit checkpoint.
        emit({
            "stage": "BEFORE_BOOTSTRAP_SUBMIT",
            "projectId": project_id,
            "intentId": intent_id,
            "sourceGeneration": source["generation"],
            "messageDigest": message_digest,
        })
        if read_request() != {"submit": True}:
            raise bridge.Attention("SUBMISSION_NOT_AUTHORIZED")
    # After the checkpoint, even a typing exception may have submitted a USER
    # turn. Preserve unknown intent state and reconcile without another send.
    send_authorized = not protocol_v2
    try:
        if not existing_draft:
            sink.check_empty_home(cdp)
        editor_selector = sink.editor_selector(cdp, prevalidated=True)
        if not existing_draft:
            if protocol_v2:
                sink.insert_empty_home_draft(cdp, message)
            else:
                cdp.send_keys(editor_selector, typed_message, timeout=sink.ui_timeout)
        sink.check_typed_home(cdp, message)
        if protocol_v2:
            # Only after the parent's durable text-entry ACK. This native
            # formatting repair preserves text data, is idempotent, and uses
            # no keyboard or send event.
            sink.normalize_owned_home_draft(cdp, message)
        sink.check_plain_home_draft(cdp)
        if protocol_v2:
            emit({"stage": "DRAFT_READY", "projectId": project_id,
                  "intentId": intent_id, "sourceGeneration": source["generation"],
                  "messageDigest": message_digest})
            if read_request() != {"draftReady": True}:
                raise bridge.Attention("DRAFT_NOT_AUTHORIZED")
            sink.check_typed_home(cdp, message)
        send_selector = sink.wait_for_send_control(cdp, 20)
        if send_selector is None:
            raise bridge.Attention("BOOTSTRAP_SEND_CONTROL_MISSING")
        sink.check_typed_home(cdp, message)
        sink.check_plain_home_draft(cdp)
        send_selector = sink.wait_for_send_control(cdp, 5)
        if send_selector is None:
            raise bridge.Attention("BOOTSTRAP_SEND_CONTROL_MISSING")
        if protocol_v2:
            emit({"stage": "SEND_ATTEMPTED", "projectId": project_id,
                  "intentId": intent_id, "sourceGeneration": source["generation"],
                  "messageDigest": message_digest})
            if read_request() != {"submit": True}:
                raise bridge.Attention("SUBMISSION_NOT_AUTHORIZED")
            send_authorized = True
            sink.check_typed_home(cdp, message)
            sink.check_plain_home_draft(cdp)
        sink.smoke_path_submit(cdp, send_selector, sink.ui_timeout, editor_selector)
        sink.latch_issued_url(cdp)
        if protocol_v2:
            # A task-bound observation only: this is not a USER receipt or
            # permission to bind the project, retry, or submit another message.
            emit({"stage": "BOOTSTRAP_DESTINATION_OBSERVED", "projectId": project_id,
                  "intentId": intent_id, "sourceGeneration": source["generation"],
                  "sourceDigest": source["digest"], "messageDigest": message_digest,
                  "destinationUrl": sink.url, "destinationDigest": bridge.digest(sink.url)})
        accepted_at = sink.wait_for_submission_accepted(cdp, 0, message_digest, message)
        emit({"stage": "BOOTSTRAP_SUBMISSION_ACCEPTED"})
        # Cooperative bootstrap has the same owned-browser lifecycle as Wake:
        # keep the generating document open, then refresh and verify persistence.
        # Never turn a failed assistant response into another USER submission.
        sink.wait_for_response_completion(
            cdp, message, allow_retry=False,
            observer=lambda stage: emit({"stage": stage}),
        )
        sink.durable_receipt_round_trip(cdp, completed_response=True)
        sink.wait_for_persisted_response(cdp, message)
        sink.latch_issued_url(cdp)
        receipt = sink.confirm_exact_receipt(
            cdp, 0, message_digest, intent_id, message,
            wall_time=lambda: accepted_at,
        )
        if cooperative:
            # The fresh document must contain exactly the submitted USER
            # turn before the adapter releases the shared browser profile.
            if sink.user_message_digests(cdp) != [message_digest]:
                raise bridge.PostSubmitUnknown("BOOTSTRAP_RECEIPT_SEQUENCE_DRIFT")
        else:
            sink.prove_single_bootstrap_user(cdp, message)
        if receipt.message_sha256 != message_digest or receipt.target_sha256 != bridge.digest(sink.url):
            raise bridge.PostSubmitUnknown("BOOTSTRAP_RECEIPT_MISMATCH")
    except Exception as error:
        error_class = "".join(c for c in type(error).__name__.upper() if c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789")[:40]
        reason = ("BOOTSTRAP_POST_SUBMIT_" if send_authorized else "BOOTSTRAP_PRE_SEND_") + (error_class or "UNKNOWN")
        if isinstance(error, bridge.Attention):
            candidate = str(error)
            if candidate and len(candidate) <= 100 and all(c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ_0123456789" for c in candidate):
                reason = candidate
        emit({"stage": "BOOTSTRAP_UNKNOWN", "reason": reason})
        return
    emit({
        "stage": "BOOTSTRAP_SUBMITTED" if cooperative else "BOOTSTRAP_COMPLETE",
        "receipt": {
            "schemaVersion": 2 if initial else 1,
            "projectId": project_id,
            "intentId": intent_id,
            "sourceGeneration": source["generation"],
            "sourceDigest": source["digest"],
            "destinationUrl": sink.url,
            "destinationDigest": bridge.digest(sink.url),
            "messageDigest": message_digest,
            "sentUtc": int(receipt.browser_sent_at_unix),
            "evidence": "EXACT_USER_MESSAGE_APPENDED",
            "completion": "RESPONSE_PENDING" if cooperative else "RESPONSE_COMPLETED",
        },
    })


def bootstrap_draft_inspect(bridge, sb, request):
    """Classify one saved home draft without typing, clicking, or clearing it."""
    if (set(request) != {"bootstrapDraftInspect", "bootstrapProtocol", "projectId", "intentId",
                         "source", "handoff"} or
            request["bootstrapDraftInspect"] is not True or
            type(request["bootstrapProtocol"]) is not int or request["bootstrapProtocol"] != 2):
        raise bridge.Attention("BOOTSTRAP_DRAFT_INSPECT_REQUEST_INVALID")
    source = request["source"]
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("BOOTSTRAP_DRAFT_INSPECT_REQUEST_INVALID")
    source_url = bridge.canonical_conversation_url(source["url"])
    if (source_url != source["url"] or bridge.digest(source_url) != source["digest"] or
            type(source["generation"]) is not int or not 0 <= source["generation"] < 2**63):
        raise bridge.Attention("BOOTSTRAP_DRAFT_INSPECT_SOURCE_INVALID")
    project_id, intent_id = request["projectId"], request["intentId"]
    message = bridge.compose_bootstrap_message(project_id, intent_id, source_url, request["handoff"])
    expected_digest = bridge.digest(bridge.normalize_message(message))
    sink = bridge.NewConversationSink(source_url, ROOT / "browser-profile", 30, 20)
    controls = []
    try:
        # A fresh SeleniumBase process must activate the fixed home once to
        # load this profile's saved draft. Never open the source or clear text.
        cdp = prepare_cdp_target(bridge, sb, bridge.NEW_CONVERSATION_HOME)
        observed = sink.wait_home_draft(cdp, message)
        if observed["classification"] == "EXACT_OWNED":
            try:
                controls = bridge.CdpSink.cdp_value(cdp.evaluate("""(() => {
                    const editor = document.querySelector('#prompt-textarea, div.ProseMirror[contenteditable="true"]');
                    if (!editor) return [];
                    const scope = editor.closest('form') || editor.parentElement?.parentElement?.parentElement || editor;
                    return Array.from(scope.querySelectorAll('button, [role="button"], input[type="submit"]'))
                        .filter(node => node.getClientRects().length && getComputedStyle(node).visibility !== 'hidden' && getComputedStyle(node).display !== 'none')
                        .slice(-12).map(node => [node.tagName, node.id, node.getAttribute('data-testid') || '',
                            node.getAttribute('aria-label') || '', node.getAttribute('type') || '',
                            Boolean(node.disabled || node.getAttribute('aria-disabled') === 'true')])
                        .map(row => row.map(value => typeof value === 'string' ? Array.from(value).slice(0,48).join('') : value));
                })()"""))
                if not isinstance(controls, list):
                    controls = []
                controls = [row for row in controls[:12] if isinstance(row, list) and len(row) == 6
                            and all(isinstance(item, str) and len(item.encode('utf-8')) <= 192 for item in row[:5])
                            and type(row[5]) is bool]
            except Exception:
                controls = []
    except Exception:
        observed = {"classification": "UNAVAILABLE", "actualDigest": None, "actualBytes": 0}
    payload = {
        "stage": "BOOTSTRAP_DRAFT_INSPECTED",
        "projectId": project_id, "intentId": intent_id,
        "sourceGeneration": source["generation"], "sourceDigest": source["digest"],
        "expectedDigest": expected_digest,
        "actualDigest": observed["actualDigest"], "actualBytes": observed["actualBytes"],
        "classification": observed["classification"],
        "controls": controls,
    }
    while controls and len((json.dumps(payload, separators=(",", ":")) + "\n").encode("utf-8")) > 8192:
        controls.pop()
    emit(payload)


def bootstrap_draft_archive(bridge, sb, request):
    """Archive then clear only a fully owned legacy bootstrap draft."""
    expected_fields = {"bootstrapDraftArchive", "bootstrapProtocol", "archiveRecorded",
                       "projectId", "intentId", "source", "handoff"}
    if (set(request) != expected_fields or request["bootstrapDraftArchive"] is not True or
            type(request["bootstrapProtocol"]) is not int or request["bootstrapProtocol"] != 2 or
            type(request["archiveRecorded"]) is not bool):
        raise bridge.Attention("BOOTSTRAP_DRAFT_ARCHIVE_REQUEST_INVALID")
    source = request["source"]
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("BOOTSTRAP_DRAFT_ARCHIVE_REQUEST_INVALID")
    source_url = bridge.canonical_conversation_url(source["url"])
    if (source_url != source["url"] or bridge.digest(source_url) != source["digest"] or
            type(source["generation"]) is not int or not 0 <= source["generation"] < 2**63):
        raise bridge.Attention("BOOTSTRAP_DRAFT_ARCHIVE_SOURCE_INVALID")
    project_id, intent_id = request["projectId"], request["intentId"]
    message = bridge.compose_bootstrap_message(project_id, intent_id, source_url, request["handoff"])
    message_digest = bridge.digest(bridge.normalize_message(message))
    scope = {"projectId": project_id, "intentId": intent_id,
             "sourceGeneration": source["generation"], "sourceDigest": source["digest"],
             "messageDigest": message_digest}
    sink = bridge.NewConversationSink(source_url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, bridge.NEW_CONVERSATION_HOME)
    observed = sink.wait_home_draft(cdp, message)
    if observed["classification"] == "EMPTY_HOME":
        if not request["archiveRecorded"]:
            raise bridge.Attention("BOOTSTRAP_DRAFT_MISSING")
        emit({"stage": "BOOTSTRAP_DRAFT_ARCHIVED", **scope, "actualBytes": 0})
        return
    if observed["classification"] != "EXACT_OWNED":
        raise bridge.Attention("BOOTSTRAP_DRAFT_MISMATCH")
    actual_text = sink.raw_editor_text(cdp)
    actual_bytes = len(actual_text.encode("utf-8"))
    if (actual_bytes > bridge.MAX_USER_MESSAGE_CHARS or
            bridge.normalize_message(actual_text) != bridge.normalize_message(message)):
        raise bridge.Attention("BOOTSTRAP_DRAFT_MISMATCH")
    sink.check_typed_home(cdp, message)
    ready = {"stage": "BOOTSTRAP_DRAFT_ARCHIVE_READY", **scope,
             "actualBytes": actual_bytes, "actualText": actual_text}
    # The standard adapter protocol reader accepts at most 8 KiB per frame.
    # Refuse a larger private witness before the parent could ACK or clear it.
    if len((json.dumps(ready, separators=(",", ":")) + "\n").encode("utf-8")) > 8192:
        raise bridge.Attention("BOOTSTRAP_ARCHIVE_FRAME_TOO_LARGE")
    emit(ready)
    if read_request() != {"archiveDraft": True}:
        raise bridge.Attention("BOOTSTRAP_DRAFT_ARCHIVE_NOT_AUTHORIZED")
    sink.check_typed_home(cdp, message)
    if sink.raw_editor_text(cdp) != actual_text:
        raise bridge.Attention("BOOTSTRAP_DRAFT_CHANGED")
    sink.clear_archived_home_draft(cdp, message, actual_text)
    emit({"stage": "BOOTSTRAP_DRAFT_ARCHIVED", **scope, "actualBytes": 0})


def bootstrap_draft_repair(bridge, sb, request):
    """Repair only a journal-authorized partial draft; never send or clear it."""
    fields = {"bootstrapDraftRepair", "bootstrapProtocol", "projectId", "intentId",
              "source", "handoff", "expectedRawDigest", "attemptRecorded"}
    if (set(request) != fields or request["bootstrapDraftRepair"] is not True or
            type(request["bootstrapProtocol"]) is not int or request["bootstrapProtocol"] != 2 or
            type(request["attemptRecorded"]) is not bool or
            not isinstance(request["expectedRawDigest"], str) or
            not bridge.SHA256_HEX.fullmatch(request["expectedRawDigest"])):
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_REQUEST_INVALID")
    source = request["source"]
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_REQUEST_INVALID")
    source_url = bridge.canonical_conversation_url(source["url"])
    if (source_url != source["url"] or bridge.digest(source_url) != source["digest"] or
            type(source["generation"]) is not int or not 0 <= source["generation"] < 2**63):
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_SOURCE_INVALID")
    project_id, intent_id = request["projectId"], request["intentId"]
    message = bridge.compose_bootstrap_message(project_id, intent_id, source_url, request["handoff"])
    scope = {"projectId": project_id, "intentId": intent_id,
             "sourceGeneration": source["generation"], "sourceDigest": source["digest"],
             "messageDigest": bridge.digest(bridge.normalize_message(message))}
    sink = bridge.NewConversationSink(source_url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, bridge.NEW_CONVERSATION_HOME)
    observed = sink.wait_home_draft(cdp, message)
    if request["attemptRecorded"]:
        # A saved write attempt can only be reconciled by a complete readback.
        # Never retry replacement, even when the partial draft still matches.
        if observed["classification"] != "EXACT_OWNED":
            raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_RECONCILIATION_UNVERIFIED")
        sink.check_typed_home(cdp, message)
        sink.check_plain_home_draft(cdp)
        emit({"stage": "BOOTSTRAP_DRAFT_REPAIRED", **scope, "reconciled": True})
        return
    if observed["classification"] != "MISMATCH":
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_PREFIX_INVALID")
    actual = sink.raw_editor_text(cdp)
    raw_digest = bridge.digest(actual)
    partial, full = bridge.normalize_message(actual), bridge.normalize_message(message)
    if raw_digest != request["expectedRawDigest"]:
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_CAS_CHANGED")
    if not partial or partial == full or not full.startswith(partial):
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_PREFIX_INVALID")
    sink.check_typed_home(cdp, actual)
    ready = {"stage": "BOOTSTRAP_DRAFT_REPAIR_READY", **scope,
             "actualBytes": len(actual.encode("utf-8")), "actualText": actual,
             "actualRawDigest": raw_digest}
    if len((json.dumps(ready, separators=(",", ":")) + "\n").encode("utf-8")) > 8192:
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_FRAME_TOO_LARGE")
    emit(ready)
    acknowledgement = read_request()
    if (not isinstance(acknowledgement, dict) or set(acknowledgement) != {"repairDraft"} or
            acknowledgement["repairDraft"] is not True):
        raise bridge.Attention("BOOTSTRAP_DRAFT_REPAIR_NOT_AUTHORIZED")
    sink.repair_home_draft(cdp, message, actual)
    sink.check_typed_home(cdp, message)
    sink.check_plain_home_draft(cdp)
    emit({"stage": "BOOTSTRAP_DRAFT_REPAIRED", **scope, "reconciled": False})


def bounded_response_observation(bridge, sink, cdp, message, message_digest,
                                 *, timeout=10, clock=None, sleep=None):
    """Allow fresh-document hydration without opening another browser or sending.

    Every sample retains the exact receipt/target/body checks. A completed
    frame still needs a separated second proof; a remount returns pending.
    """
    clock = clock or time.monotonic
    sleep = sleep or time.sleep
    deadline = clock() + timeout
    unmounted = object()
    unmounted_reason = "RESPONSE_USER_DOCUMENT_NOT_HYDRATED"

    def sample():
        nonlocal unmounted_reason
        try:
            return sink.observe_cooperative_response(cdp, message, message_digest)
        except bridge.Attention as error:
            reason = str(error)
            if reason == "RESPONSE_TARGET_DRIFT":
                current = cdp.get_current_url()
                if not isinstance(current, str) or current not in {
                        "about:blank", "https://chatgpt.com/", "https://chat.openai.com/"}:
                    raise
                # CDP activation can return before navigation/hydration. Only
                # wait: never select, navigate, reload or inspect a foreign chat.
            elif reason != "RESPONSE_USER_DOCUMENT_NOT_HYDRATED":
                raise
            unmounted_reason = reason
            # This is not positive pending/receipt evidence. If the document
            # never mounts, preserve the refusal at the original deadline.
            if clock() >= deadline:
                raise
            return unmounted

    while True:
        stage = sample()
        if stage not in {unmounted, "RESPONSE_PENDING", "RESPONSE_COMPLETE"}:
            raise bridge.Attention("RESPONSE_PROBE_STATE_INVALID")
        if stage == "RESPONSE_COMPLETE":
            sleep(.25)
            stage = sample()
            if stage not in {unmounted, "RESPONSE_PENDING", "RESPONSE_COMPLETE"}:
                raise bridge.Attention("RESPONSE_PROBE_STATE_INVALID")
            if stage is not unmounted:
                return stage
        remaining = deadline - clock()
        if remaining <= 0:
            if stage is unmounted:
                raise bridge.Attention(unmounted_reason)
            return stage
        sleep(min(.5, remaining))


def bootstrap_probe(bridge, sb, request):
    """Observe a persisted bootstrap receipt without sending another USER turn."""
    initial = type(request.get("bootstrapProtocol")) is int and request["bootstrapProtocol"] == 3
    expected = {"bootstrapProbe", "projectId", "intentId", "source", "handoff", "receipt"}
    if initial:
        expected.update({"bootstrapProtocol", "registrationDigest"})
    if set(request) != expected or request["bootstrapProbe"] is not True:
        raise bridge.Attention("BOOTSTRAP_PROBE_REQUEST_INVALID")
    source, receipt = request["source"], request["receipt"]
    if not isinstance(receipt, dict):
        raise bridge.Attention("BOOTSTRAP_PROBE_REQUEST_INVALID")
    project_id, intent_id = request["projectId"], request["intentId"]
    try:
        source_url, source, message = bootstrap_message_scope(bridge, request, initial)
    except bridge.Attention as error:
        if str(error) == "BOOTSTRAP_SOURCE_INVALID":
            raise bridge.Attention("BOOTSTRAP_PROBE_SOURCE_INVALID") from error
        if str(error) == "BOOTSTRAP_REQUEST_INVALID":
            raise bridge.Attention("BOOTSTRAP_PROBE_REQUEST_INVALID") from error
        raise
    message_digest = bridge.digest(bridge.normalize_message(message))
    destination = bridge.canonical_conversation_url(receipt.get("destinationUrl"))
    if (destination != receipt.get("destinationUrl") or destination == source_url or
            receipt.get("schemaVersion") != (2 if initial else 1) or receipt.get("projectId") != project_id or
            type(receipt.get("sourceGeneration")) is not int or
            receipt.get("intentId") != intent_id or receipt.get("sourceGeneration") != source["generation"] or
            receipt.get("sourceDigest") != source["digest"] or
            receipt.get("destinationDigest") != bridge.digest(destination) or
            receipt.get("messageDigest") != message_digest or
            receipt.get("evidence") != "EXACT_USER_MESSAGE_APPENDED" or
            receipt.get("completion") != "RESPONSE_PENDING" or
            not isinstance(receipt.get("sentUtc"), int) or isinstance(receipt.get("sentUtc"), bool) or
            receipt["sentUtc"] <= 0):
        raise bridge.Attention("BOOTSTRAP_PROBE_RECEIPT_INVALID")
    sink_type = bridge.NewConversationSink if initial else bridge.CdpSink
    sink = sink_type(destination, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, destination)
    stage = bounded_response_observation(bridge, sink, cdp, message, message_digest)
    if stage == "RESPONSE_PENDING":
        emit({"stage": "BOOTSTRAP_RESPONSE_PENDING", "projectId": project_id,
              "intentId": intent_id, "destinationDigest": receipt["destinationDigest"]})
    elif stage == "RESPONSE_COMPLETE":
        if initial:
            sink.verify_initialization_ack(cdp, project_id, intent_id,
                                           request["registrationDigest"], message)
        completed = dict(receipt)
        completed["completion"] = "RESPONSE_COMPLETED"
        emit({"stage": "BOOTSTRAP_COMPLETE", "receipt": completed})
    else:
        raise bridge.Attention("BOOTSTRAP_PROBE_STATE_INVALID")


def initialization_readback(bridge, sb, request):
    """Observe one original unknown initialization; no draft/edit/send path."""
    if (set(request) != {"initializationReadback", "projectId", "intentId",
                         "registrationDigest", "handoff", "candidateUrl", "nativeTurnStartedUtc"}
            or request["initializationReadback"] is not True
            or type(request["nativeTurnStartedUtc"]) is not int
            or not 0 < request["nativeTurnStartedUtc"] <= int(time.time())):
        raise bridge.Attention("INITIALIZATION_READBACK_REQUEST_INVALID")
    project, intent, registration = request["projectId"], request["intentId"], request["registrationDigest"]
    message = bridge.compose_initialization_message(project, intent, registration, request["handoff"])
    expected = bridge.digest(bridge.normalize_message(message))
    candidate = bridge.canonical_conversation_url(request["candidateUrl"])
    if candidate != request["candidateUrl"]:
        raise bridge.Attention("INITIALIZATION_READBACK_REQUEST_INVALID")
    sink = bridge.NewConversationSink(None, ROOT / "browser-profile", 30, 20)
    sink.url, sink.destination_url = candidate, candidate
    cdp, phase, tab_observation = None, "NAVIGATION", None
    navigation_observation = None
    def report(stage, failure=None):
        def route(read):
            try:
                value = read()
                return bridge.bounded_route_class(value, candidate) if isinstance(value, str) else "INVALID_ROUTE"
            except Exception:
                return "INVALID_ROUTE"
        frame = {"stage":stage, "schemaVersion":1,
              "projectId":project, "intentId":intent, "registrationDigest":registration,
              "messageDigest":expected, "candidateDigest":bridge.digest(candidate),
              "phase":phase, "driverRoute":route(lambda:cdp.get_current_url()),
              "documentRoute":route(lambda:bridge.CdpSink.cdp_value(cdp.evaluate("location.href")))}
        if failure is not None:
            frame["failureCode"] = failure if failure in INITIALIZATION_READBACK_FAILURE_CODES else "OBSERVATION_UNPROVEN"
        if tab_observation is not None:
            frame["tab"] = tab_observation
        try:
            # Reuse the qualified nine-field reader; it exports only closed
            # Home/login/editor/draft/generation/history categories, no text.
            frame["surface"] = sink.browser_surface_observation(cdp)
        except Exception:
            pass
        try:
            frame["navigation"] = navigation_observation or sink.browser_navigation_observation(cdp)
        except Exception:
            pass
        emit(frame)
    try:
        cdp = prepare_cdp_target(bridge, sb, candidate)
        phase = "INITIAL_OBSERVATION"
        # Never use the pre-write readiness path's blank-shell reload here.
        try:
            bounded_response_observation(bridge, sink, cdp, message, expected)
        except bridge.Attention as error:
            if (str(error) != "RESPONSE_TARGET_DRIFT"
                    or cdp.get_current_url() != bridge.NEW_CONVERSATION_HOME
                    or bridge.CdpSink.cdp_value(cdp.evaluate("location.href")) != bridge.NEW_CONVERSATION_HOME):
                raise
            phase = "TAB_SELECTION"
            def tab_report(value):
                nonlocal tab_observation
                tab_observation = value
            selected = bridge.select_registered_target_tab(cdp, candidate, tab_report)
            if selected == "TARGET_TAB_EXACT":
                # Selecting an existing independently matched tab neither
                # navigates nor changes the Home tab's unknown draft.
                sink.require_response_document(cdp)
                report("INITIALIZATION_READBACK_TAB_SELECTED")
            elif selected == "TARGET_TAB_MISSING":
                phase = "HOME_RECOVERY"
                sink.check_empty_home(cdp)
                sink.check_plain_home_draft(cdp)
                if not callable(getattr(cdp,"get",None)):
                    raise bridge.Attention("INITIALIZATION_READBACK_FIXED_NAVIGATION_UNAVAILABLE")
                cdp = sink.retry_page_readiness(sb, cdp, home_only=True)
                sink.require_response_document(cdp)
                if not sink.exact(str(cdp.get_current_url())):
                    raise bridge.Attention("RESPONSE_TARGET_DRIFT")
                report("INITIALIZATION_READBACK_HOME_RECOVERED")
            else:
                raise bridge.Attention("INITIALIZATION_READBACK_TARGET_TAB_UNPROVEN")
            phase = "INITIAL_OBSERVATION"
            bounded_response_observation(bridge, sink, cdp, message, expected)
        phase = "ORIGINAL_USER_CHECK"
        if not sink.exact(str(cdp.get_current_url())) or sink.user_message_digests(cdp) != [expected]:
            raise bridge.Attention("INITIALIZATION_READBACK_USER_UNPROVEN")
        phase = "COMPLETION"
        sink.wait_for_response_completion(cdp, message, allow_retry=False,
            observer=lambda stage: emit({"stage": stage}))
        phase = "REFRESH"
        sink.durable_receipt_round_trip(cdp, completed_response=True)
        phase = "PERSISTENCE"
        sink.wait_for_persisted_response(cdp, message)
        phase = "ACKNOWLEDGMENT"
        sink.verify_initialization_ack(cdp, project, intent, registration, message)
        phase = "FINAL_USER_CHECK"
        if not sink.exact(str(cdp.get_current_url())) or sink.user_message_digests(cdp) != [expected]:
            raise bridge.Attention("INITIALIZATION_READBACK_USER_UNPROVEN")
    except Exception as error:
        # Diagnose an explicit Home sign-in gate before returning generic
        # navigation uncertainty. This changes only the refusal category;
        # neither the notice nor HTTP status can authorize retry or receipt.
        if (isinstance(error, bridge.Attention) and str(error) in {
                "RESPONSE_TARGET_DRIFT", "INITIALIZATION_READBACK_TARGET_TAB_UNPROVEN",
                "BOOTSTRAP_HOME_NOT_READY"}):
            try:
                navigation_observation = sink.browser_navigation_observation(cdp)
                if (navigation_observation["documentRoute"] == "HOME"
                        and navigation_observation["historyRoute"] == "HOME"
                        and navigation_observation["notice"] == "LOGIN_REQUIRED"):
                    error = bridge.Attention("LOGIN_OR_PROFILE_REQUIRED")
            except Exception:
                pass
        # Driver metadata is not document identity. Read both independently,
        # classify in this process, and emit only the closed structural labels.
        report("INITIALIZATION_READBACK_DIAGNOSTIC", str(error) if isinstance(error,bridge.Attention) else "OBSERVATION_UNPROVEN")
        raise error
    emit({"stage": "INITIALIZATION_READBACK_COMPLETE", "receipt": {
        "schemaVersion": 2, "projectId": project, "intentId": intent,
        "sourceGeneration": 0, "sourceDigest": registration,
        "destinationUrl": candidate, "destinationDigest": bridge.digest(candidate),
        "messageDigest": expected, "sentUtc": request["nativeTurnStartedUtc"],
        "evidence": "EXACT_USER_MESSAGE_APPENDED", "completion": "RESPONSE_COMPLETED"}})


def bootstrap_quarantine_inspect(bridge, sb, request):
    """Read a saved orphan candidate without creating a receipt or any write authority."""
    if (set(request) != {"bootstrapQuarantineInspect", "projectId", "intentId",
                         "source", "handoff", "candidateUrl"} or
            request["bootstrapQuarantineInspect"] is not True):
        raise bridge.Attention("BOOTSTRAP_QUARANTINE_REQUEST_INVALID")
    source = request["source"]
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("BOOTSTRAP_QUARANTINE_REQUEST_INVALID")
    source_url = bridge.canonical_conversation_url(source["url"])
    candidate = bridge.canonical_conversation_url(request["candidateUrl"])
    if (source_url != source["url"] or bridge.digest(source_url) != source["digest"] or
            type(source["generation"]) is not int or not 0 < source["generation"] < 2**63 or
            candidate != request["candidateUrl"] or candidate == source_url):
        raise bridge.Attention("BOOTSTRAP_QUARANTINE_SCOPE_INVALID")
    message = bridge.compose_bootstrap_message(
        request["projectId"], request["intentId"], source_url, request["handoff"])
    expected = bridge.digest(bridge.normalize_message(message))
    sink = bridge.CdpSink(candidate, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, candidate)
    stage = bounded_response_observation(bridge, sink, cdp, message, expected)
    # Pending can mean the document never hydrated. A historical probe has a
    # receipt already, but this diagnostic must independently see the USER now.
    if not sink.exact(cdp.get_current_url()) or sink.document_ready_state(cdp) != "complete":
        raise bridge.Attention("BOOTSTRAP_QUARANTINE_USER_UNPROVEN")
    users = sink.user_message_digests(cdp)
    count, turns_after = sink.trusted_turn_anchor_state(cdp, message)
    if (users.count(expected) != 1 or not users or users[-1] != expected or
            count != 1 or turns_after > 1 or not sink.exact(cdp.get_current_url())):
        raise bridge.Attention("BOOTSTRAP_QUARANTINE_USER_UNPROVEN")
    emit({"stage": "BOOTSTRAP_QUARANTINE_INSPECTED", "projectId": request["projectId"],
          "intentId": request["intentId"], "sourceGeneration": source["generation"],
          "sourceDigest": source["digest"], "candidateDigest": bridge.digest(candidate),
          "messageDigest": expected, "existingUserMessageVerified": True,
          "responseState": stage, "observationOnly": True})


def bounded_source_snapshot(bridge, sink, cdp, *, timeout=10, clock=None, sleep=None,
                            max_message_bytes=None, review_pair=False):
    """Wait in one document for matching complete final message frames.

    A still-incomplete snapshot remains explicitly incomplete at the deadline;
    no reload, retry control, editor operation or submission is permitted.
    """
    clock = clock or time.monotonic
    sleep = sleep or time.sleep
    deadline = clock() + timeout
    previous = None
    while True:
        if not sink.exact(cdp.get_current_url()):
            raise bridge.Attention("SOURCE_SNAPSHOT_SOURCE_DRIFT")
        options = {} if max_message_bytes is None else {"max_message_bytes": max_message_bytes}
        if review_pair:
            options["review_pair"] = True
        snapshot = sink.visible_message_snapshot(cdp, **options)
        if not sink.exact(cdp.get_current_url()):
            raise bridge.Attention("SOURCE_SNAPSHOT_SOURCE_DRIFT")
        messages = snapshot["messages"]
        ready = (messages and messages[-1]["role"] == "ASSISTANT" and
                 all(item["textComplete"] and item["revisionComplete"] for item in messages[-2:]))
        final = [(item["role"], item["text"]) for item in messages[-2:]] if ready else None
        if final is not None and final == previous:
            return snapshot
        previous = final
        remaining = deadline - clock()
        if remaining <= 0:
            if ready:
                # One complete-looking final frame at the deadline has not
                # earned the separated stability proof. Retain its text only
                # as an explicitly incomplete private observation.
                snapshot = dict(snapshot, messages=[dict(item) for item in messages],
                                truncated=True, readinessReason="FINAL_FRAMES_NOT_STABLE")
                for item in snapshot["messages"][-2:]:
                    item.update(textComplete=False, revisionComplete=False, revisionHash=None)
                if "coverage" in snapshot:
                    snapshot["coverage"] = dict(snapshot["coverage"],
                        textIncomplete=sum(not item["textComplete"] for item in snapshot["messages"]),
                        revisionIncomplete=sum(not item["revisionComplete"] for item in snapshot["messages"]))
            return snapshot
        sleep(min(.25 if ready else .5, remaining))


def source_snapshot(bridge, sb, request):
    """Read an exact idle source chat only on an explicit private request."""
    review = request.get("reviewEvent")
    sent = request.get("sentEvent")
    event = review if review is not None else sent
    keys = {"snapshot", "projectId", "source"} | ({"reviewEvent"} if review is not None else set()) | ({"sentEvent"} if sent is not None else set())
    if set(request) != keys or request["snapshot"] is not True or (review is not None and sent is not None):
        raise bridge.Attention("SOURCE_SNAPSHOT_REQUEST_INVALID")
    if event is not None and (
            not isinstance(event, dict) or set(event) != {"eventId", "message", "messageDigest"} or
            not isinstance(event["eventId"], str) or not bridge.SAFE_ID.fullmatch(event["eventId"]) or
            not isinstance(event["message"], str) or not 0 < len(event["message"].encode("utf-8")) <= 2048 or
            bridge.normalize_message(event["message"]) != event["message"] or
            event["messageDigest"] != bridge.digest(event["message"])):
        raise bridge.Attention("SOURCE_SNAPSHOT_REQUEST_INVALID")
    if not isinstance(request["projectId"], str) or not bridge.SAFE_ID.fullmatch(request["projectId"]):
        raise bridge.Attention("SOURCE_SNAPSHOT_REQUEST_INVALID")
    source = request["source"]
    if not isinstance(source, dict) or set(source) != {"url", "digest", "generation"}:
        raise bridge.Attention("SOURCE_SNAPSHOT_REQUEST_INVALID")
    url = bridge.canonical_conversation_url(source["url"])
    if (url != source["url"] or bridge.digest(url) != source["digest"] or
            not isinstance(source["generation"], int) or isinstance(source["generation"], bool) or
            not 0 <= source["generation"] < 2**63):
        raise bridge.Attention("SOURCE_SNAPSHOT_REQUEST_INVALID")
    sink = bridge.NewConversationSink(url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, url)
    cdp = sink.wait_for_page_readiness(sb, cdp)
    sink.wait_for_idle(cdp, sink.ui_timeout)
    if not sink.exact(cdp.get_current_url()) or sink.readiness_reason(cdp) is not None:
        raise bridge.Attention("SOURCE_SNAPSHOT_SOURCE_DRIFT")
    def require_review_turn():
        if event is None:
            return
        count, after = sink.trusted_turn_anchor_state(cdp, event["message"])
        if count == 0:
            raise bridge.Attention("SOURCE_REVIEW_USER_NOT_FOUND")
        if count > 1:
            raise bridge.Attention("SOURCE_REVIEW_DUPLICATE_USER")
        if after == 0:
            # A failed response can lose every assistant-role node. Inspect
            # only the already-proven exact USER exchange using the existing
            # read-only observer; no snapshot, editor action or Retry is valid.
            observe = getattr(sink, "observe_cooperative_response", None)
            if callable(observe):
                failure = None
                try:
                    observe(cdp, event["message"], event["messageDigest"])
                except bridge.Attention as error:
                    allowed = {"RESPONSE_LOAD_ERROR", "RESPONSE_NETWORK_ERROR",
                               "LOGIN_OR_PROFILE_REQUIRED", "RESPONSE_STATE_UNPROVEN",
                               "RESPONSE_SEQUENCE_DRIFT", "RESPONSE_EXPECTED_USER_DUPLICATED",
                               "RESPONSE_USER_REPRESENTATION_MISMATCH"}
                    failure = str(error) if str(error) in allowed else "RESPONSE_STATE_QUERY_FAILED"
                except Exception:
                    failure = "RESPONSE_STATE_QUERY_FAILED"
                if not sink.exact(cdp.get_current_url()):
                    raise bridge.Attention("SOURCE_SNAPSHOT_SOURCE_DRIFT")
                if sink.trusted_turn_anchor_state(cdp, event["message"]) != (count, after):
                    raise bridge.Attention("SOURCE_REVIEW_SEQUENCE_DRIFT")
                if failure is not None:
                    raise bridge.Attention(failure)
                if getattr(sink, "response_observation_reason", None) == "GENERATION_ACTIVE":
                    raise bridge.Attention("CHATGPT_NOT_IDLE")
            raise bridge.Attention("SOURCE_REVIEW_ASSISTANT_NOT_MOUNTED")
        if (count, after) != (1, 1):
            raise bridge.Attention("SOURCE_REVIEW_SEQUENCE_DRIFT")
    require_review_turn()
    snapshot = bounded_source_snapshot(bridge, sink, cdp,
        max_message_bytes=98304 if review is not None else 8192, review_pair=review is not None)
    if event is not None:
        messages = snapshot["messages"]
        pair = messages[-2:]
        if ((review is not None and len(messages) != 2) or len(pair) != 2 or
                [item["role"] for item in pair] != ["USER", "ASSISTANT"] or
                not pair[0]["textComplete"] or
                bridge.normalize_message(pair[0]["text"]) != event["message"]):
            raise bridge.Attention("SOURCE_REVIEW_USER_WITNESS_REQUIRED")
        if sent is not None and len(messages) > 2:
            # This explicit read needs only the proven current pair. Do not
            # return older task contexts/keys from the generic capture window.
            coverage = dict(snapshot["coverage"], returned=2,
                omittedBeforeWindow=max(0,snapshot["coverage"].get("visibleRoleCount",len(messages))-2))
            for field, predicate in (
                    ("identityMissing",lambda m:m.get("identityBasis")=="MISSING"),
                    ("identityUncertain",lambda m:m.get("identityBasis")=="ROLE_TURN_ONLY"),
                    ("revisionIncomplete",lambda m:not m.get("revisionComplete",False)),
                    ("textIncomplete",lambda m:not m.get("textComplete",False))):
                if field in coverage: coverage[field]=sum(predicate(m) for m in pair)
            snapshot = dict(snapshot,messages=pair,coverage=coverage,truncated=True)
        require_review_turn()
        # Optional, closed UI telemetry from the same exact exchange. It is
        # neither an MCP execution receipt nor proof that an absent marker
        # means no tool was attempted. No labels, arguments or call IDs leave.
        tool_diagnostic = {}
        try:
            sink.response_snapshot(cdp, event["message"], diagnostic={},
                                   tool_diagnostic=tool_diagnostic)
        except Exception:
            tool_diagnostic = {}
        require_review_turn()
        if not bridge.valid_tool_marker_diagnostics(tool_diagnostic):
            tool_diagnostic = {"status": "UNAVAILABLE", "reason": "UI_MARKERS_UNPROVEN",
                               "basis": "VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT"}
        snapshot["toolDiagnostics"] = tool_diagnostic
    if snapshot["messages"] and snapshot["messages"][-1]["role"] == "ASSISTANT":
        last = snapshot["messages"][-1]
        normalized = bridge.normalize_message(last["text"]).replace("’", "'").replace("‘", "'").lower()
        if not last["textComplete"] or "this response couldn't load" in normalized:
            snapshot["bodyDiagnostics"] = sink.message_body_diagnostics(cdp)
    if not sink.exact(cdp.get_current_url()):
        raise bridge.Attention("SOURCE_SNAPSHOT_SOURCE_DRIFT")
    payload = {
        "stage": "SOURCE_SNAPSHOT",
        "projectId": request["projectId"],
        "sourceGeneration": source["generation"],
        "sourceDigest": source["digest"],
        "snapshot": snapshot,
    }
    # The private snapshot reader has a separate wire allowance: JSON escaping
    # and identity metadata must not consume the 8 KiB raw-text budget and
    # discard a complete USER witness preceding a complete assistant answer.
    # Ordinary frames and generic context limits stay unchanged; receipt-bound
    # review pair text limits were applied above.
    wire_limit = (SOURCE_REVIEW_SNAPSHOT_RESPONSE_BYTES if review is not None
                  else SOURCE_SNAPSHOT_RESPONSE_BYTES)
    while (len(json.dumps(payload, separators=(",", ":")).encode("utf-8")) + 1 >
           wire_limit):
        messages = snapshot["messages"]
        snapshot["truncated"] = True
        if review is not None:
            # Escaping/metadata may exhaust the bounded review-only wire cap.
            # Retain the exact USER and honestly mark the answer incomplete.
            if len(messages) != 2 or not messages[-1]["text"]:
                raise bridge.Attention("SOURCE_SNAPSHOT_TOO_LARGE")
            answer = messages[-1]
            answer["text"] = answer["text"][:len(answer["text"]) // 2]
            answer.update(textComplete=False, revisionComplete=False, revisionHash=None)
        elif len(messages) > 1:
            del messages[0]
        elif messages and messages[0]["text"]:
            text = messages[0]["text"]
            messages[0]["text"] = text[:len(text) // 2]
            messages[0]["textComplete"] = False
        else:
            raise bridge.Attention("SOURCE_SNAPSHOT_TOO_LARGE")
        coverage = snapshot["coverage"]
        coverage["returned"] = len(messages)
        coverage["omittedBeforeWindow"] = max(0, coverage["visibleRoleCount"] - len(messages))
        coverage["identityMissing"] = sum(item["identityBasis"] == "MISSING" for item in messages)
        coverage["identityUncertain"] = sum(item["identityBasis"] == "ROLE_TURN_ONLY" for item in messages)
        coverage["revisionIncomplete"] = sum(not item["revisionComplete"] for item in messages)
        coverage["textIncomplete"] = sum(not item["textComplete"] for item in messages)
    emit(payload)


def submission_diagnostic_sample(bridge, sink, cdp, message):
    """Reuse the same no-send comparison reader as the bounded observer."""
    return bridge.submission_diagnostic_sample(sink, cdp, message)


def diagnose_submission(bridge, sb, request, *, clock=None, sleep=None):
    """Inspect one ambiguous source review without typing or changing its state."""
    if (set(request) != {"diagnoseSubmission", "event", "target"} or
            request["diagnoseSubmission"] is not True):
        raise bridge.Attention("SUBMISSION_DIAGNOSE_REQUEST_INVALID")
    event, target = request["event"], request["target"]
    if (not isinstance(event, dict) or not isinstance(target, dict) or
            set(target) != {"url", "digest", "generation"} or
            not isinstance(event.get("message"), str) or
            not isinstance(event.get("projectId"), str) or
            not isinstance(event.get("eventId"), str) or
            not bridge.SAFE_ID.fullmatch(event["projectId"]) or
            not bridge.SAFE_ID.fullmatch(event["eventId"]) or
            event.get("eventType") != "source_review" or
            type(target["generation"]) is not int or target["generation"] <= 0 or
            event.get("targetGeneration") != target["generation"] or
            not event["message"] or len(event["message"].encode("utf-8")) > 2048 or
            bridge.normalize_message(event["message"]) != event["message"]):
        raise bridge.Attention("SUBMISSION_DIAGNOSE_REQUEST_INVALID")
    url = bridge.canonical_conversation_url(target["url"])
    if url != target["url"] or bridge.digest(url) != target["digest"]:
        raise bridge.Attention("SUBMISSION_DIAGNOSE_TARGET_CHANGED")
    sink = bridge.CdpSink(url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, url)
    clock, sleep = clock or time.monotonic, sleep or time.sleep
    deadline = clock() + 10
    previous = None
    while True:
        observation, comparison = submission_diagnostic_sample(bridge, sink, cdp, event["message"])
        available = observation["composerClass"] != "UNAVAILABLE" or observation["expectedUserCount"] is not None
        if previous == comparison and available:
            observation["stable"] = True
            break
        previous = comparison
        remaining = deadline - clock()
        if remaining <= 0:
            break
        sleep(min(.25, remaining))
    emit({"stage": "SUBMISSION_DIAGNOSED", "projectId": event["projectId"],
          "eventId": event["eventId"], "targetGeneration": target["generation"],
          "targetDigest": target["digest"], "messageDigest": bridge.digest(event["message"]),
          "observation": observation})


def reconcile_submission(bridge, sb, event, target, *, cooperative=False):
    """Reconcile a delivery already durably SUBMITTING without another USER submit.

    This path never types, presses Enter, or clicks the USER send control.
    It first proves that the expected wake digest is already durably present,
    then observes the resulting assistant turn. If ChatGPT exposes the exact
    bounded delivery-timeout card, only that assistant response's Retry control
    may be clicked; the original USER wake is never submitted again.
    """
    url = bridge.canonical_conversation_url(target["url"])
    if url != target["url"] or bridge.digest(url) != target["digest"]:
        raise bridge.Attention("TARGET_IDENTITY_MISMATCH")
    if event["targetGeneration"] != target["generation"]:
        raise bridge.Attention("TARGET_GENERATION_STALE")
    record_id, message = event["eventId"], event["message"]
    expected = bridge.digest(bridge.normalize_message(message))
    sink = bridge.CdpSink(url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, url)
    emit({"stage": "TARGET_OPEN"})
    # SUBMITTING reconciliation is post-submit and observe-only. This adapter
    # process already navigated a new same-profile browser document to the exact
    # protected target, so do not perform another reload while an assistant may
    # still be generating. The exact-message reconciliation below is the
    # persistence proof and never re-submits the USER wake.
    emit({"stage": "PAGE_READY"})
    receipt = sink.reconcile_persisted_receipt(
        cdp, expected, message, record_id, target["digest"]
    )
    receipt_payload = {
        "schemaVersion": 1, "eventId": receipt.record_id,
        "targetGeneration": target["generation"], "targetDigest": receipt.target_sha256,
        "messageDigest": receipt.message_sha256, "sentUtc": int(receipt.browser_sent_at_unix),
        "evidence": "EXACT_USER_MESSAGE_APPENDED",
    }
    # Reconciliation never re-submits the USER wake. Cooperative mode leaves
    # the independently scheduled response probe to observe the assistant.
    emit({"stage": "USER_MESSAGE_APPENDED", "receipt": receipt_payload})
    if not cooperative:
        sink.wait_for_response_completion(
            cdp, message, observer=lambda stage: emit({"stage": stage})
        )
    emit({"stage": "SENT_PENDING_RESPONSE" if cooperative else "SENT", "receipt": receipt_payload})


def observe_response(bridge, sb, request):
    """Read one exact sent turn on a newly opened target; never interact with it."""
    if set(request) != {"observeResponse", "event", "target", "receipt"} or request["observeResponse"] is not True:
        raise bridge.Attention("RESPONSE_PROBE_REQUEST_INVALID")
    event, target, receipt = request["event"], request["target"], request["receipt"]
    if not all(isinstance(value, dict) for value in (event, target, receipt)):
        raise bridge.Attention("RESPONSE_PROBE_REQUEST_INVALID")
    if set(target) != {"url", "digest", "generation"} or set(receipt) != {
        "schemaVersion", "eventId", "targetGeneration", "targetDigest",
        "messageDigest", "sentUtc", "evidence",
    }:
        raise bridge.Attention("RESPONSE_PROBE_REQUEST_INVALID")
    url = bridge.canonical_conversation_url(target["url"])
    if url != target["url"] or bridge.digest(url) != target["digest"]:
        raise bridge.Attention("RESPONSE_PROBE_TARGET_INVALID")
    generation = target["generation"]
    if not isinstance(generation, int) or isinstance(generation, bool) or not 0 < generation < 2**63:
        raise bridge.Attention("RESPONSE_PROBE_TARGET_INVALID")
    message = event.get("message")
    event_id = event.get("eventId")
    expected = bridge.digest(bridge.normalize_message(message)) if isinstance(message, str) else None
    if (not isinstance(event_id, str) or not bridge.SAFE_ID.fullmatch(event_id) or
            not isinstance(message, str) or not message or len(message) > 2048 or
            type(event.get("targetGeneration")) is not int or
            event["targetGeneration"] != generation or
            type(receipt["schemaVersion"]) is not int or receipt["schemaVersion"] != 1 or
            receipt["eventId"] != event_id or
            type(receipt["targetGeneration"]) is not int or
            receipt["targetGeneration"] != generation or receipt["targetDigest"] != target["digest"] or
            receipt["messageDigest"] != expected or
            not isinstance(receipt["sentUtc"], int) or isinstance(receipt["sentUtc"], bool) or
            receipt["sentUtc"] <= 0 or receipt["evidence"] != "EXACT_USER_MESSAGE_APPENDED"):
        raise bridge.Attention("RESPONSE_PROBE_RECEIPT_INVALID")
    sink = bridge.CdpSink(url, ROOT / "browser-profile", 30, 20)
    cdp = prepare_cdp_target(bridge, sb, url)
    # A fresh authenticated document can mount after the helper's ten-second
    # default. Reuse this sink's existing readiness budget; never reload, send
    # or accept an unmounted document as response evidence.
    stage = bounded_response_observation(
        bridge, sink, cdp, message, expected, timeout=sink.ui_timeout,
    )
    if stage not in {"RESPONSE_PENDING", "RESPONSE_COMPLETE"}:
        raise bridge.Attention("RESPONSE_PROBE_STATE_INVALID")
    frame = {"stage": stage, "eventId": event_id, "targetGeneration": generation,
             "targetDigest": target["digest"], "messageDigest": expected}
    reason = getattr(sink, "response_observation_reason", None)
    if reason is not None:
        pending = {"DOCUMENT_LOADING", "GENERATION_ACTIVE", "EDITOR_NOT_READY",
                   "ASSISTANT_NOT_MOUNTED", "ASSISTANT_BODY_UNPROVEN",
                   "ASSISTANT_COMPLETION_ACTION_UNPROVEN"}
        if not isinstance(reason, str) or (reason not in pending if stage == "RESPONSE_PENDING" else reason != "COMPLETE"):
            raise bridge.Attention("RESPONSE_PROBE_DIAGNOSTIC_INVALID")
        frame["diagnosticReason"] = reason
    controls = getattr(sink, "response_observation_controls", None)
    if controls is not None:
        if (reason is None or not bridge.valid_response_control_diagnostics(controls) or
                (stage == "RESPONSE_COMPLETE" and
                 not (controls["assistantBodyPresent"] and controls["completionActionFound"]))):
            raise bridge.Attention("RESPONSE_PROBE_DIAGNOSTIC_INVALID")
        frame["completionControls"] = controls
    emit(frame)


def startup_reason(error):
    """Map browser-start failures to a fixed, non-sensitive vocabulary."""
    if isinstance(error, PermissionError):
        # Only label a single, unambiguous local path. Never resolve links,
        # probe the filesystem or export a filename or exception message.
        if isinstance(error.filename, str) and error.filename2 is None:
            filename = error.filename
            # Windows can retain the verbatim prefix in os.getcwd(), while
            # the browser receives the ordinary drive form of this same root.
            if (os.name == "nt" and len(ROOT.drive) == 2 and
                    filename.startswith("\\\\?\\" + ROOT.anchor)):
                filename = filename[4:]
            path = Path(filename)
            if path.is_absolute() and ".." not in path.parts:
                if path.is_relative_to(ROOT / "browser-profile"):
                    return "BROWSER_PROFILE_ACCESS_DENIED"
                if path.is_relative_to(ROOT / "downloaded_files"):
                    return "BROWSER_DOWNLOADS_ACCESS_DENIED"
        return "BROWSER_STARTUP_ACCESS_DENIED"
    name = type(error).__name__
    return {
        "FileNotFoundError": "BROWSER_BINARY_OR_DRIVER_MISSING",
        "SessionNotCreatedException": "BROWSER_SESSION_NOT_CREATED",
        "WebDriverException": "BROWSER_DRIVER_START_FAILED",
        "OSError": "BROWSER_PROCESS_START_FAILED",
    }.get(name, "BROWSER_SESSION_UNAVAILABLE")


def main():
    # No browser/library subprocess may start before the parent assigns this
    # process to its kill-on-close Windows job and acknowledges containment.
    if read_request() != {"initialize": True}:
        raise ValueError("owner initialization required")
    # Selenium/library output must never share the protocol channel or persist
    # raw page diagnostics. Only our fixed vocabulary reaches the owner.
    with open(os.devnull, "w") as quiet:
        with contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
            try:
                bridge = load_primitives()
            except Exception:
                emit({"stage": "ATTENTION", "reason": "BROWSER_PRIMITIVES_LOAD_FAILED"})
                return
            try:
                from seleniumbase import SB
            except Exception:
                emit({"stage": "ATTENTION", "reason": "SELENIUMBASE_IMPORT_FAILED"})
                return
            try:
                with SB(uc=True, user_data_dir=str(ROOT / "browser-profile")) as sb:
                    emit({"stage": "READY"})
                    request = None
                    try:
                        request = read_job_request()
                        if request.get("initializationReadback") is True:
                            initialization_readback(bridge, sb, request)
                        elif request.get("bootstrapQuarantineInspect") is True:
                            bootstrap_quarantine_inspect(bridge, sb, request)
                        elif request.get("bootstrapDraftRepair") is True:
                            bootstrap_draft_repair(bridge, sb, request)
                        elif request.get("bootstrapDraftArchive") is True:
                            bootstrap_draft_archive(bridge, sb, request)
                        elif request.get("bootstrapDraftInspect") is True:
                            bootstrap_draft_inspect(bridge, sb, request)
                        elif request.get("bootstrapProbe") is True:
                            bootstrap_probe(bridge, sb, request)
                        elif request.get("observeResponse") is True:
                            observe_response(bridge, sb, request)
                        elif request.get("snapshot") is True:
                            source_snapshot(bridge, sb, request)
                        elif request.get("bootstrap") is True:
                            bootstrap_attempt(bridge, sb, request)
                        elif request.get("diagnoseSubmission") is True:
                            diagnose_submission(bridge, sb, request)
                        elif request.get("reconcile") is True:
                            reconcile_submission(
                                bridge, sb, request["event"], request["target"],
                                cooperative=request.get("cooperative") is True,
                            )
                        elif set(request) <= {"event", "target", "cooperative"}:
                            attempt(bridge, sb, request["event"], request["target"],
                                    cooperative=request.get("cooperative") is True)
                        else:
                            raise bridge.Attention("BROWSER_REQUEST_UNSUPPORTED")
                        # One adapter process owns exactly one browser attempt.
                        # Returning exits SeleniumBase's context immediately after
                        # SENT or successful observe-only reconciliation, so the
                        # session-owned Chrome closes deterministically instead of
                        # lingering for the next Wake event.
                        return
                    except EOFError:
                        return
                    except Exception as error:
                        emit(attention_frame(bridge, error, request))
                        return
            except Exception as error:
                emit({"stage": "ATTENTION", "reason": startup_reason(error)})
                return


if __name__ == "__main__":
    try:
        main()
    except Exception:
        emit({"stage": "ATTENTION", "reason": "BROWSER_SESSION_UNAVAILABLE"})
