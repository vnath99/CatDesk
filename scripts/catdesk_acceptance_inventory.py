"""Read-only C0 projection of existing release records; never release authority.

No network, browser, registry initialization, promotion, recovery or output-file
writer. Paths are operator inputs and never appear in the JSON projection.
Existing doctor remains responsible for runtime/liveness diagnostics.
"""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess


ARTIFACTS = {
    "CatDeskBinagotchy.exe": "binagotchySha256",
    "CatDeskWakeHost.exe": "hostSha256",
    "adapter.py": "adapterSha256",
    "wake_bridge.py": "wakeBridgeSha256",
}
HEX = re.compile(r"[a-f0-9]{64}\Z")
PACKAGE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,191}\Z")


def plain(path):
    path = Path(os.path.abspath(path))
    if os.name == "nt" and (not path.drive or str(path).startswith("\\\\")):
        raise ValueError("LOCAL_PATH_REQUIRED")
    for item in (*reversed(path.parents), path):
        info = item.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError("REPARSE_REFUSED")
    return path


def read(path, maximum=1048576):
    path = plain(path)
    if not stat.S_ISREG(path.stat().st_mode):
        raise ValueError("REGULAR_FILE_REQUIRED")
    with path.open("rb") as stream:
        data = stream.read(maximum + 1)
    if len(data) > maximum:
        raise ValueError("FILE_BOUND_EXCEEDED")
    return data


def digest(path):
    # Fixed bound; compiler images need not fit in memory.
    path = plain(path)
    if not stat.S_ISREG(path.stat().st_mode) or path.stat().st_size > 256 * 1024 * 1024:
        raise ValueError("IMAGE_BOUND_OR_TYPE_INVALID")
    result = hashlib.sha256()
    total = 0
    with path.open("rb") as stream:
        while chunk := stream.read(1048576):
            total += len(chunk)
            if total > 256 * 1024 * 1024:
                raise ValueError("IMAGE_BOUND_OR_TYPE_INVALID")
            result.update(chunk)
    return result.hexdigest()


def document(path):
    value = json.loads(read(path).decode("utf-8-sig"))
    if not isinstance(value, dict):
        raise ValueError("OBJECT_REQUIRED")
    return value


def observe(operation):
    try:
        return operation()
    except FileNotFoundError:
        return {"status": "NOT_INSTALLED", "reason": "REQUIRED_FILE_MISSING"}
    except (OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.SubprocessError):
        # No exception messages, filenames, arbitrary manifest fields or contents.
        return {"status": "FAIL", "reason": "EVIDENCE_INVALID_OR_UNAVAILABLE"}


def source_inventory(root):
    root = plain(root)

    def git(*args):
        result = subprocess.run(
            ["git", "--no-optional-locks", "-c", "core.fsmonitor=false", "-C", str(root), *args],
            capture_output=True, timeout=15, check=True,
        )
        if len(result.stdout) > 2 * 1024 * 1024:
            raise ValueError("GIT_OUTPUT_BOUND")
        return result.stdout.decode("utf-8").strip()

    head = git("rev-parse", "HEAD")
    if not re.fullmatch(r"[a-f0-9]{40}", head):
        raise ValueError("SOURCE_IDENTITY_INVALID")
    return {
        "status": "PASS", "classification": "SOURCE_ONLY", "sourceCommit": head,
        "dirty": bool(git("status", "--porcelain", "--untracked-files=normal", "--ignore-submodules")),
        "tests": "NOT_RUN", "installedParity": "NOT_INFERRED",
    }


def canonical_inventory(root):
    root = Path(root)
    actual = digest(root / "target/release/catdesk.exe")
    expected = read(root / "target/release/catdesk.exe.sha256", 1024).decode("ascii").strip().lower()
    pointer = document(root / ".catdesk/release-recovery/current.json")
    matches = bool(HEX.fullmatch(expected)) and actual == expected == pointer.get("sha256")
    return {
        "status": "PASS" if matches else "FAIL", "classification": "INSTALLED" if matches else "UNVERIFIED",
        "sha256": actual, "fingerprintMatches": actual == expected,
        "releasePointerMatches": actual == pointer.get("sha256"),
        "generation": pointer.get("generation") if type(pointer.get("generation")) is int else None,
        "runtimeHealth": "NOT_RUN", "promotionAuthority": "NOT_EVALUATED",
    }


def package_inventory(root, development=False):
    root = Path(root)
    authority = document(root / "authority.json") if development else None
    runtime = root / "runtime" if development else root
    pointer = document(runtime / "current.json")
    directory = pointer["directory"]
    if not isinstance(directory, str) or not PACKAGE.fullmatch(directory) or directory in (".", ".."):
        raise ValueError("PACKAGE_ID_INVALID")
    package = runtime / "versions" / directory
    manifest = document(package / "manifest.json")
    if manifest.get("schemaVersion") != 1 or not isinstance(manifest.get("artifacts"), dict):
        raise ValueError("MANIFEST_INVALID")
    rows = {}
    for name, field in ARTIFACTS.items():
        actual = digest(package / name)
        expected = pointer[field]
        if not isinstance(expected, str) or not HEX.fullmatch(expected):
            raise ValueError("DIGEST_INVALID")
        rows[name] = {"sha256": actual, "matches": actual == expected == manifest["artifacts"].get(name)}
    authority_matches = None
    if authority is not None:
        authority_matches = (
            authority.get("packageId") == directory
            and authority.get("manifestSha256") == digest(package / "manifest.json")
            and authority.get("pointerSha256") == digest(runtime / "current.json")
            and all(authority.get("artifacts", {}).get(n) == r["sha256"] for n, r in rows.items())
        )
    matches = all(row["matches"] for row in rows.values()) and authority_matches is not False
    adapter = read(package / "adapter.py")
    bridge = read(package / "wake_bridge.py")
    compatible = b"def bootstrap_attempt(" in adapter and b"class NewConversationSink(" in bridge
    version = manifest.get("version")
    if not isinstance(version, str) or not PACKAGE.fullmatch(version):
        raise ValueError("VERSION_INVALID")
    verification = None
    if development and (package / "verification.json").exists():
        record = document(package / "verification.json")
        commit = record.get("sourceCommit")
        verification = {
            "recordedSourceCommit": commit if isinstance(commit, str) and re.fullmatch(r"[a-f0-9]{40}", commit) else None,
            "matchesSelectedArtifacts": record.get("artifacts") == {n: r["sha256"] for n, r in rows.items()}
            and record.get("packageId") == directory
            and record.get("manifestSha256") == digest(package / "manifest.json"),
            "meaning": "RETAINED_VERIFICATION_RECORD_NOT_FRESH_HEALTH_OR_REVIEW_AUTHORITY",
        }
    return {
        "status": "PASS" if matches else "FAIL",
        "classification": ("SELECTED" if development else "INSTALLED") if matches else "UNVERIFIED",
        "packageId": directory, "version": version, "artifacts": rows,
        "authorityChecksumMatches": authority_matches,
        "authorityPhysicalIdentity": "NOT_EVALUATED",
        "verificationRecord": verification,
        "bootstrapProtocolPresent": compatible,
        "ordinaryProtocolDeclared": manifest.get("protocolVersion") == 1 and type(manifest.get("protocolVersion")) is int,
        "capabilityMeaning": "OPERATION_SPECIFIC_DECLARATIONS_NOT_LIVE_BROWSER_ACCEPTANCE",
        "browserReadiness": "NOT_RUN", "liveAcceptance": "NOT_RUN",
        "meaning": "CHECKSUM_INVENTORY_ONLY_NOT_RELEASE_OR_EXECUTION_AUTHORITY",
    }


def build_inventory(evidence, current_commit):
    record = document(evidence)
    commit = record["sourceCommit"]
    controller = record["controller"]
    if not isinstance(commit, str) or not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("BUILD_SOURCE_INVALID")
    expected = controller["sha256"]
    if not isinstance(expected, str) or not HEX.fullmatch(expected):
        raise ValueError("BUILD_DIGEST_INVALID")
    actual = digest(controller["path"])
    matches = record.get("passed") is True and expected == actual
    return {
        "status": "PASS" if matches else "FAIL",
        "classification": "BUILT" if matches else "UNVERIFIED",
        "recordedSourceCommit": commit, "sha256": actual,
        "currentHeadMatchesBuildSource": commit == current_commit,
        "meaning": "RETAINED_BUILD_RECEIPT_AND_CURRENT_BYTES_NOT_INDEPENDENT_PROVENANCE_OR_PROMOTION_AUTHORITY",
    }


def test_inventory(source, evidence, current_commit):
    if not isinstance(current_commit, str) or not re.fullmatch(r"[a-f0-9]{40}", current_commit):
        raise ValueError("CURRENT_SOURCE_REQUIRED")
    record = document(evidence)
    inputs = record["inputHashes"]
    if not isinstance(inputs, dict) or not 1 <= len(inputs) <= 256:
        raise ValueError("TEST_SCOPE_INVALID")
    for name, expected in inputs.items():
        if (not isinstance(name, str) or len(name) > 512 or name.startswith(('/', '-'))
                or '\\' in name or ':' in name or any(p in ('', '.', '..') for p in name.split('/'))
                or not isinstance(expected, str) or not HEX.fullmatch(expected)):
            raise ValueError("TEST_SCOPE_INVALID")
        if digest(Path(source) / name) != expected:
            return {"status": "FAIL", "reason": "TEST_INPUTS_CHANGED"}
    matches = (record.get("sourceCommit") == current_commit and record.get("exitCode") == 0
               and type(record.get("testsRun")) is int and record["testsRun"] > 0)
    return {
        "status": "PASS" if matches else "FAIL",
        "classification": "TESTED_SOURCE" if matches else "UNVERIFIED",
        "reason": "DECLARED_INPUTS_MATCH" if matches else "STALE_OR_FAILED_TEST_EVIDENCE",
        "declaredInputCount": len(inputs), "coverage": "DECLARED_INPUTS_ONLY_NOT_WHOLE_APPLICATION",
        "reviewAuthority": False,
    }


def task_inventory(control, project_id, task_id):
    """Correlate native task records; never infer delivered Wake or a full C1.

    No commands from the assignment are executed. Only fixed read-only Git
    queries inspect the already-recorded checkpoint. Private task text, command
    output, execution keys, paths and arbitrary journal summaries stay local.
    """
    for value in (project_id, task_id):
        if not isinstance(value, str) or not PACKAGE.fullmatch(value) or value in ('.', '..'):
            raise ValueError('TASK_ID_INVALID')
    root = plain(control) / '.catdesk/project-mcp-tasks' / project_id / task_id
    witnesses = {}

    def record(path):
        data = read(path)
        def unique(pairs):
            result = {}
            for key, value in pairs:
                if key in result:
                    raise ValueError('DUPLICATE_TASK_FIELD')
                result[key] = value
            return result
        value = json.loads(data.decode('utf-8'), object_pairs_hook=unique,
                           parse_constant=lambda ignored: (_ for _ in ()).throw(ValueError('NONFINITE_TASK_VALUE')))
        if not isinstance(value, dict):
            raise ValueError('TASK_OBJECT_REQUIRED')
        witnesses[Path(path)] = hashlib.sha256(data).hexdigest()
        return value

    try:
        assignment = record(root / 'assignment.json')
    except FileNotFoundError:
        return {'status': 'NOT_STARTED', 'classification': 'NO_NATIVE_TASK_ASSIGNMENT',
                'liveAcceptance': 'NOT_INFERRED', 'externalActions': 0}
    assignment_sha = witnesses[root / 'assignment.json']
    contract = assignment['contract']
    provider = contract['providerPolicy']
    work = assignment['webWork']
    grant = record(root / 'execution-grant.json')
    link = grant['assignment']
    if (type(assignment.get('schemaVersion')) is not int or assignment.get('schemaVersion') != 1 or assignment.get('projectId') != project_id
            or contract.get('taskId') != task_id or type(grant.get('schemaVersion')) is not int or grant.get('schemaVersion') != 1
            or grant.get('projectId') != project_id or link.get('taskId') != task_id
            or link.get('assignmentSha256') != assignment_sha
            or not isinstance(link.get('scopeSha256'), str) or not HEX.fullmatch(link['scopeSha256'])
            or grant.get('requestId') != work.get('requestId')
            or grant.get('sourceEventId') != work.get('eventId')
            or grant.get('allowManualWake') is not True or grant.get('allowGitCheckpoint') is not True
            or provider.get('primaryProviderId') != 'chatgpt-web'
            or provider.get('fallbackProviderIds') != [] or provider.get('allowPaidFallbacks') is not False
            or provider.get('requireToolCalls') is not True):
        raise ValueError('TASK_ASSIGNMENT_GRANT_MISMATCH')

    def entries(path, maximum):
        result = []
        for child in plain(path).iterdir():
            result.append(child)
            if len(result) > maximum:
                raise ValueError('TASK_DIRECTORY_BOUND')
        return result

    runs = [p for p in entries(root / 'journal', 16)
            if re.fullmatch(re.escape(task_id) + r'-[a-f0-9]{16}', p.name)]
    if len(runs) != 1:
        raise ValueError('TASK_RUN_AMBIGUOUS')
    calls = record(runs[0] / 'tool_calls.json')
    if not 1 <= len(calls) <= 512:
        raise ValueError('TASK_CALL_BOUND')
    known = {'read', 'search', 'list', 'diff.actual', 'patch.preview', 'patch.apply',
             'verify.command',
             'git.checkpoint', 'wake.manual_end_turn'}
    names = []
    for key, call in calls.items():
        if (not isinstance(call, dict) or type(call.get('schemaVersion')) is not int or call.get('schemaVersion') != 1
                or call.get('runId') != task_id or call.get('toolCallId') != key
                or call.get('status') != 'COMPLETED' or call.get('toolName') not in known
                or not isinstance(call.get('resultHash'), str)
                or not re.fullmatch(r'(?:sha256:)?[a-f0-9]{64}', call['resultHash'])):
            raise ValueError('TASK_CALL_UNSETTLED_OR_UNSUPPORTED')
        names.append(call['toolName'])
    if (names.count('git.checkpoint') != 1 or names.count('wake.manual_end_turn') != 1
            or 'patch.apply' not in names or 'verify.command' not in names):
        raise ValueError('TASK_CYCLE_CALLS_REQUIRED')

    def result_matches(value, call):
        # Native complete_tool_call hashes serde_json::Value::to_string.
        data = json.dumps(value, sort_keys=True, separators=(',', ':'), ensure_ascii=False).encode()
        return hashlib.sha256(data).hexdigest() == call['resultHash']

    checkpoint_call = next(c for c in calls.values() if c['toolName'] == 'git.checkpoint')
    receipts = [p for p in entries(root / 'git-checkpoints', 32) if p.name.endswith('.intent.receipt')]
    if len(receipts) != 1:
        raise ValueError('TASK_CHECKPOINT_AMBIGUOUS')
    checkpoint = record(receipts[0])
    if (type(checkpoint.get('schemaVersion')) is not int or checkpoint.get('schemaVersion') != 1 or checkpoint.get('status') != 'CHECKPOINTED'
            or checkpoint.get('taskId') != task_id or checkpoint.get('callId') != checkpoint_call['toolCallId']
            or checkpoint.get('assignmentSha256') != assignment_sha
            or checkpoint.get('originalBaseCommit') != assignment['baseCommit']
            or checkpoint.get('branch') != contract['featureBranch']
            or not result_matches(checkpoint, checkpoint_call)):
        raise ValueError('TASK_CHECKPOINT_MISMATCH')
    for name in ('commit', 'parentCommit', 'tree'):
        if not isinstance(checkpoint.get(name), str) or not re.fullmatch(r'[a-f0-9]{40}', checkpoint[name]):
            raise ValueError('TASK_CHECKPOINT_ID_INVALID')
    intent = record(receipts[0].with_suffix('.json'))
    if type(intent.get('schemaVersion')) is not int or intent['schemaVersion'] != 1:
        raise ValueError('TASK_CHECKPOINT_INTENT_INVALID')
    for left, right in (('taskId','taskId'), ('callId','callId'),
                        ('assignmentSha256','assignmentSha256'), ('originalBase','originalBaseCommit'),
                        ('branch','branch'), ('parent','parentCommit'), ('tree','tree'),
                        ('commit','commit'), ('requestSha256','requestSha256'),
                        ('verificationCalls','verificationCalls')):
        if left not in intent or right not in checkpoint or intent[left] != checkpoint[right]:
            raise ValueError('TASK_CHECKPOINT_INTENT_MISMATCH')
    snapshot = intent.get('snapshot')
    if (not isinstance(snapshot, dict) or snapshot.get('head') != checkpoint['parentCommit']
            or snapshot.get('files') != checkpoint['files']
            or not isinstance(snapshot.get('scopeSha256'), str) or not snapshot['scopeSha256']):
        raise ValueError('TASK_VERIFIED_SNAPSHOT_MISMATCH')
    verified = checkpoint.get('verificationCalls')
    if (not isinstance(verified, list) or not 1 <= len(verified) <= 64
            or len(verified) != len(set(verified))
            or any(v not in calls or calls[v]['toolName'] != 'verify.command' for v in verified)):
        raise ValueError('TASK_VERIFICATION_CALLS_INVALID')
    results = [record(p) for p in entries(root / 'command-results', 128) if p.suffix == '.json']
    def task_workspace(value):
        if not isinstance(value, str):
            raise ValueError('TASK_WORKSPACE_INVALID')
        # Native canonical paths may use the local Windows verbatim drive form.
        # Preserve assignment bytes; normalize only the read namespace. UNC and
        # device paths still fail the existing ordinary-local-path checks.
        if re.match(r'^\\\\\?\\[A-Za-z]:\\', value):
            value = value[4:]
        return plain(value)

    workspace = task_workspace(contract['workspace'])
    for call_id in verified:
        candidates = [v for v in results if v.get('provenance', {}).get('callId') == call_id]
        if len(candidates) != 1:
            raise ValueError('TASK_VERIFICATION_AMBIGUOUS')
        value = candidates[0]
        provenance = value['provenance']
        if (not result_matches(value, calls[call_id]) or value.get('success') is not True
                or type(value.get('exitCode')) is not int or value['exitCode'] != 0
                or value.get('timedOut') is not False or value.get('cleanupProved') is not True
                or type(value.get('modelCalls')) is not int or value['modelCalls'] != 0
                or value.get('nativeSessionAction') != 'NONE'
                or value.get('checkpointSnapshot') != snapshot
                or provenance.get('projectId') != project_id or provenance.get('taskId') != task_id
                or task_workspace(provenance['executionWorkspace']) != workspace
                or provenance.get('baseCommit') != assignment['baseCommit']
                or provenance.get('branch') != contract['featureBranch']):
            raise ValueError('TASK_VERIFICATION_MISMATCH')

    def git(*args):
        result = subprocess.run(['git', '--no-optional-locks', '--no-replace-objects', '-c',
                                 'core.fsmonitor=false', '-C', str(workspace), *args],
                                capture_output=True, timeout=15, check=True)
        if len(result.stdout) > 2 * 1024 * 1024:
            raise ValueError('TASK_GIT_OUTPUT_BOUND')
        return result.stdout
    commit = checkpoint['commit']
    headers = git('cat-file', '-p', commit).split(b'\n\n', 1)[0].splitlines()
    if ([h[5:].decode('ascii') for h in headers if h.startswith(b'tree ')] != [checkpoint['tree']]
            or [h[7:].decode('ascii') for h in headers if h.startswith(b'parent ')] != [checkpoint['parentCommit']]
            or git('rev-parse', 'HEAD').decode('ascii').strip() != commit
            or git('status', '--porcelain', '-z', '--untracked-files=all', '--ignore-submodules')):
        raise ValueError('TASK_GIT_CHECKPOINT_CHANGED')
    files = checkpoint['files']
    if not isinstance(files, dict) or not 1 <= len(files) <= 64:
        raise ValueError('TASK_CHECKPOINT_FILES_INVALID')
    changed = {p.decode('utf-8') for p in git('diff-tree', '--no-commit-id', '--name-only', '-z',
                                           '-r', checkpoint['parentCommit'], commit).split(b'\0') if p}
    if changed != set(files) or not set(files).issubset(set(assignment['checkpointPaths'])):
        raise ValueError('TASK_CHECKPOINT_SCOPE_CHANGED')
    for name, expected in files.items():
        if (not isinstance(name, str) or name.startswith(('/', '-')) or ':' in name or '\\' in name
                or any(part in ('', '.', '..', '.git') for part in name.split('/'))
                or not isinstance(expected, str) or not HEX.fullmatch(expected)
                or digest(workspace / name) != expected):
            raise ValueError('TASK_POSTIMAGE_CHANGED')
    if any(hashlib.sha256(read(path)).hexdigest() != expected for path, expected in witnesses.items()):
        raise ValueError('TASK_EVIDENCE_CHANGED_DURING_READ')
    return {'status': 'PASS', 'classification': 'NATIVE_TASK_EVIDENCE_ONLY',
            'assignmentSha256': assignment_sha, 'toolCalls': len(calls),
            'verificationCalls': len(verified), 'checkpoint': commit, 'changedFiles': len(files),
            'nativeCodexToolCallsRecorded': 0, 'verificationModelCallsRecorded': 0,
            'manualWakeCalls': 1, 'selfWakeDelivery': 'NOT_INFERRED',
            'nextTurnContinuation': 'NOT_INFERRED', 'taskClosure': 'NOT_INFERRED',
            'uninterruptedCycle': 'NOT_INFERRED', 'liveAcceptance': 'NOT_INFERRED',
            'samplesAtomic': False, 'externalActions': 0,
            'meaning': 'LOCAL_RECORD_AND_GIT_CONSISTENCY_NOT_RELEASE_OR_EXECUTION_AUTHORITY'}



def continuation_inventory(control, wake, project_id, task_id):
    """Correlate durable self-Wake records, never infer full live acceptance.

    Uses no assistant bodies, keys, model, browser, network or assigned code.
    Response completion and caller-reported closure remain distinct facts.
    """
    for value in (project_id, task_id):
        if not isinstance(value, str) or not PACKAGE.fullmatch(value) or value in ('.', '..'):
            raise ValueError('TASK_ID_INVALID')
    control, wake = plain(control), plain(wake)
    root = control / '.catdesk/project-mcp-tasks' / project_id / task_id
    witnesses = {}

    def record(path):
        data = read(path)
        def unique(pairs):
            result = {}
            for key, value in pairs:
                if key in result:
                    raise ValueError('DUPLICATE_CONTINUATION_FIELD')
                result[key] = value
            return result
        value = json.loads(data.decode('utf-8'), object_pairs_hook=unique,
                           parse_constant=lambda ignored: (_ for _ in ()).throw(ValueError('NONFINITE_CONTINUATION_VALUE')))
        if not isinstance(value, dict):
            raise ValueError('CONTINUATION_OBJECT_REQUIRED')
        witnesses[Path(path)] = hashlib.sha256(data).hexdigest()
        return value

    def uint(value):
        if type(value) is not int or not 0 < value <= 2**64 - 1:
            raise ValueError('CONTINUATION_TIMESTAMP_OR_GENERATION_INVALID')
        return value

    def identifier(value, maximum=200):
        if not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,' + str(maximum) + r'}', value):
            raise ValueError('CONTINUATION_ID_INVALID')
        return value

    def compact(value, ordered=False):
        return json.dumps(value, sort_keys=not ordered, separators=(',', ':'), ensure_ascii=False).encode()

    try:
        assignment = record(root / 'assignment.json')
    except FileNotFoundError:
        return {'status': 'NOT_STARTED', 'classification': 'NO_NATIVE_TASK_ASSIGNMENT',
                'liveAcceptance': 'NOT_INFERRED', 'externalActions': 0}
    request = identifier(assignment['webWork']['requestId'], 128)
    source_event = 'web-work-' + hashlib.sha256((project_id + chr(0) + request).encode()).hexdigest()
    if assignment['webWork']['eventId'] != source_event:
        raise ValueError('CONTINUATION_SOURCE_EVENT_MISMATCH')
    ledger = record(control / '.catdesk/web-work' / (project_id + '.json'))
    rows = ledger.get('records')
    if (type(ledger.get('schemaVersion')) is not int or ledger['schemaVersion'] != 1
            or ledger.get('projectId') != project_id or not isinstance(rows, list) or len(rows) > 128):
        raise ValueError('CONTINUATION_LEDGER_INVALID')
    selected = [r for r in rows if isinstance(r, dict) and r.get('requestId') == request]
    if len(selected) != 1:
        raise ValueError('CONTINUATION_WORK_AMBIGUOUS')
    work = selected[0]; link = work['taskAssignment']; target = work['target']
    grant = record(root / 'execution-grant.json')
    if (work.get('eventId') != source_event or link.get('taskId') != task_id
            or link.get('assignmentSha256') != witnesses[root / 'assignment.json']
            or link != grant.get('assignment')):
        raise ValueError('CONTINUATION_ASSIGNMENT_MISMATCH')
    generation = uint(target['generation']); target_digest = target['digest']; url = target['url']
    if (not isinstance(url, str) or len(url) > 512
            or not re.fullmatch(r'https://(?:chatgpt[.]com|chat[.]openai[.]com)/(?:g/[A-Za-z0-9_-]+/)?c/(?:WEB:)?[A-Za-z0-9_-]+', url)
            or hashlib.sha256(url.encode()).hexdigest() != target_digest):
        raise ValueError('CONTINUATION_TARGET_INVALID')

    def exchange(event_id):
        identifier(event_id)
        delivery = record(wake / 'deliveries' / (event_id + '.json'))
        event = delivery['event']; receipt = delivery['receipt']
        timer = record(wake / 'turns' / (event_id + '.json'))
        for value in (delivery, event, receipt, timer):
            if not isinstance(value, dict) or type(value.get('schemaVersion')) is not int or value['schemaVersion'] != 1:
                raise ValueError('CONTINUATION_SCHEMA_INVALID')
        if not isinstance(event.get('message'), str):
            raise ValueError('CONTINUATION_MESSAGE_INVALID')
        message_digest = hashlib.sha256(event['message'].encode()).hexdigest()
        if (delivery.get('phase') != 'SENT' or delivery.get('target') != target
                or event.get('eventId') != event_id or event.get('projectId') != project_id
                or event.get('eventType') != 'engineering_attention'
                or type(event.get('targetGeneration')) is not int or event['targetGeneration'] != generation
                or delivery.get('messageDigest') != message_digest
                or receipt.get('eventId') != event_id or type(receipt.get('targetGeneration')) is not int
                or receipt['targetGeneration'] != generation or receipt.get('targetDigest') != target_digest
                or receipt.get('messageDigest') != message_digest
                or receipt.get('evidence') != 'EXACT_USER_MESSAGE_APPENDED'
                or timer.get('eventId') != event_id or timer.get('projectId') != project_id
                or type(timer.get('targetGeneration')) is not int or timer['targetGeneration'] != generation
                or timer.get('targetDigest') != target_digest or timer.get('responseState') != 'COMPLETE'):
            raise ValueError('CONTINUATION_EXCHANGE_UNPROVEN')
        created = uint(event['createdUtc']); sent = uint(receipt['sentUtc'])
        started = uint(timer['startedUtc']); completed = uint(timer['completedUtc'])
        if not created <= started <= sent <= completed:
            raise ValueError('CONTINUATION_TIME_ORDER_INVALID')
        # Match Store::sent_response_scope. A reconciled receipt can follow
        # SUBMISSION_ACCEPTED, but only within this exact submission window.
        if started < sent:
            try:
                fence = record(wake / 'logs' / ('submission-start-' + event_id + '.json'))
            except FileNotFoundError as exc:
                raise ValueError('CONTINUATION_SUBMISSION_WITNESS_MISSING') from exc
            if (type(fence.get('schemaVersion')) is not int or fence['schemaVersion'] != 1
                    or fence.get('eventId') != event_id
                    or uint(fence.get('targetGeneration')) != generation
                    or fence.get('targetDigest') != target_digest
                    or not created <= uint(fence.get('startedUtc')) <= started):
                raise ValueError('CONTINUATION_SUBMISSION_WITNESS_INVALID')
        return event, message_digest, sent

    _, original_digest, _ = exchange(source_event)
    if work.get('messageSha256') != original_digest:
        raise ValueError('CONTINUATION_ORIGINAL_MESSAGE_MISMATCH')
    runs = []
    for p in plain(root / 'journal').iterdir():
        runs.append(p)
        if len(runs) > 16:
            raise ValueError('CONTINUATION_RUN_BOUND')
    runs = [p for p in runs if re.fullmatch(re.escape(task_id) + r'-[a-f0-9]{16}', p.name)]
    if len(runs) != 1:
        raise ValueError('CONTINUATION_RUN_AMBIGUOUS')
    calls = record(runs[0] / 'tool_calls.json')
    selected_calls = [c for c in calls.values() if isinstance(c, dict) and c.get('toolName') == 'wake.manual_end_turn']
    if len(selected_calls) != 1:
        raise ValueError('CONTINUATION_WAKE_CALL_AMBIGUOUS')
    call = selected_calls[0]
    locator = re.fullmatch(r'manual Wake intent (wake-intent-[a-f0-9]{64}) recorded; delivery unverified', call.get('outcomeSummary', ''))
    if not locator:
        raise ValueError('CONTINUATION_WAKE_LOCATOR_INVALID')
    event, _, sent = exchange(locator[1]); refs = event.get('auditReferences')
    if not isinstance(refs, list) or len(refs) != 5 or not all(isinstance(r, str) for r in refs):
        raise ValueError('CONTINUATION_WAKE_METADATA_INVALID')
    values = {}; keys = ['purpose', 'source-event', 'source-turn', 'priority', 'expires-utc']
    for key, ref in zip(keys, refs):
        prefix = 'catdesk.wake.v1:' + key + ':'
        if not ref.startswith(prefix):
            raise ValueError('CONTINUATION_WAKE_METADATA_INVALID')
        values[key] = ref[len(prefix):]
    source_turn = identifier(values['source-turn'], 128)
    if (values['purpose'] != 'MANUAL_END_TURN' or values['source-event'] != source_event
            or not re.fullmatch(r'0|[1-9][0-9]{0,2}', values['priority'])
            or int(values['priority']) > 255
            or not re.fullmatch(r'[1-9][0-9]{0,19}', values['expires-utc'])):
        raise ValueError('CONTINUATION_WAKE_METADATA_INVALID')
    expires = uint(int(values['expires-utc'])); ttl = expires - event['createdUtc']
    identity = [project_id, source_event, source_turn, 'MANUAL_END_TURN']
    expected_event = 'wake-intent-' + hashlib.sha256(compact(identity)).hexdigest()
    message = (f'CatDesk manual continuation. Project: {project_id} Request: {request} Task: {task_id} '
               f"Source event: {source_event} Source turn: {source_turn} Continue this project's unfinished "
               'authorized task using its existing handoff and current grants. Preserve task ownership and '
               'reconcile unknown outcomes before further execution.')
    args = {'sourceTurnId': source_turn, 'priority': int(values['priority']), 'ttlSeconds': ttl}
    argument_hash = 'sha256:' + hashlib.sha256(compact(args, ordered=True)).hexdigest()
    result = {'status': 'WAKE_INTENT_RECORDED', 'projectId': project_id, 'eventId': event['eventId'],
              'createdUtc': event['createdUtc'], 'targetGeneration': generation, 'sourceTurnId': source_turn,
              'expiresUtc': expires, 'deliveryProved': False, 'taskCompletionVerified': False,
              'nativeSessionAction': 'NONE', 'browserStarted': False, 'wakeHostStarted': False}
    if (not 1 <= ttl <= 86400 or sent > expires or event['eventId'] != expected_event
            or event['message'] != message or call.get('mutationKind') != 'MUTATING'
            or call.get('requestHash') != argument_hash or call.get('argumentsHash') != argument_hash
            or call.get('resultHash') != hashlib.sha256(compact(result)).hexdigest()):
        raise ValueError('CONTINUATION_JOURNALED_WAKE_MISMATCH')
    if (work.get('phase') != 'CLOSED' or work.get('outcome') != 'completed'
            or not isinstance(work.get('summarySha256'), str) or not HEX.fullmatch(work['summarySha256'])):
        raise ValueError('CONTINUATION_CLOSURE_NOT_RECORDED')
    native = task_inventory(control, project_id, task_id)
    if native.get('status') != 'PASS' or native.get('assignmentSha256') != link['assignmentSha256']:
        raise ValueError('CONTINUATION_NATIVE_TASK_UNPROVEN')
    if any(hashlib.sha256(read(path)).hexdigest() != value for path, value in witnesses.items()):
        raise ValueError('CONTINUATION_EVIDENCE_CHANGED_DURING_READ')
    return {'status': 'PASS', 'classification': 'NATIVE_CONTINUATION_RECORDS_ONLY',
            'nativeTaskEvidence': native, 'selfWakeEventId': event['eventId'],
            'assignmentSha256': native['assignmentSha256'], 'targetGeneration': generation,
            'targetSha256': target_digest, 'originalResponse': 'COMPLETE',
            'selfWakeDelivery': 'EXACT_USER_MESSAGE_APPENDED', 'selfWakeResponse': 'COMPLETE',
            'taskClosure': 'CALLER_REPORTED_COMPLETED', 'nativeCodexToolCallsRecorded': 0,
            'nextTurnSemanticAcknowledgement': 'NOT_INFERRED', 'uninterruptedCycle': 'NOT_INFERRED',
            'liveAcceptance': 'NOT_INFERRED', 'samplesAtomic': False, 'externalActions': 0,
            'meaning': 'CORRELATED_LOCAL_RECORDS_NOT_BROWSER_TEXT_OR_RELEASE_AUTHORITY'}


def scoped_sender_inventory(wake):
    """Report the installed intent gate before publication. Never acquire a lease."""
    def unique(items):
        result = dict(items)
        if len(result) != len(items):
            raise ValueError("DUPLICATE_CONTROL_FIELD")
        return result

    control = json.loads(read(Path(wake) / "control.json", 4096).decode("utf-8-sig"),
                         object_pairs_hook=unique)
    if (not isinstance(control, dict) or set(control) != {"schemaVersion", "desired"}
            or type(control["schemaVersion"]) is not int or control["schemaVersion"] != 1
            or control["desired"] not in ("STOPPED", "RUNNING", "PAUSED")):
        raise ValueError("WAKE_CONTROL_INVALID")
    stopped = control["desired"] == "STOPPED"
    return {
        "status": "OWNER_CHECK_REQUIRED" if stopped else "BLOCKED",
        "reason": "HOST_AND_BROWSER_LEASES_UNVERIFIED" if stopped else "SCOPED_REVIEW_HOST_NOT_STOPPED",
        "desired": control["desired"], "liveOwnerVerified": False, "sendAuthorized": False,
    }


def inventory(source, canonical, development, wake, build_evidence=None, test_evidence=None, task_project=None, task_id=None, include_cycle=False):
    source_result = observe(lambda: source_inventory(source))
    cycle_result = observe(lambda: continuation_inventory(canonical, wake, task_project, task_id)) if include_cycle else {"status": "NOT_RUN"}
    return {
        "schemaVersion": 1, "gate": "C0", "observedUtc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "readOnly": True, "samplesAtomic": False, "source": source_result,
        "build": observe(lambda: build_inventory(build_evidence, source_result.get("sourceCommit"))) if build_evidence else {"status": "NOT_RUN"},
        "sourceTests": observe(lambda: test_inventory(source, test_evidence, source_result.get("sourceCommit"))) if test_evidence else {"status": "NOT_RUN"},
        "canonical": observe(lambda: canonical_inventory(canonical)),
        "selectedDevelopment": observe(lambda: package_inventory(development, True)),
        "scopedSender": observe(lambda: scoped_sender_inventory(wake)),
        "installedWake": observe(lambda: package_inventory(wake)),
        "runtimeAndConnector": "USE_EXISTING_DOCTOR_AND_BOUNDED_OWNER_EVIDENCE",
        "taskEvidence": cycle_result.get("nativeTaskEvidence", {"status": "NOT_RUN"}) if include_cycle else observe(lambda: task_inventory(canonical, task_project, task_id)) if task_project and task_id else {"status": "NOT_RUN"},
        "continuationEvidence": cycle_result,
        "c1": "NOT_RUN", "externalActions": 0,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "canonical", "development", "wake"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--build-evidence", type=Path)
    parser.add_argument("--test-evidence", type=Path)
    parser.add_argument("--task-project")
    parser.add_argument("--task-id")
    parser.add_argument("--include-cycle", action="store_true", help="Correlate exact durable Wake/closure records; never infer uninterrupted acceptance")
    args = parser.parse_args()
    if bool(args.task_project) != bool(args.task_id):
        parser.error("--task-project and --task-id must be supplied together")
    if args.include_cycle and not args.task_project:
        parser.error("--include-cycle requires --task-project and --task-id")
    print(json.dumps(inventory(args.source, args.canonical, args.development, args.wake, args.build_evidence, args.test_evidence, args.task_project, args.task_id, args.include_cycle), indent=2))
