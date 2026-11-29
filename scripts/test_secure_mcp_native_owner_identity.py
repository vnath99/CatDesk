"""Bounded, isolated Windows qualification of the vendor's native owner guards.

No runtime is connected or created. Synthetic alias records refer only to one
child started here. A passing fixture is not production migration authority,
Windows Job independence, or proof of atomic compare-and-signal behavior.
"""
from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

CANDIDATE_SHA256 = "e0b2f25d08f24a4ddb7a04f3d43b62f88d4b18a5b20f2e478295cd8f353f21e5"
ALIAS = "catdesk-disposable-owner-fixture"
TUNNEL_ID = "tunnel_" + "0" * 32


def need(ok: bool, code: str) -> None:
    if not ok:
        raise RuntimeError(code)


def sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def identity(child: subprocess.Popen) -> dict[str, str]:
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
    kernel.GetProcessTimes.restype = wintypes.BOOL
    kernel.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
    kernel.QueryFullProcessImageNameW.restype = wintypes.BOOL
    creation, exited, system, user = (wintypes.FILETIME() for _ in range(4))
    handle = wintypes.HANDLE(int(child._handle))
    need(bool(kernel.GetProcessTimes(handle, ctypes.byref(creation), ctypes.byref(exited), ctypes.byref(system), ctypes.byref(user))), "FIXTURE_PROCESS_TIME_UNPROVEN")
    name = ctypes.create_unicode_buffer(32768)
    size = wintypes.DWORD(len(name))
    need(bool(kernel.QueryFullProcessImageNameW(handle, 0, name, ctypes.byref(size))), "FIXTURE_PROCESS_IMAGE_UNPROVEN")
    ticks = (creation.dwHighDateTime << 32) | creation.dwLowDateTime
    return {"pid_start_time": str((ticks - 116444736000000000) * 100), "pid_executable": os.path.normpath(name.value)}


def write_json(path: Path, value: object) -> None:
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def run(client: Path) -> dict:
    need(os.name == "nt", "WINDOWS_FIXTURE_REQUIRED")
    workspace = Path(__file__).resolve().parents[1]
    target = (workspace / "target").resolve(strict=True)
    client = client.resolve(strict=True)
    need(client.is_relative_to(target) and client.is_file() and not client.is_symlink(), "DISPOSABLE_CLIENT_REQUIRED")
    need(client.stat().st_size <= 134217728 and sha(client) == CANDIDATE_SHA256, "OFFICIAL_FIXTURE_CLIENT_CHANGED")
    evidence = target / "nov29-canonical-runtime-owner-api" / "official-v0.0.21-disposable-qualification"
    evidence.mkdir(parents=True, exist_ok=True)
    fixture = Path(tempfile.mkdtemp(prefix="owned-process-", dir=evidence)).resolve(strict=True)
    need(fixture.parent == evidence.resolve(strict=True), "FIXTURE_ROOT_UNPROVEN")
    started = time.monotonic()
    child = None
    results = []
    failure = None
    try:
        child = subprocess.Popen([sys.executable, "-I", "-S", "-c", "import time; time.sleep(75)"], cwd=fixture,
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        original = identity(child)
        for label in ["missing-identity", "wrong-start", "wrong-image", "matched-identity"]:
            need(time.monotonic() - started < 55 and child.poll() is None, "FIXTURE_BUDGET_OR_CHILD_EXITED")
            root = fixture / label
            profiles = root / "profiles"
            profiles.mkdir(parents=True)
            record = {"alias": ALIAS, "tunnel_id": TUNNEL_ID, "profile_name": "fixture", "profile_dir": str(profiles),
                      "profile_path": str(profiles / "fixture.yaml"), "config_path": str(profiles / "fixture.yaml"),
                      "admin_profile": "fixture-admin", "mode": "process", "pid": child.pid,
                      "target_kind": "server_url", "target_value": "http://127.0.0.1:9/mcp", "health_url_file": "", "command": "FIXTURE_ONLY", "started_at": "2026-11-29T00:00:00Z"}
            if label != "missing-identity":
                record.update(original)
            if label == "wrong-start":
                record["pid_start_time"] = str(int(original["pid_start_time"]) + 100)
            if label == "wrong-image":
                record["pid_executable"] = str(root / "not-the-fixture.exe")
            write_json(root / "aliases.yaml", {ALIAS: {k: record[k] for k in ["alias", "tunnel_id", "profile_name", "profile_dir", "profile_path", "config_path", "admin_profile"]}})
            write_json(root / "processes.yaml", {ALIAS: record})
            write_json(root / "admin_profiles.yaml", {"active_profile": "fixture-admin", "profiles": {"fixture-admin": {"name": "fixture-admin", "control_plane_base_url": "http://127.0.0.1:9", "admin_key": "env:CATDESK_TEST_ONLY_UNUSED"}}})
            before = sha(root / "processes.yaml")
            env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CATDESK_", "CONTROL_PLANE_", "MCP_", "OPENAI_", "TUNNEL_CLIENT_"))}
            env["TUNNEL_CLIENT_STATE_DIR"] = str(root)
            env["TUNNEL_CLIENT_PROFILE_DIR"] = str(profiles)
            native = subprocess.run([str(client), "runtimes", "stop", ALIAS, "--admin-profile", "fixture-admin", "--json"], cwd=root,
                                    env=env, capture_output=True, text=True, encoding="utf-8", timeout=12)
            need(len(native.stdout) <= 131072 and len(native.stderr) <= 32768, "FIXTURE_OUTPUT_BOUND_EXCEEDED")
            (evidence / (label + ".stdout.private.json")).write_text(native.stdout, encoding="utf-8")
            (evidence / (label + ".stderr.private.txt")).write_text(native.stderr, encoding="utf-8")
            reply = json.loads(native.stdout)
            if label == "missing-identity":
                need(native.returncode == 2 and "no stable identity" in reply.get("stop_error", "") and child.poll() is None,
                     "NATIVE_BARE_PID_NOT_REFUSED")
                need(sha(root / "processes.yaml") == before, "BARE_PID_REFUSAL_CHANGED_METADATA")
                state = "BARE_PID_REFUSED_METADATA_PRESERVED"
            elif label == "matched-identity":
                need(native.returncode == 0 and reply.get("stopped") is True, "NATIVE_MATCHED_STOP_UNPROVEN")
                child.wait(timeout=5)
                state = "EXACT_FIXTURE_STOPPED"
            else:
                need(native.returncode == 0 and reply.get("already_stopped") is True and child.poll() is None,
                     "NATIVE_MISMATCH_SIGNALED_FIXTURE")
                state = "MISMATCH_NOT_SIGNALED_LOCAL_RECORD_RETIRED"
            results.append({"case": label, "exitCode": native.returncode, "result": state})
    except Exception as error:
        failure = str(error) if isinstance(error, RuntimeError) else type(error).__name__
        raise
    finally:
        if child is not None and child.poll() is None:
            child.terminate()  # Only this Popen-owned fixture handle; never a selected PID.
            child.wait(timeout=5)
        exited = child is None or child.poll() is not None
        need(exited, "OWNED_FIXTURE_CLEANUP_UNPROVEN")
        need(fixture.resolve(strict=True).parent == evidence.resolve(strict=True) and not fixture.is_symlink(), "FIXTURE_CLEANUP_SCOPE_UNPROVEN")
        import shutil
        shutil.rmtree(fixture)
        report = {"state": "PASS" if failure is None else "FAILED", "failure": failure, "checks": results,
                  "candidateSha256": CANDIDATE_SHA256, "elapsedMilliseconds": int((time.monotonic() - started) * 1000),
                  "ownedChildStarted": child is not None, "ownedChildExited": exited, "fixtureStateRemoved": not fixture.exists(),
                  "nativeConnectOrCreateInvocations": 0, "installedClientReplaced": False, "productionStateUsed": False,
                  "credentialValuesUsed": False, "nativeCodexModelCalls": 0,
                  "notProven": ["atomic compare-and-signal", "conditional alias expectation", "legacy identity enrollment", "persistent Windows owner", "production or Web acceptance"]}
        write_json(evidence / "native-identity-fixture.private.json", report)
    return report


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client", required=True, type=Path)
    args = parser.parse_args()
    print(json.dumps(run(args.client), separators=(",", ":")))


if __name__ == "__main__":
    main()
