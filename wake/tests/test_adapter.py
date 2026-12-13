import hashlib
import importlib.util
import io
import json
import shutil
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("independent_adapter", SOURCE / "adapter.py")
adapter = importlib.util.module_from_spec(spec)
with patch.object(sys, "argv", [str(SOURCE / "adapter.py"), str(SOURCE / "target")]):
    spec.loader.exec_module(adapter)
bridge_spec = importlib.util.spec_from_file_location("reviewed_primitives", SOURCE.parent / "scripts/wake_bridge.py")
bridge = importlib.util.module_from_spec(bridge_spec)
sys.modules[bridge_spec.name] = bridge
bridge_spec.loader.exec_module(bridge)


class FakeCdp:
    def __init__(self):
        self.url = "https://chatgpt.com/c/exact"
        self.draft = ""
        self.sent = False
        self.timeline = []
        self.keys = []
    def get_current_url(self): return self.url
    def evaluate(self, script):
        if script == "location.href": return self.url
        raise AssertionError("unexpected fixture document query")
    def get(self, url): self.url = url
    def send_keys(self, selector, text, timeout):
        self.keys.append((selector, text, timeout))
        self.draft = text
    def press_keys(self, selector, text, timeout):
        raise AssertionError("human-speed press_keys must not type a message")


class FakeSink:
    def __init__(self, url, profile, ready, submit): self.url, self.ui_timeout = url, ready
    def wait_for_page_readiness(self, sb, cdp, observer=None):
        if observer is not None: observer("SAME_CONVERSATION", "READY")
        return cdp
    def wait_for_idle(self, cdp, timeout): pass
    def pre_typing_ready(self, cdp):
        if cdp.draft: raise bridge.Attention("EXISTING_DRAFT")
    def editor_selector(self, cdp, *, prevalidated=False):
        if not prevalidated:
            raise AssertionError("adapter must resolve only after pre-typing validation")
        return bridge.EDITOR
    def insert_empty_conversation_draft(self, cdp, message):
        self.pre_typing_ready(cdp)
        cdp.send_keys(self.editor_selector(cdp, prevalidated=True), message, timeout=self.ui_timeout)
    def pre_submit_receipt_snapshot(self, cdp, digest): return []
    def best_effort_present_browser(self, cdp): pass
    def text(self, cdp): return cdp.draft
    def wait_for_send_control(self, cdp, timeout): return "send"
    def exact(self, url): return url == self.url
    def smoke_path_submit(self, cdp, selector, timeout, editor_selector):
        cdp.sent = True
        cdp.timeline.append("submit")
    def wait_for_submission_accepted(self, cdp, prior, digest, message, *, accept_response_load_error=False):
        cdp.timeline.append("accepted")
        return 99.0
    def durable_receipt_round_trip(self, cdp, *, completed_response=False):
        cdp.timeline.append("round-trip")
        return cdp
    def confirm_exact_receipt(self, cdp, prior, digest, record, message, wall_time=None):
        cdp.timeline.append("confirm")
        sent_at = wall_time() if wall_time is not None else 100
        return types.SimpleNamespace(record_id=record, target_sha256=bridge.digest(self.url), message_sha256=digest, browser_sent_at_unix=sent_at)
    def wait_for_response_completion(self, cdp, digest, observer=None):
        cdp.timeline.append("response")
        if observer is not None:
            observer("GENERATION_WAIT")
            observer("RESPONSE_COMPLETED")
    def wait_for_persisted_response(self, cdp, message, *, allow_load_error=False):
        cdp.timeline.append("persisted-response")
        return "RESPONSE_COMPLETE"
    def reconcile_persisted_receipt(self, cdp, digest, message, record, target_sha256):
        cdp.timeline.append("reconcile")
        cdp.reconciled_message = message
        return types.SimpleNamespace(record_id=record, target_sha256=target_sha256, message_sha256=digest, browser_sent_at_unix=101)


class FakeProbeSink:
    def __init__(self, url, profile, ready, submit):
        self.url, self.ui_timeout = url, ready
    def observe_cooperative_response(self, cdp, message, expected_digest):
        cdp.timeline.append("observe")
        if cdp.get_current_url() != self.url:
            raise bridge.Attention("RESPONSE_TARGET_DRIFT")
        if bridge.digest(bridge.normalize_message(message)) != expected_digest:
            raise bridge.Attention("RESPONSE_SEQUENCE_DRIFT")
        if hasattr(cdp, "probe_stages"):
            return cdp.probe_stages.pop(0)
        return cdp.probe_stage


class AdapterTests(unittest.TestCase):
    def test_private_context_retains_ordinary_frame_bound_while_only_bootstrap_uses_large_frames(self):
        request = {"cooperative": True, "event": {"message": "x" * 9000}, "target": {}}
        wire = (json.dumps(request) + "\n").encode()
        with patch.object(sys, "stdin", types.SimpleNamespace(buffer=io.BytesIO(wire))):
            with self.assertRaisesRegex(ValueError, "invalid job request"):
                adapter.read_job_request()
        request["bootstrap"] = True
        wire = (json.dumps(request) + "\n").encode()
        with patch.object(sys, "stdin", types.SimpleNamespace(buffer=io.BytesIO(wire))):
            self.assertEqual(adapter.read_job_request(), request)

    def test_submission_diagnosis_classifies_without_text_or_browser_writes(self):
        expected = "frozen review request"
        for actual, legacy, classification in ((expected, "frozen  review request", "EXACT"),
                ("frozen review", "frozen review", "PREFIX"),
                ("foreign private draft", "foreign private draft", "OTHER"), ("", "", "EMPTY")):
            with self.subTest(classification=classification):
                cdp=FakeCdp(); frames=[]; now=[0.0]
                class Sink:
                    def __init__(self, url, *_args): self.url=url
                    def exact(self, url): return url == self.url
                    def document_ready_state(self, _): return "complete"
                    def composer_plain_text(self, _): return actual
                    def legacy_composer_observation(self, _): return legacy, True
                    def user_message_digests(self, _): return []
                    def trusted_turn_anchor_state(self, _, message): return 0, 0
                request={"diagnoseSubmission":True,"event":{"eventId":"review-one","projectId":"alpha",
                    "eventType":"source_review","targetGeneration":1,"message":expected},
                    "target":{"url":cdp.url,"digest":bridge.digest(cdp.url),"generation":1}}
                def pause(seconds): now[0]+=seconds
                with patch.object(bridge,"CdpSink",Sink), patch.object(adapter,"prepare_cdp_target",return_value=cdp), patch.object(adapter,"emit",side_effect=frames.append):
                    adapter.diagnose_submission(bridge,None,request,clock=lambda:now[0],sleep=pause)
                result=frames[0]["observation"]
                self.assertEqual(result["composerClass"],classification)
                self.assertTrue(result["stable"])
                self.assertNotIn(actual if actual else "impossible sentinel",json.dumps(frames))
                if actual and actual != expected:
                    self.assertNotIn(bridge.digest(actual),json.dumps(frames))
                self.assertFalse(cdp.sent);self.assertEqual(cdp.keys,[])

    def test_submission_diagnosis_structure_metadata_is_closed_and_never_exports_probe_errors(self):
        valid = {"schemaVersion": 1, "reason": "ATTRIBUTE_STYLE", "nodesExamined": 2}
        for result in (valid, valid | {"attributeValue": "private value"},
                       RuntimeError("private probe failure")):
            with self.subTest(result=result):
                cdp = FakeCdp()
                def structure(_):
                    if isinstance(result, Exception):
                        raise result
                    return result
                sink = types.SimpleNamespace(exact=lambda url: url == cdp.url,
                    document_ready_state=lambda _: "complete", composer_structure_diagnostics=structure,
                    composer_plain_text=lambda _: "", legacy_composer_observation=lambda _: ("", True),
                    user_message_digests=lambda _: [], trusted_turn_anchor_state=lambda *_: (0, 0))
                observation, _ = adapter.submission_diagnostic_sample(bridge, sink, cdp, "expected review")
                self.assertEqual(observation["composerStructure"], valid if result == valid else
                    {"schemaVersion": 1, "reason": "UNAVAILABLE", "nodesExamined": 0})
                self.assertNotIn("private", json.dumps(observation))
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys, [])

    def test_submission_diagnosis_refuses_wrong_scope_before_browser(self):
        bad={"diagnoseSubmission":True,"event":{"eventId":"one","projectId":"alpha",
            "eventType":"test","targetGeneration":1,"message":"review"},
            "target":{"url":"https://chatgpt.com/c/exact","digest":"a"*64,"generation":1}}
        with patch.object(adapter,"prepare_cdp_target") as opened:
            with self.assertRaises(bridge.Attention): adapter.diagnose_submission(bridge,None,bad)
            opened.assert_not_called()

    def test_pre_edit_attention_binds_only_native_proof_to_exact_cooperative_source_review(self):
        cdp = FakeCdp()
        request = {"cooperative": True, "event": {"eventId": "review-one", "projectId": "alpha",
            "eventType": "source_review", "targetGeneration": 1, "message": "bounded source review"},
            "target": {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}}
        error = bridge.Attention("CONVERSATION_DRAFT_INSERT_UNVERIFIED_PRE_STRUCTURE")
        proof = {"schemaVersion": 1, "nativeInputAttempted": False,
            "composerStructure": {"schemaVersion": 1, "reason": "ATTRIBUTE_STYLE", "nodesExamined": 2}}
        error.pre_edit_refusal = proof
        frame = adapter.attention_frame(bridge, error, request)
        self.assertEqual(frame["preEditRefusal"], {"schemaVersion": 1, "nativeInputAttempted": False,
            "eventId": "review-one", "projectId": "alpha", "targetGeneration": 1,
            "targetDigest": bridge.digest(cdp.url), "messageDigest": bridge.digest("bounded source review"),
            "composerStructure": proof["composerStructure"]})
        self.assertNotIn(cdp.url, json.dumps(frame))
        self.assertNotIn("bounded source review", json.dumps(frame))
        legacy = bridge.Attention(str(error))
        for refused_error, refused_request in ((legacy, request), (error, request | {"cooperative": False}),
                (error, request | {"reconcile": True}), (error, request | {"bootstrap": True}),
                (RuntimeError("private exception"), request),
                (error, request | {"target": request["target"] | {"digest": "a" * 64}}),
                (error, request | {"event": request["event"] | {"targetGeneration": True}})):
            with self.subTest(request=refused_request):
                result = adapter.attention_frame(bridge, refused_error, refused_request)
                self.assertEqual(set(result), {"stage", "reason"})
                self.assertNotIn("private exception", json.dumps(result))
        for bad in (proof | {"nativeInputAttempted": True}, proof | {"private": "draft"},
                    proof | {"composerStructure": proof["composerStructure"] | {"reason": "PLAIN"}}):
            error.pre_edit_refusal = bad
            self.assertNotIn("preEditRefusal", adapter.attention_frame(bridge, error, request))

    def test_source_snapshot_waits_for_complete_matching_frames_without_writes(self):
        now = [0.0]
        pauses = []
        cdp = FakeCdp()
        def frame(text, complete=True):
            return {"messages": [
                {"role":"USER", "text":"bounded wake", "textComplete":True, "revisionComplete":True},
                {"role":"ASSISTANT", "text":text, "textComplete":complete, "revisionComplete":complete},
            ]}
        frames = [frame("mounting", False), frame("first render"), frame("final answer"), frame("final answer")]
        class Sink:
            def exact(self, url): return url == "https://chatgpt.com/c/exact"
            def visible_message_snapshot(self, cdp):
                cdp.timeline.append("snapshot")
                return frames.pop(0)
        def pause(seconds):
            pauses.append(seconds)
            now[0] += seconds
        snapshot = adapter.bounded_source_snapshot(bridge, Sink(), cdp, clock=lambda:now[0], sleep=pause)
        self.assertEqual(snapshot["messages"][-1]["text"], "final answer")
        self.assertEqual(pauses, [.5, .25, .25])
        self.assertEqual(len(cdp.timeline), 4)
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_source_snapshot_deadline_preserves_incomplete_and_drift_never_retries(self):
        now = [0.0]
        cdp = FakeCdp()
        partial = {"messages":[{"role":"ASSISTANT", "text":"partial", "textComplete":False, "revisionComplete":False}]}
        class Sink:
            def exact(self, url): return url == "https://chatgpt.com/c/exact"
            def visible_message_snapshot(self, cdp):
                cdp.timeline.append("snapshot")
                return partial
        def pause(seconds): now[0] += seconds
        self.assertIs(adapter.bounded_source_snapshot(
            bridge, Sink(), cdp, timeout=1, clock=lambda:now[0], sleep=pause), partial)
        self.assertEqual(now[0], 1)
        self.assertFalse(partial["messages"][-1]["textComplete"])
        class Drift(Sink):
            def visible_message_snapshot(self, cdp):
                cdp.url = "https://chatgpt.com/c/foreign"
                return partial
        with self.assertRaisesRegex(bridge.Attention, "SOURCE_SNAPSHOT_SOURCE_DRIFT"):
            adapter.bounded_source_snapshot(bridge, Drift(), cdp, clock=lambda:now[0], sleep=pause)
        self.assertEqual(now[0], 1)
        self.assertFalse(cdp.sent)

    def test_single_complete_source_frame_at_deadline_is_not_verified(self):
        cdp = FakeCdp()
        original = {"messages":[{"role":"ASSISTANT", "text":"new frame", "textComplete":True,
                                 "revisionComplete":True, "revisionHash":"prior-hash"}],
                    "coverage":{"textIncomplete":0, "revisionIncomplete":0}}
        class Sink:
            def exact(self, url): return url == cdp.url
            def visible_message_snapshot(self, cdp): return original
        result = adapter.bounded_source_snapshot(bridge, Sink(), cdp, timeout=0, clock=lambda:0,
                                                 sleep=lambda _:self.fail("expired probe must not sleep"))
        self.assertEqual(result["readinessReason"], "FINAL_FRAMES_NOT_STABLE")
        self.assertFalse(result["messages"][-1]["textComplete"])
        self.assertFalse(result["messages"][-1]["revisionComplete"])
        self.assertIsNone(result["messages"][-1]["revisionHash"])
        self.assertEqual(result["coverage"]["textIncomplete"], 1)
        self.assertTrue(original["messages"][-1]["textComplete"])
        self.assertEqual(original["coverage"]["textIncomplete"], 0)
        self.assertFalse(cdp.sent)

    def test_explicit_source_read_preserves_bounded_long_review_and_user(self):
        cdp = FakeCdp()
        review = {"marker": "SYNTHETIC_REVIEW", "findings": ["PASS"] * 120, "padding": ""}
        review["padding"] = "r" * (6397 - len(json.dumps(review, separators=(",", ":"))))
        answer = json.dumps(review, separators=(",", ":"))
        user = "u" * 1413
        self.assertEqual(len(answer.encode()), 6397)
        budgets = []
        class Sink:
            def __init__(self, url, *_args):
                self.url, self.ui_timeout = url, 1
            def exact(self, url): return url == self.url
            def wait_for_page_readiness(self, _sb, current): return current
            def wait_for_idle(self, _cdp, _timeout): pass
            def readiness_reason(self, _cdp): return None
            def visible_message_snapshot(self, _cdp, *, max_message_bytes):
                budgets.append(max_message_bytes)
                messages = [{"role": role, "text": text, "textComplete": True,
                             "revisionComplete": True, "identityBasis": "UNIT_KEY"}
                            for role, text in (("USER", user), ("ASSISTANT", answer))]
                return {"messages": messages, "truncated": False,
                        "coverage": {"visibleRoleCount": 2, "returned": 2}}
        source = {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}
        with patch.object(bridge, "NewConversationSink", Sink), \
                patch.object(adapter, "prepare_cdp_target", return_value=cdp), \
                patch.object(adapter, "emit") as emit:
            adapter.source_snapshot(bridge, object(),
                                    {"snapshot": True, "projectId": "alpha", "source": source})
        payload = emit.call_args.args[0]
        self.assertEqual(budgets, [8192, 8192])
        self.assertEqual([item["text"] for item in payload["snapshot"]["messages"]],
                         [user, answer])
        self.assertTrue(all(item["textComplete"] for item in payload["snapshot"]["messages"]))
        frame_size = len(json.dumps(payload, separators=(",", ":")).encode()) + 1
        self.assertGreater(frame_size, 8192)
        self.assertLessEqual(frame_size, adapter.SOURCE_SNAPSHOT_RESPONSE_BYTES)
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_sent_review_pair_scope_stability_and_escaping_preserve_user(self):
        reasons = {(0, 0): "SOURCE_REVIEW_USER_NOT_FOUND", (2, 1): "SOURCE_REVIEW_DUPLICATE_USER",
                   (1, 0): "SOURCE_REVIEW_ASSISTANT_NOT_MOUNTED", (1, 2): "SOURCE_REVIEW_SEQUENCE_DRIFT"}
        for count, answer in [((1, 1), "r" * 16000), ((1, 1), "r" * 33980), ((1, 1), "r" * 63440),
                              ((1, 1), "r" * 98304), ((1, 1), "😀" * 16384),
                              *[(state, "answer") for state in reasons]]:
            with self.subTest(count=count, unicode=answer.startswith("😀")):
                cdp = FakeCdp()
                class Sink:
                    def __init__(self, url, *_): self.url, self.ui_timeout = url, 1
                    def exact(self, url): return url == self.url
                    def wait_for_page_readiness(self, _sb, current): return current
                    def wait_for_idle(self, _cdp, _timeout): pass
                    def readiness_reason(self, _): return None
                    def trusted_turn_anchor_state(self, _, message):
                        self_message = "approved review"
                        if message != self_message: raise AssertionError("wrong receipt message")
                        return count
                    def visible_message_snapshot(self, _, *, max_message_bytes, review_pair):
                        if (max_message_bytes, review_pair) != (98304, True): raise AssertionError("wrong private budget")
                        return {"messages":[dict(role=role,text=text,textComplete=True,revisionComplete=True,
                            revisionHash="a"*64,identityBasis="UNIT_KEY") for role,text in
                            [("USER","approved review"),("ASSISTANT",answer)]], "truncated":False,
                            "coverage":{"visibleRoleCount":2,"returned":2}}
                source = {"url":cdp.url,"digest":bridge.digest(cdp.url),"generation":1}
                request={"snapshot":True,"projectId":"alpha","source":source,"reviewEvent":
                    {"eventId":"review-one","message":"approved review","messageDigest":bridge.digest("approved review")}}
                with patch.object(bridge,"NewConversationSink",Sink), patch.object(adapter,"prepare_cdp_target",return_value=cdp), patch.object(adapter,"emit") as emit:
                    if count != (1,1):
                        with self.assertRaisesRegex(bridge.Attention, reasons[count]):
                            adapter.source_snapshot(bridge,object(),request)
                        emit.assert_not_called()
                    else:
                        adapter.source_snapshot(bridge,object(),request)
                        payload=emit.call_args.args[0];messages=payload["snapshot"]["messages"]
                        self.assertEqual(messages[0]["text"],"approved review")
                        self.assertTrue(messages[0]["textComplete"])
                        self.assertEqual(messages[-1]["textComplete"],not answer.startswith("😀"))
                        self.assertLessEqual(len(json.dumps(payload,separators=(",", ":")).encode())+1,adapter.SOURCE_REVIEW_SNAPSHOT_RESPONSE_BYTES)
                        if answer.startswith("😀"):
                            self.assertFalse(messages[-1]["revisionComplete"])
                            self.assertIsNone(messages[-1]["revisionHash"])
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys,[])

    def test_missing_assistant_checks_existing_observer_without_snapshot_or_send(self):
        for behavior, reason in [('load', 'RESPONSE_LOAD_ERROR'),
                                  ('active', 'CHATGPT_NOT_IDLE'),
                                  ('drift', 'SOURCE_REVIEW_SEQUENCE_DRIFT'),
                                  ('pending', 'SOURCE_REVIEW_ASSISTANT_NOT_MOUNTED')]:
            with self.subTest(behavior=behavior):
                cdp = FakeCdp()
                probes = []
                class Sink:
                    def __init__(self, url, *_): self.url, self.ui_timeout, self.checks = url, 1, 0
                    def exact(self, url): return url == self.url
                    def wait_for_page_readiness(self, _sb, current): return current
                    def wait_for_idle(self, *_): pass
                    def readiness_reason(self, _): return None
                    def trusted_turn_anchor_state(self, _, message):
                        self.checks += 1
                        return (2, 0) if behavior == 'drift' and self.checks > 1 else (1, 0)
                    def observe_cooperative_response(self, _, message, digest):
                        probes.append((message, digest))
                        self.response_observation_reason = 'GENERATION_ACTIVE' if behavior == 'active' else 'ASSISTANT_NOT_MOUNTED'
                        if behavior in ('load', 'drift'): raise bridge.Attention('RESPONSE_LOAD_ERROR')
                        return 'RESPONSE_PENDING'
                    def visible_message_snapshot(self, *_args, **_kwargs):
                        raise AssertionError('an absent assistant cannot produce a body snapshot')
                source = {'url': cdp.url, 'digest': bridge.digest(cdp.url), 'generation': 1}
                message = 'approved review'
                request = {'snapshot': True, 'projectId': 'alpha', 'source': source,
                    'reviewEvent': {'eventId': 'review-one', 'message': message,
                                    'messageDigest': bridge.digest(message)}}
                with patch.object(bridge, 'NewConversationSink', Sink), \
                        patch.object(adapter, 'prepare_cdp_target', return_value=cdp), \
                        patch.object(adapter, 'emit') as emitted:
                    with self.assertRaisesRegex(bridge.Attention, '^' + reason + '$'):
                        adapter.source_snapshot(bridge, object(), request)
                    emitted.assert_not_called()
                self.assertEqual(probes, [(message, bridge.digest(message))])
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys, [])

    def test_sent_review_tool_metadata_is_optional_closed_and_rechecks_exchange(self):
        for behavior in ('observed', 'unavailable', 'malformed', 'drift'):
            with self.subTest(behavior=behavior):
                cdp=FakeCdp()
                class Sink:
                    def __init__(self,url,*_): self.url,self.ui_timeout,self.checks=url,1,0
                    def exact(self,url): return url==self.url
                    def wait_for_page_readiness(self,_sb,current): return current
                    def wait_for_idle(self,*_): pass
                    def readiness_reason(self,_): return None
                    def trusted_turn_anchor_state(self,_,message):
                        self.checks+=1
                        if message!='approved review': raise AssertionError('wrong receipt')
                        return (1,2) if behavior=='drift' and self.checks>=3 else (1,1)
                    def visible_message_snapshot(self,_,**_kwargs):
                        return {'messages':[dict(role=role,text=text,textComplete=True,revisionComplete=True,
                            revisionHash='a'*64,identityBasis='UNIT_KEY') for role,text in
                            [('USER','approved review'),('ASSISTANT','Useful response')]],'truncated':False,
                            'coverage':{'visibleRoleCount':2,'returned':2}}
                    def response_snapshot(self,_,message,*,diagnostic,tool_diagnostic):
                        if behavior=='unavailable': raise RuntimeError('PRIVATE_TOOL_ARGUMENTS')
                        tool_diagnostic.update({'schemaVersion':1,'basis':'VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT',
                            'scope':'EXACT_USER_EXCHANGE','selectorCoverage':'KNOWN_MARKERS_ONLY',
                            'callMarkers':1,'resultMarkers':0,'errorMarkers':1,'busyMarkers':0,'countOverflow':False})
                        if behavior=='malformed': tool_diagnostic['arguments']='PRIVATE_TOOL_ARGUMENTS'
                        return (0,0,True,True)
                source={'url':cdp.url,'digest':bridge.digest(cdp.url),'generation':1}
                request={'snapshot':True,'projectId':'alpha','source':source,'reviewEvent':
                    {'eventId':'review-one','message':'approved review','messageDigest':bridge.digest('approved review')}}
                with patch.object(bridge,'NewConversationSink',Sink), patch.object(adapter,'prepare_cdp_target',return_value=cdp), patch.object(adapter,'emit') as emitted:
                    if behavior=='drift':
                        with self.assertRaisesRegex(bridge.Attention,'SOURCE_REVIEW_SEQUENCE_DRIFT'):
                            adapter.source_snapshot(bridge,object(),request)
                        emitted.assert_not_called()
                    else:
                        adapter.source_snapshot(bridge,object(),request)
                        value=emitted.call_args.args[0]['snapshot']['toolDiagnostics']
                        self.assertTrue(bridge.valid_tool_marker_diagnostics(value))
                        self.assertNotIn('PRIVATE_',json.dumps(value))
                        if behavior=='observed': self.assertEqual(value['callMarkers'],1)
                        else: self.assertEqual(value['status'],'UNAVAILABLE')
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys,[])

    def test_ordinary_sent_snapshot_keeps_small_budget_and_returns_only_proven_pair(self):
        for body_state in ('complete','wrong-user','incomplete-user'):
            with self.subTest(body_state=body_state):
                cdp=FakeCdp();budgets=[]
                class Sink:
                    def __init__(self,url,*_): self.url,self.ui_timeout=url,1
                    def exact(self,url): return url==self.url
                    def wait_for_page_readiness(self,_sb,current): return current
                    def wait_for_idle(self,*_): pass
                    def readiness_reason(self,_): return None
                    def trusted_turn_anchor_state(self,_,message): return (1,1)
                    def visible_message_snapshot(self,_,*,max_message_bytes,review_pair=False):
                        budgets.append((max_message_bytes,review_pair))
                        return {'messages':[dict(role=role,text=text,textComplete=complete,revisionComplete=True,
                            revisionHash='a'*64,identityBasis='UNIT_KEY') for role,text,complete in [
                            ('USER','PRIVATE_PREDECESSOR_CONTEXT',True),('ASSISTANT','Old answer',True),
                            ('USER','wrong user' if body_state=='wrong-user' else 'ordinary wake',body_state!='incomplete-user'),
                            ('ASSISTANT','Current answer',True)]],'truncated':False,
                            'coverage':{'visibleRoleCount':4,'returned':4,'identityMissing':0,'textIncomplete':0}}
                    def response_snapshot(self,_,message,*,diagnostic,tool_diagnostic):
                        if message!='ordinary wake': raise AssertionError('wrong witness')
                        tool_diagnostic.update({'schemaVersion':1,'basis':'VISIBLE_UI_MARKERS_ONLY_NOT_EXECUTION_RECEIPT',
                            'scope':'EXACT_USER_EXCHANGE','selectorCoverage':'KNOWN_MARKERS_ONLY',
                            'callMarkers':1,'resultMarkers':0,'errorMarkers':0,'busyMarkers':0,'countOverflow':False})
                        return (0,0,True,True)
                source={'url':cdp.url,'digest':bridge.digest(cdp.url),'generation':1}
                request={'snapshot':True,'projectId':'alpha','source':source,'sentEvent':
                    {'eventId':'sent-one','message':'ordinary wake','messageDigest':bridge.digest('ordinary wake')}}
                with patch.object(bridge,'NewConversationSink',Sink), patch.object(adapter,'prepare_cdp_target',return_value=cdp), patch.object(adapter,'emit') as emitted:
                    if body_state!='complete':
                        with self.assertRaisesRegex(bridge.Attention,'SOURCE_REVIEW_USER_WITNESS_REQUIRED'):
                            adapter.source_snapshot(bridge,object(),request)
                        emitted.assert_not_called()
                    else:
                        adapter.source_snapshot(bridge,object(),request)
                        value=emitted.call_args.args[0]['snapshot']
                        self.assertEqual([m['text'] for m in value['messages']],['ordinary wake','Current answer'])
                        self.assertEqual(value['coverage']['returned'],2)
                        self.assertEqual(value['coverage']['omittedBeforeWindow'],2)
                        self.assertTrue(value['truncated'])
                        self.assertEqual(value['toolDiagnostics']['callMarkers'],1)
                        self.assertNotIn('PRIVATE_PREDECESSOR',json.dumps(value))
                self.assertTrue(budgets and all(value==(8192,False) for value in budgets))
                self.assertFalse(cdp.sent);self.assertEqual(cdp.keys,[])

    def test_ordinary_sent_snapshot_refuses_ambiguous_profiles_or_invalid_witness_before_browser(self):
        source={'url':'https://chatgpt.com/c/exact','digest':bridge.digest('https://chatgpt.com/c/exact'),'generation':1}
        witness={'eventId':'sent-one','message':'ordinary wake','messageDigest':bridge.digest('ordinary wake')}
        for changed in ({'message':'x'*2049},{'messageDigest':'0'*64},{'eventId':'bad/id'}):
            with patch.object(adapter,'prepare_cdp_target') as opened:
                with self.assertRaisesRegex(bridge.Attention,'SOURCE_SNAPSHOT_REQUEST_INVALID'):
                    adapter.source_snapshot(bridge,object(),{'snapshot':True,'projectId':'alpha','source':source,'sentEvent':witness|changed})
                opened.assert_not_called()
        with patch.object(adapter,'prepare_cdp_target') as opened:
            with self.assertRaisesRegex(bridge.Attention,'SOURCE_SNAPSHOT_REQUEST_INVALID'):
                adapter.source_snapshot(bridge,object(),{'snapshot':True,'projectId':'alpha','source':source,'sentEvent':witness,'reviewEvent':witness})
            opened.assert_not_called()

    def test_sent_review_snapshot_rejects_changed_digest_before_browser(self):
        source={"url":"https://chatgpt.com/c/exact","digest":bridge.digest("https://chatgpt.com/c/exact"),"generation":1}
        with patch.object(adapter,"prepare_cdp_target") as opened:
            with self.assertRaisesRegex(bridge.Attention,"SOURCE_SNAPSHOT_REQUEST_INVALID"):
                adapter.source_snapshot(bridge,object(),{"snapshot":True,"projectId":"alpha","source":source,
                    "reviewEvent":{"eventId":"review-one","message":"approved review","messageDigest":"0"*64}})
            opened.assert_not_called()

    def test_private_snapshot_refuses_frame_over_cap_and_ordinary_input_stays_bounded(self):
        cdp = FakeCdp()
        class Sink:
            def __init__(self, url, *_args):
                self.url, self.ui_timeout = url, 1
            def exact(self, url): return url == self.url
            def wait_for_page_readiness(self, _sb, current): return current
            def wait_for_idle(self, _cdp, _timeout): pass
            def readiness_reason(self, _cdp): return None
            def visible_message_snapshot(self, _cdp, *, max_message_bytes):
                return {"messages": [{"role": "ASSISTANT", "text": "done",
                                     "textComplete": True, "revisionComplete": True,
                                     "identityBasis": "UNIT_KEY"}], "truncated": False,
                        "coverage": {"visibleRoleCount": 1, "returned": 1,
                                     "oversized": "x" * adapter.SOURCE_SNAPSHOT_RESPONSE_BYTES}}
        source = {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}
        with patch.object(bridge, "NewConversationSink", Sink), \
                patch.object(adapter, "prepare_cdp_target", return_value=cdp), \
                patch.object(adapter, "emit") as emit:
            with self.assertRaisesRegex(bridge.Attention, "SOURCE_SNAPSHOT_TOO_LARGE"):
                adapter.source_snapshot(bridge, object(),
                                        {"snapshot": True, "projectId": "alpha", "source": source})
        emit.assert_not_called()
        with patch.object(sys, "stdin", types.SimpleNamespace(buffer=io.BytesIO(b" " * 8193 + b"\n"))):
            with self.assertRaisesRegex(ValueError, "invalid request"):
                adapter.read_request()
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_response_probe_waits_readonly_through_transient_plain_home(self):
        for initial in ["about:blank", "https://chatgpt.com/", "https://chat.openai.com/"]:
            with self.subTest(initial=initial):
                now=[0.0];cdp=FakeCdp();cdp.url=initial;samples=[]
                class Sink:
                    def observe_cooperative_response(self, browser, *_):
                        samples.append(browser.url)
                        if browser.url==initial:raise bridge.Attention("RESPONSE_TARGET_DRIFT")
                        return "RESPONSE_COMPLETE"
                def pause(seconds):
                    now[0]+=seconds
                    cdp.url="https://chatgpt.com/c/exact"
                stage=adapter.bounded_response_observation(bridge,Sink(),cdp,"approved",bridge.digest("approved"),
                    clock=lambda:now[0],sleep=pause)
                self.assertEqual(stage,"RESPONSE_COMPLETE")
                self.assertEqual(samples.count("https://chatgpt.com/c/exact"),2)
                self.assertFalse(cdp.sent);self.assertEqual(cdp.keys,[])

    def test_response_probe_never_accepts_persistent_home_or_waits_on_foreign_chat(self):
        for initial,elapsed in [("https://chatgpt.com/",1),("https://chatgpt.com/c/foreign",0),
                ("https://chatgpt.com/auth/login",0),("chrome-error://chromewebdata/",0),
                ({"value":"https://chatgpt.com/"},0)]:
            with self.subTest(initial=initial):
                now=[0.0];cdp=FakeCdp();cdp.url=initial
                class Sink:
                    def observe_cooperative_response(self,*_):raise bridge.Attention("RESPONSE_TARGET_DRIFT")
                def pause(seconds):now[0]+=seconds
                with self.assertRaisesRegex(bridge.Attention,"RESPONSE_TARGET_DRIFT"):
                    adapter.bounded_response_observation(bridge,Sink(),cdp,"approved",bridge.digest("approved"),
                        timeout=1,clock=lambda:now[0],sleep=pause)
                self.assertEqual(now[0],elapsed)
                self.assertFalse(cdp.sent);self.assertEqual(cdp.keys,[])

    def test_fresh_document_probe_waits_within_one_browser_and_requires_stability(self):
        now = [0.0]
        sleeps = []
        def pause(seconds):
            sleeps.append(seconds)
            now[0] += seconds
        cdp = FakeCdp()
        cdp.probe_stages = ["RESPONSE_PENDING", "RESPONSE_PENDING",
                            "RESPONSE_COMPLETE", "RESPONSE_COMPLETE"]
        result = adapter.bounded_response_observation(
            bridge, FakeProbeSink(cdp.url, None, 0, 0), cdp, "bounded wake",
            bridge.digest("bounded wake"), clock=lambda: now[0], sleep=pause,
        )
        self.assertEqual(result, "RESPONSE_COMPLETE")
        self.assertEqual(sleeps, [.5, .5, .25])
        self.assertEqual(len(cdp.timeline), 4)
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_pending_probe_has_fixed_budget_and_errors_are_not_retried(self):
        now = [0.0]
        cdp = FakeCdp()
        cdp.probe_stage = "RESPONSE_PENDING"
        sink = FakeProbeSink(cdp.url, None, 0, 0)
        def pause(seconds): now[0] += seconds
        self.assertEqual(adapter.bounded_response_observation(
            bridge, sink, cdp, "bounded wake", bridge.digest("bounded wake"),
            timeout=1, clock=lambda: now[0], sleep=pause,
        ), "RESPONSE_PENDING")
        self.assertEqual(now[0], 1)
        self.assertEqual(len(cdp.timeline), 3)
        cdp.url = "https://chatgpt.com/c/foreign"
        with self.assertRaisesRegex(bridge.Attention, "RESPONSE_TARGET_DRIFT"):
            adapter.bounded_response_observation(
                bridge, sink, cdp, "bounded wake", bridge.digest("bounded wake"),
                clock=lambda: now[0], sleep=pause,
            )
        self.assertEqual(len(cdp.timeline), 4)
        self.assertEqual(now[0], 1)

    def test_empty_user_mount_wait_is_bounded_and_requires_new_complete_proof(self):
        for frames, timeout, expected in (
            ([None, "RESPONSE_COMPLETE", "RESPONSE_COMPLETE"], 1, "RESPONSE_COMPLETE"),
            (["RESPONSE_COMPLETE", None, "RESPONSE_COMPLETE", "RESPONSE_COMPLETE"], 1, "RESPONSE_COMPLETE"),
            ([None, None, None], 1, "RESPONSE_USER_DOCUMENT_NOT_HYDRATED"),
            ([None], 0, "RESPONSE_USER_DOCUMENT_NOT_HYDRATED"),
        ):
            with self.subTest(frames=frames, timeout=timeout):
                now = [0.0]
                samples = list(frames)
                cdp = FakeCdp()
                class Sink:
                    def observe_cooperative_response(self, cdp, message, digest):
                        cdp.timeline.append("observe")
                        stage = samples.pop(0)
                        if stage is None:
                            raise bridge.Attention("RESPONSE_USER_DOCUMENT_NOT_HYDRATED")
                        return stage
                def pause(seconds): now[0] += seconds
                def observe():
                    return adapter.bounded_response_observation(
                        bridge, Sink(), cdp, "bounded wake", bridge.digest("bounded wake"),
                        timeout=timeout, clock=lambda: now[0], sleep=pause)
                if expected.startswith("RESPONSE_USER_"):
                    with self.assertRaisesRegex(bridge.Attention, expected):
                        observe()
                else:
                    self.assertEqual(observe(), expected)
                self.assertEqual(samples, [])
                self.assertLessEqual(now[0], timeout)
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys, [])

    def test_response_wait_never_retries_scope_or_nonempty_user_failures(self):
        for reason in ("RESPONSE_TARGET_DRIFT", "LOGIN_OR_PROFILE_REQUIRED",
                       "RESPONSE_EXACT_USER_MISSING_OR_AMBIGUOUS", "RESPONSE_SEQUENCE_DRIFT",
                       "RESPONSE_EXPECTED_USER_DUPLICATED", "RESPONSE_USER_REPRESENTATION_MISMATCH",
                       "RESPONSE_EXPECTED_USER_NOT_FOUND", "RESPONSE_USER_VIEW_CHANGED",
                       "RESPONSE_EXPECTED_USER_BODY_MISMATCH"):
            with self.subTest(reason=reason):
                sink = types.SimpleNamespace(observe_cooperative_response=lambda *args: None)
                with patch.object(sink, "observe_cooperative_response", side_effect=bridge.Attention(reason)) as sample:
                    with self.assertRaisesRegex(bridge.Attention, reason):
                        adapter.bounded_response_observation(
                            bridge, sink, FakeCdp(), "bounded wake", bridge.digest("bounded wake"),
                            clock=lambda: 0, sleep=lambda _: self.fail("refusal must not wait"))
                self.assertEqual(sample.call_count, 1)

        with self.assertRaisesRegex(bridge.Attention, "RESPONSE_PROBE_STATE_INVALID"):
            adapter.bounded_response_observation(
                bridge, types.SimpleNamespace(observe_cooperative_response=lambda *args: None),
                FakeCdp(), "bounded wake", bridge.digest("bounded wake"), clock=lambda: 0,
                sleep=lambda _: self.fail("malformed state must not wait"))

    def test_only_empty_user_and_empty_anchor_view_is_mount_pending(self):
        cdp = FakeCdp()
        expected = bridge.digest("bounded wake")
        with tempfile.TemporaryDirectory() as profile:
            sink = bridge.CdpSink(cdp.url, Path(profile), 1, 1)
            for users, anchor, reason in (
                ([], (0, 0), "RESPONSE_USER_DOCUMENT_NOT_HYDRATED"),
                ([], (1, 0), "RESPONSE_USER_REPRESENTATION_MISMATCH"),
                (["0" * 64], (0, 0), "RESPONSE_EXPECTED_USER_NOT_FOUND"),
                (["0" * 64], (1, 0), "RESPONSE_USER_REPRESENTATION_MISMATCH"),
                ([expected, expected], (2, 0), "RESPONSE_EXPECTED_USER_DUPLICATED"),
            ):
                with self.subTest(users=users, anchor=anchor), patch.object(
                    bridge.CdpSink, "post_submit_visible_any", return_value=False
                ), patch.object(bridge.CdpSink, "document_ready_state", return_value="complete"), patch.object(
                    bridge.CdpSink, "user_message_digests", return_value=users
                ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=anchor), \
                        self.assertRaisesRegex(bridge.Attention, reason):
                    sink.observe_cooperative_response(cdp, "bounded wake", expected)

    @staticmethod
    def probe_request(url="https://chatgpt.com/c/exact", event_id="review-1"):
        target = {"url": url, "digest": bridge.digest(url), "generation": 1}
        event = {"eventId": event_id, "message": "bounded wake", "targetGeneration": 1}
        receipt = {
            "schemaVersion": 1, "eventId": event_id, "targetGeneration": 1,
            "targetDigest": target["digest"],
            "messageDigest": bridge.digest(bridge.normalize_message(event["message"])),
            "sentUtc": 99, "evidence": "EXACT_USER_MESSAGE_APPENDED",
        }
        return {"observeResponse": True, "event": event, "target": target, "receipt": receipt}

    def test_missing_user_scope_hint_is_bounded_read_only_and_not_positive_evidence(self):
        header = "CatDesk bootstrap.\nProject: alpha\nIntent: owned-intent\nPredecessor: exact"
        message = header + "\n\nPRIVATE_HANDOFF_EXPECTED"
        for texts, reason in (
            ([header + " changed body"], "RESPONSE_EXPECTED_USER_BODY_MISMATCH"),
            ([header], "RESPONSE_EXPECTED_USER_BODY_MISMATCH"),
            ([header.replace("owned-intent", "other-intent") + " changed body"], "RESPONSE_EXPECTED_USER_NOT_FOUND"),
        ):
            with self.subTest(reason=reason), tempfile.TemporaryDirectory() as profile:
                cdp = FakeCdp()
                sink = bridge.CdpSink(cdp.url, Path(profile), 1, 1)
                observed = [bridge.digest(bridge.normalize_message(text)) for text in texts]
                with patch.object(sink, "post_submit_visible_any", return_value=False), patch.object(
                    sink, "document_ready_state", return_value="complete"
                ), patch.object(sink, "user_message_digests", return_value=observed), patch.object(
                    sink, "trusted_turn_anchor_state", return_value=(0, 0)
                ), patch.object(sink, "_user_message_texts", return_value=texts) as reader, patch.object(
                    sink, "response_snapshot", side_effect=AssertionError("scope hint must not read/promote assistant")
                ), self.assertRaisesRegex(bridge.Attention, reason) as error:
                    adapter.bounded_response_observation(
                        bridge, sink, cdp, message, bridge.digest(bridge.normalize_message(message)),
                        clock=lambda: 0, sleep=lambda _: self.fail("mismatch must not wait"))
                self.assertEqual(reader.call_count, 1)
                self.assertNotIn("PRIVATE_HANDOFF", str(error.exception))
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys, [])

    def test_scope_hint_refuses_changed_view_drift_and_private_query_errors(self):
        message = "exact header\n\nPRIVATE_HANDOFF_EXPECTED"
        with tempfile.TemporaryDirectory() as profile:
            cdp = FakeCdp()
            sink = bridge.CdpSink(cdp.url, Path(profile), 1, 1)
            texts = ["exact header changed body"]
            with patch.object(sink, "_user_message_texts", return_value=texts):
                self.assertEqual(sink.missing_user_reason(cdp, message, ["0" * 64]), "RESPONSE_USER_VIEW_CHANGED")
            with patch.object(sink, "_user_message_texts", side_effect=RuntimeError("PRIVATE_HANDOFF error")):
                self.assertEqual(sink.missing_user_reason(cdp, message, []), "RESPONSE_SEQUENCE_QUERY_FAILED")
            def drift(_cdp):
                cdp.url = "https://chatgpt.com/c/foreign"
                return texts
            with patch.object(sink, "_user_message_texts", side_effect=drift):
                self.assertEqual(sink.missing_user_reason(cdp, message, []), "RESPONSE_TARGET_DRIFT")
            cdp.url = sink.url
            with patch.object(cdp, "get_current_url", side_effect=RuntimeError("PRIVATE_TARGET")):
                self.assertEqual(sink.missing_user_reason(cdp, message, []), "RESPONSE_TARGET_QUERY_FAILED")
            with patch.object(sink, "_user_message_texts", side_effect=AssertionError("single-line hint must not query")):
                self.assertEqual(sink.missing_user_reason(cdp, "one line", []), "RESPONSE_EXPECTED_USER_NOT_FOUND")

    def test_initial_navigation_enters_cdp_directly_on_same_exact_url(self):
        cdp = FakeCdp()
        calls = []
        class SB:
            def __init__(self):
                self.cdp = None
            def uc_open_with_reconnect(self, *_args, **_kwargs):
                raise AssertionError("fresh CDP navigation must not UC-warm first")
            def activate_cdp_mode(self, *args, **kwargs):
                calls.append(("cdp", args, kwargs))
                self.cdp = cdp
        sb = SB()
        result = adapter.prepare_cdp_target(
            bridge, sb, "https://chatgpt.com/c/exact"
        )
        self.assertIs(cdp, result)
        self.assertEqual(
            [("cdp", ("https://chatgpt.com/c/exact",), {})],
            calls,
        )

    def run_attempt(self, acknowledgement, *, cdp_type=FakeCdp, sink_type=FakeSink, cooperative=False, message="bounded wake"):
        cdp = cdp_type()
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        target = {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}
        event = {"eventId": "review-1", "message": message, "targetGeneration": 1}
        emitted = []
        def ack():
            self.assertEqual(
                [item["stage"] for item in emitted],
                [
                    "CDP_REUSE_BEGIN",
                    "CDP_REUSE_DONE",
                    "TARGET_OPEN",
                    "READINESS_OBSERVED",
                    "PAGE_READY",
                    "CHAT_IDLE",
                    "PREWRITE_READY",
                    "RECEIPT_BASELINE_READY",
                    "PREWRITE_CONFIRMED",
                    "BEFORE_SUBMIT",
                ],
            )
            self.assertFalse(cdp.sent)
            self.assertEqual(cdp.draft, "")
            self.assertEqual(cdp.keys, [])
            return acknowledgement(cdp)
        with patch.object(bridge, "CdpSink", sink_type), patch.object(adapter, "read_request", ack), patch.object(adapter, "emit", emitted.append):
            try: adapter.attempt(bridge, sb, event, target, cooperative=cooperative)
            except bridge.Attention as error: return cdp, emitted, str(error)
        return cdp, emitted, None

    def test_success_preserves_sender_until_response_then_proves_durable_receipt(self):
        cdp, emitted, error = self.run_attempt(lambda cdp: {"submit": True})
        self.assertIsNone(error)
        self.assertTrue(cdp.sent)
        self.assertEqual(
            cdp.timeline,
            ["submit", "accepted", "response", "round-trip", "persisted-response", "confirm"],
        )
        self.assertEqual(
            [item["stage"] for item in emitted[-5:]],
            [
                "SUBMISSION_ACCEPTED",
                "GENERATION_WAIT",
                "RESPONSE_COMPLETED",
                "USER_MESSAGE_APPENDED",
                "SENT",
            ],
        )
        self.assertEqual(
            emitted[-2]["receipt"]["evidence"],
            "EXACT_USER_MESSAGE_APPENDED",
        )
        self.assertEqual(emitted[-2]["receipt"]["sentUtc"], 99)
        self.assertEqual(emitted[-1]["receipt"], emitted[-2]["receipt"])

    def test_private_task_context_uses_existing_large_message_path_without_exporting_key_or_body(self):
        # Public synthetic capability, never a real grant or provider send.
        key = "f" * 64
        message = "CatDesk private assigned-task context.\n" + json.dumps({
            "executionKey": key, "taskContract": {"objective": "bounded fixture " * 300}})
        self.assertGreater(len(message), 2048)
        cdp, emitted, error = self.run_attempt(lambda _: {"submit": True}, cooperative=True, message=message)
        self.assertIsNone(error)
        self.assertTrue(cdp.sent)
        self.assertEqual(cdp.keys[0][1], bridge.keyboard_safe_message(message))
        self.assertEqual(cdp.timeline, ["submit", "accepted", "response", "round-trip", "persisted-response", "confirm"])
        self.assertEqual(emitted[-1]["stage"], "SENT")
        self.assertEqual(emitted[-1]["receipt"]["messageDigest"], bridge.digest(bridge.normalize_message(message)))
        wire = json.dumps(emitted)
        self.assertNotIn(key, wire)
        self.assertNotIn("taskContract", wire)

    def test_cooperative_send_keeps_browser_until_completion_refresh_and_persisted_response(self):
        cdp, emitted, error = self.run_attempt(lambda _cdp: {"submit": True}, cooperative=True)
        self.assertIsNone(error)
        self.assertEqual(cdp.timeline, ["submit", "accepted", "response", "round-trip", "persisted-response", "confirm"])
        self.assertEqual([item["stage"] for item in emitted[-3:]],
                         ["RESPONSE_COMPLETED", "USER_MESSAGE_APPENDED", "SENT"])
        self.assertIn("RESPONSE_COMPLETED", [item["stage"] for item in emitted])
        self.assertEqual(emitted[-1]["receipt"], emitted[-2]["receipt"])

    def test_cooperative_delivery_keeps_uncertainty_when_fresh_receipt_fails(self):
        class UnprovenSink(FakeSink):
            def durable_receipt_round_trip(self, cdp, *, completed_response=False):
                raise bridge.PostSubmitUnknown("SUBMIT_RECEIPT_ROUND_TRIP_FAILED")
        cdp, emitted, error = self.run_attempt(lambda _cdp: {"submit": True},
                                               sink_type=UnprovenSink, cooperative=True)
        self.assertEqual(error, "SUBMIT_RECEIPT_ROUND_TRIP_FAILED")
        self.assertEqual(cdp.timeline, ["submit", "accepted", "response"])
        self.assertNotIn("SENT_PENDING_RESPONSE", [item["stage"] for item in emitted])

    def test_no_permission_never_submits(self):
        cdp, _, error = self.run_attempt(lambda cdp: {"submit": False})
        self.assertFalse(cdp.sent)
        self.assertEqual(error, "SUBMISSION_NOT_AUTHORIZED")

    def test_post_refresh_response_failure_preserves_one_send_and_cannot_report_sent(self):
        class MissingPersistedBody(FakeSink):
            def wait_for_persisted_response(self, cdp, message, *, allow_load_error=False):
                cdp.timeline.append("persisted-response-pending")
                raise bridge.PostSubmitUnknown("RESPONSE_PERSISTENCE_UNPROVEN")
        for cooperative in (False, True):
            with self.subTest(cooperative=cooperative):
                cdp, emitted, error = self.run_attempt(lambda _: {"submit": True},
                    sink_type=MissingPersistedBody, cooperative=cooperative)
                self.assertTrue(cdp.sent)
                self.assertEqual(cdp.timeline.count("submit"), 1)
                self.assertEqual(error, "RESPONSE_PERSISTENCE_UNPROVEN")
                self.assertFalse(any(frame["stage"] in {"SENT", "SENT_PENDING_RESPONSE", "USER_MESSAGE_APPENDED"}
                                     for frame in emitted))

    def test_exact_persisted_load_error_proves_delivery_without_response_completion(self):
        class LoadErrorSink(FakeSink):
            def wait_for_submission_accepted(self, cdp, prior, digest, message, *, accept_response_load_error=False):
                assert accept_response_load_error
                return super().wait_for_submission_accepted(cdp, prior, digest, message)

            def wait_for_response_completion(self, cdp, message, observer=None):
                cdp.timeline.append("load-error")
                raise bridge.PostSubmitUnknown("RESPONSE_LOAD_ERROR")

            def durable_receipt_round_trip(self, cdp, *, completed_response=False):
                assert completed_response
                super().durable_receipt_round_trip(cdp, completed_response=completed_response)

            def wait_for_persisted_response(self, cdp, message, *, allow_load_error=False):
                assert allow_load_error
                cdp.timeline.append("persisted-load-error")
                return "RESPONSE_LOAD_ERROR"

        cdp, emitted, error = self.run_attempt(lambda _: {"submit": True},
            sink_type=LoadErrorSink, cooperative=True)
        self.assertIsNone(error)
        self.assertEqual(cdp.timeline,
                         ["submit", "accepted", "load-error", "round-trip", "persisted-load-error", "confirm"])
        self.assertEqual([frame["stage"] for frame in emitted[-2:]],
                         ["USER_MESSAGE_APPENDED", "SENT_PENDING_RESPONSE"])
        self.assertEqual(emitted[-1]["responseError"], "RESPONSE_LOAD_ERROR")
        self.assertEqual(emitted[-1]["receipt"], emitted[-2]["receipt"])
        self.assertNotIn("RESPONSE_COMPLETED", [frame["stage"] for frame in emitted])

    def test_navigation_during_authorization_wait_never_submits(self):
        def navigate(cdp): cdp.url = "https://chatgpt.com/c/wrong"; return {"submit": True}
        cdp, _, error = self.run_attempt(navigate)
        self.assertFalse(cdp.sent)
        self.assertEqual(error, "TARGET_IDENTITY_MISMATCH")

    def test_draft_change_during_authorization_wait_never_submits(self):
        def edit(cdp): cdp.draft = "operator draft"; return {"submit": True}
        cdp, _, error = self.run_attempt(edit)
        self.assertFalse(cdp.sent)
        self.assertEqual(error, "EXISTING_DRAFT")

    def test_alternate_editor_is_used_after_submission_authorization(self):
        alternate = bridge.EDITOR_SELECTORS[1]
        case = self

        class AlternateEditorCdp(FakeCdp):
            def send_keys(self, selector, text, timeout):
                if selector == bridge.EDITOR:
                    raise RuntimeError("legacy selector is unavailable")
                case.assertEqual(alternate, selector)
                super().send_keys(selector, text, timeout)

        class AlternateEditorSink(FakeSink):
            def editor_selector(self, cdp, *, prevalidated=False):
                case.assertTrue(prevalidated)
                return alternate

        cdp, _emitted, error = self.run_attempt(
            lambda _cdp: {"submit": True},
            cdp_type=AlternateEditorCdp,
            sink_type=AlternateEditorSink,
        )
        self.assertIsNone(error)
        self.assertTrue(cdp.sent)
        self.assertEqual([(alternate, "bounded wake", 30)], cdp.keys)

    def test_multiline_message_never_sends_enter_during_typing(self):
        class EnterSensitiveCdp(FakeCdp):
            def send_keys(self, selector, text, timeout):
                if any(char in text for char in "\r\n\t"):
                    self.sent = True
                    raise AssertionError("CDP text entry submitted before guarded click")
                super().send_keys(selector, text, timeout)

        message = 'Review JSON: {"note":"two  spaces"}\r\nNext\tstep'
        cdp, emitted, error = self.run_attempt(
            lambda _cdp: {"submit": True}, cdp_type=EnterSensitiveCdp, message=message
        )
        self.assertIsNone(error)
        self.assertTrue(cdp.sent)
        self.assertEqual(cdp.keys[0][1], 'Review JSON: {"note":"two  spaces"}  Next step')
        self.assertEqual(
            emitted[-1]["receipt"]["messageDigest"],
            bridge.digest(bridge.normalize_message(message)),
        )

    def test_reconciliation_observes_only_and_never_submits(self):
        cdp = FakeCdp()
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        target = {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}
        event = {"eventId": "review-1", "message": "bounded wake", "targetGeneration": 1}
        emitted = []
        with patch.object(bridge, "CdpSink", FakeSink), patch.object(adapter, "emit", emitted.append):
            adapter.reconcile_submission(bridge, sb, event, target)
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.draft, "")
        # Reconciliation proves the existing USER receipt, then observes the
        # resulting assistant response without typing or re-submitting the wake.
        self.assertEqual(cdp.timeline, ["reconcile", "response"])
        self.assertEqual(cdp.reconciled_message, "bounded wake")
        self.assertEqual(
            [item["stage"] for item in emitted],
            [
                "CDP_REUSE_BEGIN",
                "CDP_REUSE_DONE",
                "TARGET_OPEN",
                "PAGE_READY",
                "USER_MESSAGE_APPENDED",
                "GENERATION_WAIT",
                "RESPONSE_COMPLETED",
                "SENT",
            ],
        )
        self.assertEqual(
            emitted[-4]["receipt"]["evidence"],
            "EXACT_USER_MESSAGE_APPENDED",
        )
        self.assertEqual(emitted[-1]["receipt"], emitted[-4]["receipt"])

    def test_cooperative_reconciliation_proves_existing_receipt_without_response_wait(self):
        cdp = FakeCdp()
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        target = {"url": cdp.url, "digest": bridge.digest(cdp.url), "generation": 1}
        event = {"eventId": "review-1", "message": "bounded wake", "targetGeneration": 1}
        emitted = []
        with patch.object(bridge, "CdpSink", FakeSink), patch.object(adapter, "emit", emitted.append):
            adapter.reconcile_submission(bridge, sb, event, target, cooperative=True)
        self.assertEqual(cdp.timeline, ["reconcile"])
        self.assertFalse(cdp.sent)
        self.assertEqual([item["stage"] for item in emitted[-2:]],
                         ["USER_MESSAGE_APPENDED", "SENT_PENDING_RESPONSE"])

    def test_read_only_probes_for_a_then_b_do_not_submit_or_block_one_another(self):
        emitted = []
        with patch.object(bridge, "CdpSink", FakeProbeSink), patch.object(
            adapter, "emit", emitted.append
        ), patch.object(adapter.time, "sleep"), patch.object(
            adapter.time, "monotonic", side_effect=range(100)
        ):
            for event_id, stage in (("project-a", "RESPONSE_PENDING"),
                                    ("project-b", "RESPONSE_COMPLETE")):
                cdp = FakeCdp()
                cdp.probe_stage = stage
                sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
                adapter.observe_response(bridge, sb, self.probe_request(event_id=event_id))
                self.assertFalse(cdp.sent)
                self.assertEqual(cdp.keys, [])
                self.assertTrue(all(item == "observe" for item in cdp.timeline))
                self.assertGreaterEqual(len(cdp.timeline), 2)
        terminal = [item for item in emitted if item.get("stage", "").startswith("RESPONSE_")]
        self.assertEqual([(item["eventId"], item["stage"]) for item in terminal],
                         [("project-a", "RESPONSE_PENDING"), ("project-b", "RESPONSE_COMPLETE")])
        self.assertTrue(all(set(item) == {"stage", "eventId", "targetGeneration",
                                              "targetDigest", "messageDigest"} for item in terminal))

    def test_response_probe_uses_existing_sink_budget_for_late_mount(self):
        now = [0.0]
        cdp = FakeCdp()
        cdp.probe_stage = "RESPONSE_COMPLETE"
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        frames = []

        class LateMount(FakeProbeSink):
            def observe_cooperative_response(self, browser, message, expected_digest):
                if now[0] < 12:
                    raise bridge.Attention("RESPONSE_USER_DOCUMENT_NOT_HYDRATED")
                return super().observe_cooperative_response(browser, message, expected_digest)

        def pause(seconds): now[0] += seconds

        with patch.object(bridge, "CdpSink", LateMount), \
                patch.object(adapter.time, "monotonic", side_effect=lambda: now[0]), \
                patch.object(adapter.time, "sleep", side_effect=pause), \
                patch.object(adapter, "emit", frames.append):
            adapter.observe_response(bridge, sb, self.probe_request())
        self.assertGreaterEqual(now[0], 12.25)
        self.assertLessEqual(now[0], 30)
        self.assertEqual(frames[-1]["stage"], "RESPONSE_COMPLETE")
        self.assertEqual(frames[-1]["eventId"], "review-1")
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_response_probe_existing_sink_budget_never_proves_an_empty_document(self):
        now = [0.0]
        cdp = FakeCdp()
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)

        class Unmounted(FakeProbeSink):
            def observe_cooperative_response(self, *_):
                raise bridge.Attention("RESPONSE_USER_DOCUMENT_NOT_HYDRATED")

        def pause(seconds): now[0] += seconds

        with patch.object(bridge, "CdpSink", Unmounted), \
                patch.object(adapter.time, "monotonic", side_effect=lambda: now[0]), \
                patch.object(adapter.time, "sleep", side_effect=pause), \
                patch.object(adapter, "emit") as emitted:
            with self.assertRaisesRegex(bridge.Attention, "RESPONSE_USER_DOCUMENT_NOT_HYDRATED"):
                adapter.observe_response(bridge, sb, self.probe_request())
        self.assertEqual(now[0], 30)
        self.assertFalse(any(call.args[0].get("stage") == "RESPONSE_COMPLETE"
                             for call in emitted.call_args_list))
        self.assertFalse(cdp.sent)
        self.assertEqual(cdp.keys, [])

    def test_probe_rejects_wrong_chat_and_mismatched_receipt_before_any_write(self):
        class StuckCdp(FakeCdp):
            def __init__(self):
                super().__init__()
                self.url = "https://chatgpt.com/c/other"
                self.probe_stage = "RESPONSE_COMPLETE"
            def get(self, url): pass
        cdp = StuckCdp()
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        emitted = []
        with patch.object(bridge, "CdpSink", FakeProbeSink), patch.object(adapter, "emit", emitted.append):
            with self.assertRaisesRegex(bridge.Attention, "RESPONSE_TARGET_DRIFT"):
                adapter.observe_response(bridge, sb, self.probe_request())
            wrong = self.probe_request()
            wrong["receipt"]["messageDigest"] = "0" * 64
            with self.assertRaisesRegex(bridge.Attention, "RESPONSE_PROBE_RECEIPT_INVALID"):
                adapter.observe_response(bridge, sb, wrong)
        self.assertEqual(cdp.keys, [])
        self.assertFalse(cdp.sent)
        self.assertFalse(any(item.get("stage") == "RESPONSE_COMPLETE" for item in emitted))

    def test_probe_diagnostic_is_closed_and_scoped_to_each_independent_sink(self):
        class Diagnosed(FakeProbeSink):
            def observe_cooperative_response(self, cdp, message, expected_digest):
                self.response_observation_reason = cdp.reason
                return super().observe_cooperative_response(cdp, message, expected_digest)
        frames = []
        with patch.object(bridge, "CdpSink", Diagnosed), patch.object(adapter, "emit", frames.append), \
                patch.object(adapter.time, "sleep"), patch.object(adapter.time, "monotonic", side_effect=range(1000)):
            for event_id, stage, reason in [("alpha", "RESPONSE_PENDING", "ASSISTANT_BODY_UNPROVEN"),
                    ("beta", "RESPONSE_COMPLETE", "COMPLETE"),
                    ("gamma", "RESPONSE_PENDING", "PRIVATE_PAGE_TEXT"),
                    ("delta", "RESPONSE_COMPLETE", "GENERATION_ACTIVE")]:
                cdp = FakeCdp(); cdp.probe_stage = stage; cdp.reason = reason
                sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
                if event_id in {"gamma", "delta"}:
                    with self.assertRaisesRegex(bridge.Attention, "RESPONSE_PROBE_DIAGNOSTIC_INVALID"):
                        adapter.observe_response(bridge, sb, self.probe_request(event_id=event_id))
                else:
                    adapter.observe_response(bridge, sb, self.probe_request(event_id=event_id))
                self.assertFalse(cdp.sent); self.assertEqual(cdp.keys, [])
        terminal = [frame for frame in frames if "diagnosticReason" in frame]
        self.assertEqual([(frame["eventId"], frame["diagnosticReason"]) for frame in terminal],
            [("alpha", "ASSISTANT_BODY_UNPROVEN"), ("beta", "COMPLETE")])

    def test_completion_control_metadata_is_scoped_and_invalid_metadata_cannot_emit(self):
        controls = dict.fromkeys(bridge.RESPONSE_CONTROL_COUNTS, 0)
        controls.update(dict.fromkeys(bridge.RESPONSE_CONTROL_FLAGS, False))
        controls['assistantBodyPresent'] = True
        class Diagnosed(FakeProbeSink):
            def observe_cooperative_response(self, cdp, message, expected_digest):
                self.response_observation_reason = 'ASSISTANT_COMPLETION_ACTION_UNPROVEN'
                self.response_observation_controls = cdp.controls
                return super().observe_cooperative_response(cdp, message, expected_digest)
        frames = []
        with patch.object(bridge, 'CdpSink', Diagnosed), patch.object(adapter, 'emit', frames.append), \
                patch.object(adapter.time, 'sleep'), patch.object(adapter.time, 'monotonic', side_effect=range(1000)):
            for event_id, shape in [('invalid', controls | {'label':'PRIVATE_DRAFT'}), ('valid', controls)]:
                cdp = FakeCdp(); cdp.probe_stage = 'RESPONSE_PENDING'; cdp.controls = shape
                sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
                if event_id == 'invalid':
                    with self.assertRaisesRegex(bridge.Attention, 'RESPONSE_PROBE_DIAGNOSTIC_INVALID'):
                        adapter.observe_response(bridge, sb, self.probe_request(event_id=event_id))
                else:
                    adapter.observe_response(bridge, sb, self.probe_request(event_id=event_id))
                self.assertFalse(cdp.sent); self.assertEqual(cdp.keys, [])
        terminal = [frame for frame in frames if 'completionControls' in frame]
        self.assertEqual(len(terminal), 1)
        self.assertEqual(terminal[0]['eventId'], 'valid')
        self.assertEqual(terminal[0]['completionControls'], controls)
        self.assertNotIn('PRIVATE_DRAFT', json.dumps(terminal))

    def test_probe_rejects_boolean_generation_and_schema_before_browser_open(self):
        class NoBrowser:
            @property
            def cdp(self):
                raise AssertionError("invalid receipt must not open browser")
        for field_path in (("event", "targetGeneration"),
                           ("receipt", "targetGeneration"),
                           ("receipt", "schemaVersion")):
            with self.subTest(field_path=field_path):
                request = self.probe_request()
                request[field_path[0]][field_path[1]] = True
                with self.assertRaisesRegex(bridge.Attention, "RESPONSE_PROBE_RECEIPT_INVALID"):
                    adapter.observe_response(bridge, NoBrowser(), request)

    def test_transient_completed_frame_becomes_pending_on_second_read(self):
        cdp = FakeCdp()
        cdp.probe_stages = ["RESPONSE_COMPLETE", "RESPONSE_PENDING"]
        sb = types.SimpleNamespace(cdp=cdp, activate_cdp_mode=lambda url: None)
        emitted = []
        with patch.object(bridge, "CdpSink", FakeProbeSink), patch.object(
            adapter, "emit", emitted.append
        ), patch.object(adapter.time, "sleep") as pause:
            adapter.observe_response(bridge, sb, self.probe_request())
        pause.assert_called_once_with(.25)
        self.assertEqual(cdp.timeline, ["observe", "observe"])
        self.assertEqual(emitted[-1]["stage"], "RESPONSE_PENDING")
        self.assertFalse(cdp.sent)

    def test_probe_requires_latest_exact_user_and_usable_completed_assistant(self):
        with tempfile.TemporaryDirectory() as profile:
            sink = bridge.CdpSink("https://chatgpt.com/c/exact", Path(profile), 1, 1)
            cdp = FakeCdp()
            expected = bridge.digest("bounded wake")
            with patch.object(bridge.CdpSink, "post_submit_visible_any", return_value=False), patch.object(
                bridge.CdpSink, "document_ready_state", return_value="complete"
            ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=(1, 0)), patch.object(
                bridge.CdpSink, "user_message_digests", return_value=[expected, bridge.digest("newer user")]
            ), patch.object(bridge.CdpSink, "editor_state", return_value=("ready", True)), patch.object(
                bridge.CdpSink, "response_snapshot", return_value=(0, 0, True, True)
            ):
                with self.assertRaisesRegex(bridge.Attention, "RESPONSE_SEQUENCE_DRIFT"):
                    sink.observe_cooperative_response(cdp, "bounded wake", expected)
            with patch.object(bridge.CdpSink, "post_submit_visible_any", return_value=False), patch.object(
                bridge.CdpSink, "document_ready_state", return_value="complete"
            ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=(1, 0)), patch.object(
                bridge.CdpSink, "user_message_digests", return_value=[expected]
            ), patch.object(bridge.CdpSink, "editor_state", return_value=("ready", True)), patch.object(
                bridge.CdpSink, "response_snapshot", return_value=(0, 0, True, False)
            ) as response:
                self.assertEqual(sink.observe_cooperative_response(cdp, "bounded wake", expected), "RESPONSE_PENDING")
                response.assert_called_once_with(cdp, "bounded wake", require_usable_body=True, diagnostic={})
            with patch.object(bridge.CdpSink, "post_submit_visible_any", return_value=False), patch.object(
                bridge.CdpSink, "document_ready_state", return_value="complete"
            ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=(1, 0)), patch.object(
                bridge.CdpSink, "user_message_digests", return_value=[expected]
            ), patch.object(bridge.CdpSink, "editor_state", return_value=("ready", True)), patch.object(
                bridge.CdpSink, "response_snapshot", return_value=(0, 0, True, True)
            ):
                self.assertEqual(sink.observe_cooperative_response(cdp, "bounded wake", expected), "RESPONSE_COMPLETE")
            with patch.object(bridge.CdpSink, "post_submit_visible_any", return_value=False), patch.object(
                bridge.CdpSink, "document_ready_state", return_value="complete"
            ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=(1, 0)), patch.object(
                bridge.CdpSink, "user_message_digests", return_value=[expected]
            ), patch.object(bridge.CdpSink, "editor_state", return_value=("ready", True)), patch.object(
                bridge.CdpSink, "response_snapshot",
                side_effect=bridge.PostSubmitUnknown("RESPONSE_COMPLETION_UNPROVEN")
            ):
                with self.assertRaisesRegex(bridge.Attention, "RESPONSE_STATE_UNPROVEN"):
                    sink.observe_cooperative_response(cdp, "bounded wake", expected)
            with patch.object(bridge.CdpSink, "post_submit_visible_any", return_value=False), patch.object(
                bridge.CdpSink, "document_ready_state", return_value="complete"
            ), patch.object(bridge.CdpSink, "trusted_turn_anchor_state", return_value=(1, 0)), patch.object(
                bridge.CdpSink, "user_message_digests", return_value=[expected]
            ), patch.object(bridge.CdpSink, "editor_state", return_value=("ready", True)), patch.object(
                bridge.CdpSink, "response_snapshot", side_effect=bridge.PostSubmitUnknown("RESPONSE_LOAD_ERROR")
            ), patch.object(bridge.CdpSink, "click_response_timeout_retry") as retry:
                with self.assertRaisesRegex(bridge.Attention, "^RESPONSE_LOAD_ERROR$"):
                    sink.observe_cooperative_response(cdp, "bounded wake", expected)
                retry.assert_not_called()

    def test_controls_only_assistant_is_not_usable_or_complete(self):
        node_exe = shutil.which("node")
        if node_exe is None:
            self.skipTest("Node.js is unavailable for the isolated DOM fixture")
        harness = r"""
            const fs = require('fs');
            const withBody = __WITH_BODY__;
            const withAssistantAction = __WITH_ASSISTANT_ACTION__;
            // The response reader now requires actual USER provenance rather
            // than text borrowed from this synthetic paired container.
            const userBody = {
                nodeType: 1, tagName: 'DIV',
                childNodes: [{nodeType: 3, nodeValue: 'exact wake message'}],
                getAttribute: () => null, hasAttribute: () => false,
                querySelectorAll: () => [], cloneNode() {return this;}
            };
            const user = {
                matches: selector => selector.includes("data-message-author-role='user'"),
                contains: node => node === user,
                querySelector: () => userBody,
                querySelectorAll: () => []
            };
            const body = {
                textContent: 'A useful answer',
                contains: () => false,
                getClientRects: () => [1],
                cloneNode: () => ({textContent: 'A useful answer', querySelectorAll: () => []})
            };
            let turn;
            const assistant = {
                innerText: withBody ? 'A useful answer Copy Regenerate' : 'Copy Regenerate',
                textContent: withBody ? 'A useful answer Copy Regenerate' : 'Copy Regenerate',
                parentElement: null,
                getClientRects: () => [1],
                getAttribute: name => name === 'data-message-author-role' ? 'assistant' : null,
                matches: () => false,
                closest: selector => selector === '[data-content-search-turn-key]' ? turn : null,
                // The reader collects all body blocks, not just querySelector's
                // first block. Model that real DOM API for the positive case.
                querySelectorAll: selector => selector.includes('data-message-content') && withBody ? [body] :
                    selector === "button[data-testid='copy-turn-action-button']" &&
                    withAssistantAction ? [{}] : [],
                querySelector: selector => selector.includes('data-message-content') && withBody ? body :
                    selector === '[data-chatgpt-selection-message-id]' && withBody ?
                        {getAttribute: () => null} : null
            };
            turn = {
                innerText: 'exact wake message ' + assistant.innerText,
                textContent: 'exact wake message ' + assistant.textContent,
                parentElement: null,
                getClientRects: () => [1],
                getAttribute: name => name === 'data-content-search-turn-key' ? 'turn-1' : null,
                matches: selector => selector === '[data-content-search-turn-key]',
                closest: selector => selector === '[data-content-search-turn-key]' ? turn : null,
                contains: element => element === assistant,
                compareDocumentPosition: element => element === assistant ? 4 : 0,
                querySelectorAll: selector => selector === '[data-content-search-unit-key]' ? [assistant] :
                    selector.includes("data-message-author-role='user'") ? [user] : [],
                querySelector: selector => selector === "button[data-testid='copy-turn-action-button']" ? {} : null
            };
            assistant.parentElement = turn;
            global.Node = {DOCUMENT_POSITION_FOLLOWING: 4};
            global.window = {getComputedStyle: () => ({visibility: 'visible', display: 'block'})};
            global.document = {querySelectorAll: selector => {
                if (selector === 'div, span, p') return [];
                if (selector.includes('[data-content-search-turn-key]') &&
                    selector.includes('[data-user-message-bubble]')) return [turn, assistant];
                if (selector === "[data-message-author-role='assistant'], article[data-turn='assistant']")
                    return [assistant];
                if (selector === "[data-message-author-role='user'], [data-message-author-role='assistant']")
                    return [assistant];
                return [];
            }};
            process.stdout.write(JSON.stringify(eval(fs.readFileSync(0, 'utf8'))));
        """
        class NodeCdp:
            def __init__(self, with_body, with_assistant_action=False):
                self.with_body = with_body
                self.with_assistant_action = with_assistant_action
            def evaluate(self, script):
                result = subprocess.run(
                    [node_exe, "-e", harness.replace("__WITH_BODY__", str(self.with_body).lower())
                     .replace("__WITH_ASSISTANT_ACTION__", str(self.with_assistant_action).lower())],
                    input=script, text=True, capture_output=True, timeout=10,
                )
                if result.returncode:
                    raise AssertionError(result.stderr)
                return json.loads(result.stdout)

        with tempfile.TemporaryDirectory() as profile:
            sink = bridge.NewConversationSink("https://chatgpt.com/c/exact", Path(profile), 1, 1)
            controls_only = NodeCdp(False)
            self.assertEqual(
                sink.response_snapshot(controls_only, "exact wake message", require_usable_body=True),
                (0, 0, True, False),
            )
            snapshot = sink.visible_message_snapshot(controls_only)
            self.assertEqual(snapshot["messages"][-1]["text"], "Copy Regenerate")
            self.assertFalse(snapshot["messages"][-1]["textComplete"])
            with self.assertRaisesRegex(bridge.Attention, "BOOTSTRAP_SOURCE_ASSISTANT_UNAVAILABLE"):
                sink.require_usable_latest_assistant(controls_only, source=True)
            usable = NodeCdp(True)
            self.assertEqual(
                sink.response_snapshot(usable, "exact wake message", require_usable_body=True),
                (0, 0, True, False),
            )
            self.assertEqual(
                sink.response_snapshot(usable, "exact wake message", require_usable_body=False),
                (0, 0, True, True),
            )
            self.assertTrue(sink.visible_message_snapshot(usable)["messages"][-1]["textComplete"])
            completed = NodeCdp(True, with_assistant_action=True)
            self.assertEqual(
                sink.response_snapshot(completed, "exact wake message", require_usable_body=True),
                (0, 0, True, True),
            )

    def test_startup_reason_attributes_only_unambiguous_permission_paths(self):
        profile = adapter.ROOT / "browser-profile"
        downloads = adapter.ROOT / "downloaded_files"
        for filename, expected in [
            (profile, "BROWSER_PROFILE_ACCESS_DENIED"),
            (profile / "secret", "BROWSER_PROFILE_ACCESS_DENIED"),
            (downloads / "secret.lock", "BROWSER_DOWNLOADS_ACCESS_DENIED"),
            (adapter.ROOT / "browser-profile-copy", "BROWSER_STARTUP_ACCESS_DENIED"),
            (profile / ".." / "secret", "BROWSER_STARTUP_ACCESS_DENIED"),
            (Path("browser-profile/secret"), "BROWSER_STARTUP_ACCESS_DENIED"),
            (adapter.ROOT.parent / "browser-profile", "BROWSER_STARTUP_ACCESS_DENIED"),
        ]:
            with self.subTest(filename=filename):
                error = PermissionError(13, "private details", str(filename))
                self.assertEqual(adapter.startup_reason(error), expected)
        error = PermissionError(13, "private details", str(profile))
        error.filename2 = str(downloads)
        self.assertEqual(adapter.startup_reason(error), "BROWSER_STARTUP_ACCESS_DENIED")

    @unittest.skipUnless(sys.platform == "win32", "Win32 verbatim path")
    def test_startup_reason_handles_verbatim_drive_downloads_only_under_root(self):
        for root, expected in [
            (adapter.ROOT, "BROWSER_DOWNLOADS_ACCESS_DENIED"),
            (adapter.ROOT.parent, "BROWSER_STARTUP_ACCESS_DENIED"),
        ]:
            filename = "\\\\?\\" + str(root / "downloaded_files" / "private.lock")
            self.assertEqual(adapter.startup_reason(PermissionError(13, "private", filename)), expected)

    def test_startup_reason_emits_only_redacted_attention_before_ready(self):
        def denied(**kwargs):
            raise PermissionError(13, "private error", str(adapter.ROOT / "downloaded_files" / "private.lock"))

        channel = io.StringIO()
        with patch.object(adapter, "CHANNEL", channel), patch.object(adapter, "load_primitives"), \
                patch.object(adapter, "read_request", return_value={"initialize": True}), \
                patch.dict(sys.modules, {"seleniumbase": types.SimpleNamespace(SB=denied)}), \
                patch.object(adapter, "read_job_request") as read_job:
            adapter.main()
            read_job.assert_not_called()
        self.assertEqual(json.loads(channel.getvalue()), {
            "stage": "ATTENTION", "reason": "BROWSER_DOWNLOADS_ACCESS_DENIED",
        })

    def test_startup_reason_is_fixed_and_non_sensitive(self):
        session_not_created = type("SessionNotCreatedException", (Exception,), {})
        webdriver_error = type("WebDriverException", (Exception,), {})
        self.assertEqual(adapter.startup_reason(PermissionError("secret path")), "BROWSER_STARTUP_ACCESS_DENIED")
        self.assertEqual(adapter.startup_reason(FileNotFoundError("secret path")), "BROWSER_BINARY_OR_DRIVER_MISSING")
        self.assertEqual(adapter.startup_reason(session_not_created("secret browser detail")), "BROWSER_SESSION_NOT_CREATED")
        self.assertEqual(adapter.startup_reason(webdriver_error("secret browser detail")), "BROWSER_DRIVER_START_FAILED")
        self.assertEqual(adapter.startup_reason(RuntimeError("secret browser detail")), "BROWSER_SESSION_UNAVAILABLE")


if __name__ == "__main__": unittest.main()
