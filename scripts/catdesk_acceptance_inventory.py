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


def inventory(source, canonical, development, wake, build_evidence=None, test_evidence=None, task_project=None, task_id=None):
    source_result = observe(lambda: source_inventory(source))
    return {
        "schemaVersion": 1, "gate": "C0", "observedUtc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "readOnly": True, "samplesAtomic": False, "source": source_result,
        "build": observe(lambda: build_inventory(build_evidence, source_result.get("sourceCommit"))) if build_evidence else {"status": "NOT_RUN"},
        "sourceTests": observe(lambda: test_inventory(source, test_evidence, source_result.get("sourceCommit"))) if test_evidence else {"status": "NOT_RUN"},
        "canonical": observe(lambda: canonical_inventory(canonical)),
        "selectedDevelopment": observe(lambda: package_inventory(development, True)),
        "installedWake": observe(lambda: package_inventory(wake)),
        "runtimeAndConnector": "USE_EXISTING_DOCTOR_AND_BOUNDED_OWNER_EVIDENCE",
        "taskEvidence": observe(lambda: task_inventory(canonical, task_project, task_id)) if task_project and task_id else {"status": "NOT_RUN"},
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
    args = parser.parse_args()
    if bool(args.task_project) != bool(args.task_id):
        parser.error("--task-project and --task-id must be supplied together")
    print(json.dumps(inventory(args.source, args.canonical, args.development, args.wake, args.build_evidence, args.test_evidence, args.task_project, args.task_id), indent=2))
