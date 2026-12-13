import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("task_inventory", Path(__file__).parents[1] / "scripts/catdesk_acceptance_inventory.py")
m = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(m)


def result_hash(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False).encode()).hexdigest()


class TaskEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="catdesk-native-evidence-")
        self.addCleanup(self.temp.cleanup)
        self.control = Path(self.temp.name)
        self.work = self.control / "workspace"
        self.work.mkdir()
        (self.work / "result.txt").write_bytes(b"verified result\n")
        self.root = self.control / ".catdesk/project-mcp-tasks/project/task"
        self.root.mkdir(parents=True)
        self.base, self.commit, self.tree = "a" * 40, "b" * 40, "c" * 40
        self.assignment = {
            "schemaVersion": 1, "projectId": "project", "baseCommit": self.base,
            "contract": {"taskId": "task", "workspace": str(self.work), "featureBranch": "codex/test",
                         "providerPolicy": {"primaryProviderId": "chatgpt-web", "fallbackProviderIds": [],
                                            "allowPaidFallbacks": False, "requireToolCalls": True}},
            "webWork": {"requestId": "request", "eventId": "event"}, "checkpointPaths": ["result.txt"],
        }
        self.save(self.root / "assignment.json", self.assignment)
        self.sha = hashlib.sha256((self.root / "assignment.json").read_bytes()).hexdigest()
        self.grant = {"schemaVersion": 1, "projectId": "project", "requestId": "request", "sourceEventId": "event",
                      "assignment": {"taskId": "task", "assignmentSha256": self.sha, "scopeSha256": "d" * 64},
                      "allowManualWake": True, "allowGitCheckpoint": True, "executionKey": "PRIVATE_KEY_MUST_NOT_EXPORT"}
        self.save(self.root / "execution-grant.json", self.grant)
        self.calls = {}
        for key, tool in [("edit", "patch.apply"), ("verify", "verify.command"), ("checkpoint", "git.checkpoint"), ("wake", "wake.manual_end_turn")]:
            self.calls[key] = {"schemaVersion": 1, "runId": "task", "toolCallId": key, "toolName": tool,
                               "status": "COMPLETED", "resultHash": "e" * 64, "outcomeSummary": "PRIVATE_SUMMARY_MUST_NOT_EXPORT"}
        self.calls["edit"]["resultHash"] = "sha256:" + "e" * 64
        self.call_path = self.root / "journal" / ("task-" + "f" * 16) / "tool_calls.json"
        self.checkpoint = {"schemaVersion": 1, "status": "CHECKPOINTED", "taskId": "task", "callId": "checkpoint",
                           "assignmentSha256": self.sha, "originalBaseCommit": self.base, "branch": "codex/test",
                           "commit": self.commit, "parentCommit": self.base, "tree": self.tree,
                           "requestSha256": "1" * 64, "verificationCalls": ["verify"], "files": {"result.txt": m.digest(self.work / "result.txt")}}
        self.receipt = self.root / "git-checkpoints" / ("9" * 64 + ".intent.receipt")
        self.command = {"success": True, "exitCode": 0, "timedOut": False, "cleanupProved": True,
                        "modelCalls": 0, "nativeSessionAction": "NONE", "stdout": "PRIVATE_OUTPUT_MUST_NOT_EXPORT",
                        "provenance": {"callId": "verify", "projectId": "project", "taskId": "task",
                                       "executionWorkspace": str(self.work), "baseCommit": self.base, "branch": "codex/test"}}
        self.command_path = self.root / "command-results/result.json"
        self.write_results()

    def save(self, path, value):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(value), encoding="utf-8")

    def write_results(self):
        snapshot = {"head": self.checkpoint["parentCommit"], "files": self.checkpoint["files"], "scopeSha256": "f" * 64}
        self.command["checkpointSnapshot"] = snapshot
        intent = {"schemaVersion": 1, "taskId": self.checkpoint["taskId"], "callId": self.checkpoint["callId"],
                  "assignmentSha256": self.checkpoint["assignmentSha256"], "originalBase": self.checkpoint["originalBaseCommit"],
                  "branch": self.checkpoint["branch"], "parent": self.checkpoint["parentCommit"], "tree": self.checkpoint["tree"],
                  "commit": self.checkpoint["commit"], "requestSha256": self.checkpoint["requestSha256"],
                  "verificationCalls": self.checkpoint["verificationCalls"], "snapshot": snapshot}
        self.save(self.receipt.with_suffix('.json'), intent)
        self.save(self.receipt, self.checkpoint)
        self.save(self.command_path, self.command)
        self.calls["checkpoint"]["resultHash"] = result_hash(self.checkpoint)
        self.calls["verify"]["resultHash"] = result_hash(self.command)
        self.save(self.call_path, self.calls)

    def git_response(self, argv, **kwargs):
        index = argv.index(str(self.work)) + 1
        args = argv[index:]
        if args[:2] == ["cat-file", "-p"]:
            data = ("tree " + self.tree + "\nparent " + self.base + "\n\nprivate commit message\n").encode()
        elif args == ["rev-parse", "HEAD"]:
            data = (self.commit + "\n").encode()
        elif args[0] == "status":
            data = b""
        elif args[0] == "diff-tree":
            data = b"result.txt\0"
        else:
            raise AssertionError("unexpected external query")
        return subprocess.CompletedProcess(argv, 0, data, b"")

    def inspect(self):
        with patch.object(m.subprocess, "run", side_effect=self.git_response):
            return m.observe(lambda: m.task_inventory(self.control, "project", "task"))

    def test_correlated_native_evidence_never_claims_full_cycle(self):
        value = self.inspect()
        self.assertEqual("PASS", value["status"])
        self.assertEqual(0, value["verificationModelCallsRecorded"])
        for key in ("selfWakeDelivery", "nextTurnContinuation", "taskClosure", "uninterruptedCycle", "liveAcceptance"):
            self.assertEqual("NOT_INFERRED", value[key])
        self.assertNotIn("PRIVATE", json.dumps(value))
        self.assertNotIn(str(self.work), json.dumps(value))

    def test_missing_assignment_never_initializes_task_state(self):
        missing = self.control / "empty"
        missing.mkdir()
        value = m.task_inventory(missing, "project", "task")
        self.assertEqual("NOT_STARTED", value["status"])
        self.assertEqual([], list(missing.iterdir()))

    def test_raw_assignment_bytes_are_immutable_identity(self):
        with (self.root / "assignment.json").open("a") as f:
            f.write("\n")
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_native_codex_or_unknown_tool_is_not_zero_model_evidence(self):
        for tool in ("native.codex.dispatch", "command.start", "unknown.future.tool"):
            with self.subTest(tool=tool):
                self.calls["edit"]["toolName"] = tool
                self.write_results()
                self.assertEqual("FAIL", self.inspect()["status"])

    def test_unknown_or_interrupted_call_prevents_pass(self):
        for state in ("STARTED", "UNKNOWN", "FAILED"):
            with self.subTest(state=state):
                self.calls["wake"]["status"] = state
                self.write_results()
                self.assertEqual("FAIL", self.inspect()["status"])

    def test_duplicate_or_missing_wake_call_is_not_single_cycle(self):
        self.calls["second"] = dict(self.calls["wake"], toolCallId="second")
        self.write_results()
        self.assertEqual("FAIL", self.inspect()["status"])
        del self.calls["second"]
        del self.calls["wake"]
        self.write_results()
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_duplicate_json_field_cannot_override_unknown_call(self):
        self.call_path.write_text('{"x":{},"x":{}}')
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_bool_schema_and_bool_exit_are_rejected(self):
        self.command["exitCode"] = False
        self.write_results()
        self.assertEqual("FAIL", self.inspect()["status"])
        self.command["exitCode"] = 0
        self.checkpoint["schemaVersion"] = True
        self.write_results()
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_stale_verified_snapshot_refused_even_with_matching_result_hash(self):
        self.command["checkpointSnapshot"]["files"] = {"result.txt": "0" * 64}
        self.save(self.command_path, self.command)
        self.calls["verify"]["resultHash"] = result_hash(self.command)
        self.save(self.call_path, self.calls)
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_checkpoint_policy_hash_is_not_project_scope_hash(self):
        intent = json.loads(self.receipt.with_suffix('.json').read_text())
        self.assertNotEqual(self.grant["assignment"]["scopeSha256"], intent["snapshot"]["scopeSha256"])
        self.assertEqual("PASS", self.inspect()["status"])
        intent["snapshot"]["scopeSha256"] = "different-checkpoint-policy"
        self.save(self.receipt.with_suffix('.json'), intent)
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_changed_result_and_postimage_fail(self):
        self.command["stdout"] = "tampered"
        self.save(self.command_path, self.command)
        self.assertEqual("FAIL", self.inspect()["status"])
        self.write_results()
        (self.work / "result.txt").write_text("changed postimage")
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_cross_project_and_task_verification_refused_even_with_valid_hash(self):
        for key in ("projectId", "taskId", "executionWorkspace", "baseCommit", "branch"):
            with self.subTest(field=key):
                original = self.command["provenance"][key]
                self.command["provenance"][key] = str(self.control) if key == "executionWorkspace" else "foreign"
                self.write_results()
                self.assertEqual("FAIL", self.inspect()["status"])
                self.command["provenance"][key] = original

    def test_failed_timeout_cleanup_or_model_result_refused(self):
        for key, bad in (("success", False), ("timedOut", True), ("cleanupProved", False), ("modelCalls", 1), ("nativeSessionAction", "DISPATCHED")):
            with self.subTest(field=key):
                original = self.command[key]
                self.command[key] = bad
                self.write_results()
                self.assertEqual("FAIL", self.inspect()["status"])
                self.command[key] = original

    def test_multiple_run_directories_refuse_ambiguous_history(self):
        self.save(self.root / "journal" / ("task-" + "1" * 16) / "tool_calls.json", self.calls)
        self.assertEqual("FAIL", self.inspect()["status"])

    def test_changed_journal_during_read_fails_closed(self):
        original = m.read
        count = 0
        def reader(path, *args, **kwargs):
            nonlocal count
            if Path(path) == self.call_path:
                count += 1
                if count == 2:
                    return b"changed during verification"
            return original(path, *args, **kwargs)
        with patch.object(m, "read", side_effect=reader):
            self.assertEqual("FAIL", self.inspect()["status"])

    def test_read_bound_and_traversal_are_refused(self):
        with (self.root / "assignment.json").open("wb") as f:
            f.write(b"x" * (1048576 + 1))
        self.assertEqual("FAIL", self.inspect()["status"])
        for project, task in (("../other", "task"), ("project", ".."), ("C:\\foreign", "task")):
            with self.subTest(project=project, task=task):
                with self.assertRaises(ValueError):
                    m.task_inventory(self.control, project, task)

    def refresh_assignment_identity(self):
        self.save(self.root / "assignment.json", self.assignment)
        self.sha = hashlib.sha256((self.root / "assignment.json").read_bytes()).hexdigest()
        self.grant["assignment"]["assignmentSha256"] = self.sha
        self.save(self.root / "execution-grant.json", self.grant)
        self.checkpoint["assignmentSha256"] = self.sha
        self.write_results()

    @unittest.skipUnless(__import__('os').name == 'nt', 'native Windows namespace')
    def test_native_verbatim_drive_uses_same_workspace_without_rehashing(self):
        native = "\\\\?\\" + str(self.work)
        self.assignment["contract"]["workspace"] = native
        self.command["provenance"]["executionWorkspace"] = native
        self.refresh_assignment_identity()
        value = self.inspect()
        self.assertEqual("PASS", value["status"])
        self.assertEqual(self.sha, value["assignmentSha256"])

    @unittest.skipUnless(__import__('os').name == 'nt', 'native Windows namespace')
    def test_unc_and_device_paths_refused_before_filesystem_access(self):
        for value in (r"\\server\share", r"\\?\UNC\server\share", r"\\.\C:\device"):
            with self.subTest(namespace=value):
                self.assignment["contract"]["workspace"] = value
                self.refresh_assignment_identity()
                self.assertEqual("FAIL", self.inspect()["status"])

    def test_postimage_traversal_is_refused_before_any_digest(self):
        original_git = self.git_response
        for name in ("../outside", "..\\outside", ".git/config", "C:/outside"):
            with self.subTest(path=name):
                self.checkpoint["files"] = {name: "d" * 64}
                self.assignment["checkpointPaths"] = [name]
                self.refresh_assignment_identity()
                def changed(argv, **kwargs):
                    if "diff-tree" in argv:
                        return subprocess.CompletedProcess(argv, 0, name.encode() + b"\0", b"")
                    return original_git(argv, **kwargs)
                self.git_response = changed
                with patch.object(m, "digest", side_effect=AssertionError("unsafe postimage read")):
                    self.assertEqual("FAIL", self.inspect()["status"])
        self.git_response = original_git

    def test_wrong_head_tree_or_dirty_git_is_not_a_verified_checkpoint(self):
        original = self.git_response
        for query in ("rev-parse", "cat-file", "status"):
            with self.subTest(query=query):
                def changed(argv, **kwargs):
                    value = original(argv, **kwargs)
                    if query in argv:
                        value.stdout = b"dirty-or-mismatched\n"
                    return value
                self.git_response = changed
                self.assertEqual("FAIL", self.inspect()["status"])
        self.git_response = original

    def test_real_local_git_checkpoint_without_running_project_code(self):
        def git(*args):
            subprocess.run(["git", "-C", str(self.work), *args], check=True, capture_output=True, timeout=15)
        git("init", "-b", "codex/test")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-m", "base")
        self.base = subprocess.check_output(["git", "-C", str(self.work), "rev-parse", "HEAD"], text=True).strip()
        git("add", "--", "result.txt")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-m", "checkpoint")
        self.commit = subprocess.check_output(["git", "-C", str(self.work), "rev-parse", "HEAD"], text=True).strip()
        self.tree = subprocess.check_output(["git", "-C", str(self.work), "rev-parse", "HEAD^{tree}"], text=True).strip()
        self.assignment["baseCommit"] = self.base
        self.save(self.root / "assignment.json", self.assignment)
        self.sha = hashlib.sha256((self.root / "assignment.json").read_bytes()).hexdigest()
        self.grant["assignment"]["assignmentSha256"] = self.sha
        self.save(self.root / "execution-grant.json", self.grant)
        self.checkpoint.update(assignmentSha256=self.sha, originalBaseCommit=self.base, parentCommit=self.base, commit=self.commit, tree=self.tree)
        self.command["provenance"]["baseCommit"] = self.base
        self.write_results()
        value = m.task_inventory(self.control, "project", "task")
        self.assertEqual("PASS", value["status"])
        self.assertEqual(self.commit, value["checkpoint"])



class ContinuationEvidenceTests(unittest.TestCase):
    def setUp(self):
        f = self.f = TaskEvidenceTests('test_correlated_native_evidence_never_claims_full_cycle')
        f.setUp(); self.addCleanup(f.doCleanups)
        self.wake = f.control / 'wake'; self.wake.mkdir()
        self.source = 'web-work-' + hashlib.sha256(b'project\0request').hexdigest()
        f.assignment['webWork']['eventId'] = self.source
        f.save(f.root / 'assignment.json', f.assignment)
        f.sha = m.digest(f.root / 'assignment.json')
        f.grant['sourceEventId'] = self.source; f.grant['assignment']['assignmentSha256'] = f.sha
        f.save(f.root / 'execution-grant.json', f.grant)
        f.checkpoint['assignmentSha256'] = f.sha
        self.target = {'generation': 1, 'url': 'https://chatgpt.com/c/conversation'}
        self.target['digest'] = hashlib.sha256(self.target['url'].encode()).hexdigest()
        self.event = 'wake-intent-' + result_hash(['project', self.source, 'turn-1', 'MANUAL_END_TURN'])
        message = (f'CatDesk manual continuation. Project: project Request: request Task: task Source event: {self.source} '
                   "Source turn: turn-1 Continue this project's unfinished authorized task using its existing handoff and current grants. "
                   'Preserve task ownership and reconcile unknown outcomes before further execution.')
        self.original = self.exchange(self.source, 'PRIVATE_TASK_MUST_NOT_EXPORT', 900)
        self.manual = self.exchange(self.event, message, 1000)
        self.manual['event']['auditReferences'] = ['catdesk.wake.v1:' + k + ':' + v for k, v in [
            ('purpose', 'MANUAL_END_TURN'), ('source-event', self.source), ('source-turn', 'turn-1'),
            ('priority', '5'), ('expires-utc', '1600')]]
        self.ledger = {'schemaVersion': 1, 'projectId': 'project', 'records': [{
            'requestId': 'request', 'eventId': self.source, 'messageSha256': self.original['messageDigest'],
            'target': self.target, 'phase': 'CLOSED', 'outcome': 'completed', 'summarySha256': 'a' * 64,
            'taskAssignment': f.grant['assignment']}]}
        self.ledger_path = f.control / '.catdesk/web-work/project.json'
        args = {'sourceTurnId': 'turn-1', 'priority': 5, 'ttlSeconds': 600}
        ah = 'sha256:' + hashlib.sha256(json.dumps(args, separators=(',', ':')).encode()).hexdigest()
        f.calls['wake'].update({'outcomeSummary': f'manual Wake intent {self.event} recorded; delivery unverified',
                                'mutationKind': 'MUTATING', 'requestHash': ah, 'argumentsHash': ah,
                                'resultHash': result_hash({'status': 'WAKE_INTENT_RECORDED', 'projectId': 'project',
                                'eventId': self.event, 'createdUtc': 1000, 'targetGeneration': 1,
                                'sourceTurnId': 'turn-1', 'expiresUtc': 1600, 'deliveryProved': False,
                                'taskCompletionVerified': False, 'nativeSessionAction': 'NONE',
                                'browserStarted': False, 'wakeHostStarted': False})})
        f.write_results(); self.save_cycle()

    def exchange(self, event, message, created):
        value = hashlib.sha256(message.encode()).hexdigest()
        self.f.save(self.wake / 'turns' / (event + '.json'), {
            'schemaVersion': 1, 'eventId': event, 'projectId': 'project', 'targetGeneration': 1,
            'targetDigest': self.target['digest'], 'startedUtc': created + 1,
            'completedUtc': created + 5, 'responseState': 'COMPLETE'})
        self.f.save(self.wake / 'logs' / ('submission-start-' + event + '.json'), {
            'schemaVersion': 1, 'eventId': event, 'targetGeneration': 1,
            'targetDigest': self.target['digest'], 'startedUtc': created})
        return {'schemaVersion': 1, 'phase': 'SENT', 'target': self.target, 'messageDigest': value,
                'event': {'schemaVersion': 1, 'eventId': event, 'projectId': 'project',
                          'eventType': 'engineering_attention', 'createdUtc': created, 'message': message,
                          'targetGeneration': 1, 'auditReferences': []},
                'receipt': {'schemaVersion': 1, 'eventId': event, 'targetGeneration': 1,
                            'targetDigest': self.target['digest'], 'messageDigest': value,
                            'sentUtc': created + 2, 'evidence': 'EXACT_USER_MESSAGE_APPENDED'}}

    def save_cycle(self):
        self.f.save(self.ledger_path, self.ledger)
        for key, value in [(self.source, self.original), (self.event, self.manual)]:
            self.f.save(self.wake / 'deliveries' / (key + '.json'), value)

    def inspect(self):
        with patch.object(m.subprocess, 'run', side_effect=self.f.git_response):
            return m.observe(lambda: m.continuation_inventory(self.f.control, self.wake, 'project', 'task'))

    def test_completed_correlated_records_keep_acceptance_limits(self):
        result = self.inspect()
        self.assertEqual('PASS', result['status'])
        self.assertEqual('EXACT_USER_MESSAGE_APPENDED', result['selfWakeDelivery'])
        self.assertEqual('COMPLETE', result['selfWakeResponse'])
        self.assertEqual('CALLER_REPORTED_COMPLETED', result['taskClosure'])
        for key in ['nextTurnSemanticAcknowledgement', 'uninterruptedCycle', 'liveAcceptance']:
            self.assertEqual('NOT_INFERRED', result[key])
        self.assertEqual(0, result['nativeCodexToolCallsRecorded'])
        self.assertNotIn('PRIVATE', json.dumps(result))
        self.assertNotIn(str(self.f.control), json.dumps(result))

    def test_reconciled_clocks_require_original_submission_window(self):
        for event, created in [(self.source, 900), (self.event, 1000)]:
            path = self.wake / 'logs' / ('submission-start-' + event + '.json')
            original = json.loads(path.read_bytes())
            path.unlink()
            self.assertEqual('FAIL', self.inspect()['status'])
            for key, value in [('schemaVersion', True), ('eventId', 'other'),
                               ('targetGeneration', True), ('targetGeneration', 2),
                               ('targetDigest', 'a' * 64), ('startedUtc', created - 1),
                               ('startedUtc', created + 2)]:
                with self.subTest(event=event, field=key, value=value):
                    self.f.save(path, dict(original, **{key: value}))
                    self.assertEqual('FAIL', self.inspect()['status'])
            self.f.save(path, original)
        self.assertEqual('PASS', self.inspect()['status'])

    def test_equal_clocks_need_no_legacy_witness_and_late_timer_refuses(self):
        for event, created in [(self.source, 900), (self.event, 1000)]:
            (self.wake / 'logs' / ('submission-start-' + event + '.json')).unlink()
            path = self.wake / 'turns' / (event + '.json')
            timer = json.loads(path.read_bytes())
            self.f.save(path, dict(timer, startedUtc=created + 2))
            self.assertEqual('PASS', self.inspect()['status'])
            self.f.save(path, dict(timer, startedUtc=created + 3))
            self.assertEqual('FAIL', self.inspect()['status'])
            self.f.save(path, dict(timer, startedUtc=created + 2))

    def test_unknown_missing_or_incomplete_delivery_refuses(self):
        import copy
        original = copy.deepcopy(self.manual)
        for key, value in [('phase', 'SUBMITTING'), ('receipt', None)]:
            with self.subTest(key=key):
                self.manual = copy.deepcopy(original); self.manual[key] = value; self.save_cycle()
                self.assertEqual('FAIL', self.inspect()['status'])
        self.manual = original; self.save_cycle()
        path = self.wake / 'turns' / (self.event + '.json')
        timer = json.loads(path.read_bytes()); timer['responseState'] = 'ATTENTION'; self.f.save(path, timer)
        self.assertEqual('FAIL', self.inspect()['status'])
        path.unlink(); self.assertEqual('NOT_INSTALLED', self.inspect()['status'])

    def test_foreign_project_generation_event_and_message_refuse(self):
        import copy
        original = copy.deepcopy(self.manual)
        for section, field, value in [('event', 'projectId', 'other'), ('event', 'eventId', 'other'),
                                      ('receipt', 'targetGeneration', 2), ('receipt', 'targetDigest', 'b' * 64),
                                      ('event', 'message', 'foreign task'), ('receipt', 'evidence', 'SUBMISSION_ACCEPTED')]:
            with self.subTest(section=section, field=field):
                self.manual = copy.deepcopy(original); self.manual[section][field] = value; self.save_cycle()
                self.assertEqual('FAIL', self.inspect()['status'])

    def test_metadata_and_journal_hash_mismatches_refuse(self):
        import copy
        original = copy.deepcopy(self.manual)
        for index, value in [(0, 'catdesk.wake.v1:purpose:NEW_TASK'),
                              (1, 'catdesk.wake.v1:source-event:wrong'),
                              (2, 'catdesk.wake.v1:source-turn:other'),
                              (3, 'catdesk.wake.v1:priority:256')]:
            with self.subTest(index=index):
                self.manual = copy.deepcopy(original); self.manual['event']['auditReferences'][index] = value; self.save_cycle()
                self.assertEqual('FAIL', self.inspect()['status'])
        self.manual = original; self.save_cycle()
        for key in ['requestHash', 'argumentsHash', 'resultHash']:
            with self.subTest(key=key):
                old = self.f.calls['wake'][key]; self.f.calls['wake'][key] = '0' * 64; self.f.write_results()
                self.assertEqual('FAIL', self.inspect()['status'])
                self.f.calls['wake'][key] = old

    def test_receipt_and_timer_time_order_and_types_refuse(self):
        path = self.wake / 'turns' / (self.event + '.json'); original = json.loads(path.read_bytes())
        for key, value in [('completedUtc', 1001), ('completedUtc', True), ('startedUtc', 999),
                           ('targetGeneration', True)]:
            with self.subTest(key=key):
                timer = dict(original); timer[key] = value; self.f.save(path, timer)
                self.assertEqual('FAIL', self.inspect()['status'])

    def test_closure_label_cannot_replace_native_task_or_delivery(self):
        self.f.calls['verify']['status'] = 'EXECUTING'; self.f.save(self.f.call_path, self.f.calls)
        self.assertEqual('FAIL', self.inspect()['status'])

    def test_unclosed_retired_or_duplicate_work_refuses(self):
        import copy
        original = copy.deepcopy(self.ledger)
        for field, value in [('phase', 'OPEN'), ('outcome', 'retired')]:
            self.ledger = copy.deepcopy(original); self.ledger['records'][0][field] = value; self.save_cycle()
            self.assertEqual('FAIL', self.inspect()['status'])
        self.ledger = original; self.ledger['records'] *= 2; self.save_cycle()
        self.assertEqual('FAIL', self.inspect()['status'])

    def test_duplicate_json_and_changing_witness_refuse(self):
        self.ledger_path.write_text('{"schemaVersion":1,"schemaVersion":1}', encoding='utf-8')
        self.assertEqual('FAIL', self.inspect()['status'])
        self.save_cycle(); real = m.read; counts = {}; watched = self.wake / 'deliveries' / (self.event + '.json')
        def changing(path, *args, **kwargs):
            data = real(path, *args, **kwargs)
            if Path(path) == watched:
                counts[watched] = counts.get(watched, 0) + 1
                if counts[watched] > 1:
                    return data + b' '
            return data
        with patch.object(m, 'read', side_effect=changing):
            self.assertEqual('FAIL', self.inspect()['status'])

    def test_default_inventory_does_not_read_continuations(self):
        with patch.object(m, 'source_inventory', return_value={'status': 'PASS'}), \
             patch.object(m, 'canonical_inventory', return_value={}), \
             patch.object(m, 'package_inventory', return_value={}), \
             patch.object(m, 'task_inventory', return_value={'status': 'NOT_STARTED'}) as task, \
             patch.object(m, 'continuation_inventory', side_effect=AssertionError('unexpected new read')):
            value = m.inventory(self.f.control, self.f.control, self.f.control, self.wake,
                                task_project='project', task_id='task')
        self.assertEqual({'status': 'NOT_RUN'}, value['continuationEvidence'])
        self.assertEqual({'status': 'NOT_STARTED'}, value['taskEvidence'])
        task.assert_called_once_with(self.f.control, 'project', 'task')

    def test_cycle_cli_requires_exact_task_selection_before_reading(self):
        import sys
        result = subprocess.run([sys.executable, '-I', '-B', str(SPEC.origin),
                                 '--source', str(self.f.control), '--canonical', str(self.f.control),
                                 '--development', str(self.f.control), '--wake', str(self.wake), '--include-cycle'],
                                capture_output=True, timeout=10)
        self.assertEqual(2, result.returncode)
        self.assertEqual(b'', result.stdout)
        self.assertIn(b'--include-cycle requires --task-project and --task-id', result.stderr)

    def test_missing_assignment_is_read_only_not_started(self):
        missing = self.f.control / 'empty'; missing.mkdir()
        self.assertEqual('NOT_STARTED', m.continuation_inventory(missing, self.wake, 'project', 'task')['status'])
        self.assertEqual([], list(missing.iterdir()))


if __name__ == "__main__":
    unittest.main()