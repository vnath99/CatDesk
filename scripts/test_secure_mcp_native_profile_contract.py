"""Opt-in pinned-client generator test using isolated synthetic metadata.

The old native client reuses an owned Windows sleep child in the fixture only.
That artificial record supplies no production runtime or owner qualification.
All endpoints and keys are synthetic; no browser or real runtime is launched.
"""
import argparse
import ctypes
from ctypes import wintypes
import hashlib
import datetime
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PIN = "fcc85a69ec0ad82518e4f8964f60c45e31787957782a0fc9c1b0c44e82d61b9b"
ALIAS = "catdesk-native-source-fixture"
TUNNEL = "tunnel_" + "a" * 32
PS = r"""
$ErrorActionPreference='Stop'
$tokens=$null;$errors=$null
foreach($definition in @(
 @('setup-secure-mcp.ps1',@('Get-ExistingSecureMcpStateDirectory','Get-SecureMcpNativeProfilePreimage','Assert-SecureMcpExistingRuntimeProfile','Assert-SecureMcpAdminProfileBinding')),
 @('catdesk-release-recovery.ps1',@('ConvertFrom-CatDeskLiteralJson'))
)){
 $ast=[Management.Automation.Language.Parser]::ParseFile((Join-Path $env:CATDESK_FIXTURE_SOURCE ('scripts\'+$definition[0])),[ref]$tokens,[ref]$errors)
 if($errors.Count){throw 'SOURCE_PARSE_FAILED'}
 foreach($name in $definition[1]){
  $node=$ast.Find({param($n)$n -is [Management.Automation.Language.FunctionDefinitionAst] -and $n.Name -ceq $name}.GetNewClosure(),$true)
  if($null -eq $node){throw 'FIXTURE_FUNCTION_UNAVAILABLE'}
  . ([scriptblock]::Create($node.Extent.Text))
 }
}
$RuntimeAlias=$env:CATDESK_FIXTURE_ALIAS;$TunnelId=$env:CATDESK_FIXTURE_TUNNEL
$root=$env:TUNNEL_CLIENT_STATE_DIR
$status=[pscustomobject]@{health_url_file=(Join-Path $root ('health\'+$RuntimeAlias+'.url'));process=[pscustomobject]@{log_path=(Join-Path $root ('logs\'+$RuntimeAlias+'.log'))};admin_profile='fixture-admin'}
$profile=[IO.File]::Open($env:CATDESK_FIXTURE_PROFILE,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
$admin=[IO.File]::Open((Join-Path $root 'admin_profiles.yaml'),[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
try{
 $binding=Assert-SecureMcpExistingRuntimeProfile -File $profile -Status $status -Target $env:CATDESK_FIXTURE_TARGET
 Assert-SecureMcpAdminProfileBinding -File $admin -Status $status -ProfileBinding $binding
 [pscustomobject]@{profileAccepted=$true;adminAccepted=$true;predictedSha256=$binding.NativeProfileSha256}|ConvertTo-Json -Compress
}finally{$profile.Dispose();$admin.Dispose()}
"""

def require(value, code):
    if not value:
        raise RuntimeError(code)

def read_pin(path):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                  wintypes.LPVOID, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    kernel.CreateFileW.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    handle = kernel.CreateFileW(str(path), 0x80000000, 1, None, 3, 0, None)
    require(handle != wintypes.HANDLE(-1).value, "FIXTURE_READ_PIN_UNAVAILABLE")
    return kernel, handle

def invoke(arguments, environment, stdout_path, stderr_path):
    with stdout_path.open("xb") as stdout, stderr_path.open("xb") as stderr:
        process = subprocess.Popen(arguments, cwd=ROOT, env=environment, stdout=stdout, stderr=stderr)
        try:
            process.wait(timeout=20)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait(timeout=5)
            raise RuntimeError("OWNED_FIXTURE_COMMAND_TIMED_OUT")
    require(stdout_path.stat().st_size <= 1048576 and stderr_path.stat().st_size <= 1048576,
            "FIXTURE_OUTPUT_BOUND_EXCEEDED")
    return process.returncode, stdout_path.read_bytes(), stderr_path.read_bytes()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--powershell", type=Path, required=True)
    parser.add_argument("--evidence-dir", type=Path, required=True)
    args = parser.parse_args()
    started_utc = datetime.datetime.now(datetime.timezone.utc).isoformat()
    source_paths = [ROOT/"scripts/setup-secure-mcp.ps1", Path(__file__).resolve()]
    source_identities = {p.name: hashlib.sha256(p.read_bytes()).hexdigest() for p in source_paths}
    require(os.name == "nt", "WINDOWS_REQUIRED")
    powershell = args.powershell.resolve(strict=True)
    require(args.powershell.is_absolute(), "ABSOLUTE_POWERSHELL_REQUIRED")
    evidence = args.evidence_dir.resolve()
    require(evidence.is_relative_to((ROOT / "target").resolve()), "FIXTURE_EVIDENCE_SCOPE_INVALID")
    evidence.mkdir(parents=True, exist_ok=False)
    client = Path(os.environ["USERPROFILE"]) / ".catdesk/tools/tunnel-client/current/tunnel-client.exe"
    kernel, image_pin = read_pin(client)
    calls = 0
    cases = []
    original_environment = dict(os.environ)
    try:
        require(hashlib.sha256(client.read_bytes()).hexdigest() == PIN, "PINNED_CLIENT_CHANGED")
        require(not os.path.samefile(client, powershell), "DISTINCT_REFUSAL_IMAGE_REQUIRED")
        env = {k: v for k, v in os.environ.items()
               if not k.upper().startswith(("CONTROL_PLANE_", "CATDESK_", "MCP_", "OPENAI_",
                                             "TUNNEL_", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"))}
        env.update(CONTROL_PLANE_API_KEY="synthetic-runtime-only",
                   CONTROL_PLANE_ADMIN_KEY="synthetic-admin-only", NO_PROXY="127.0.0.1,localhost")
        owned_sleep_children = 0
        for index, url_path in enumerate(("", "/synthetic<>&/\u00e9\u2028\u2029end"), 1):
            with tempfile.TemporaryDirectory(prefix="catdesk-native-profile-") as temporary:
                fixture = Path(temporary).resolve()
                require(fixture.is_relative_to(Path(tempfile.gettempdir()).resolve()) and
                        not (fixture.stat().st_file_attributes & 0x400), "FIXTURE_CLEANUP_SCOPE_UNPROVEN")
                state = fixture / "state"; state.mkdir()
                profiles = fixture / "profiles"; profiles.mkdir()
                reserved = socket.socket()
                reserved.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
                reserved.bind(("127.0.0.1", 0))  # Deliberately not listening; no external endpoint.
                empty_path = fixture / "empty-path"; empty_path.mkdir()
                env.update(TUNNEL_CLIENT_STATE_DIR=str(state), PATH=str(empty_path))
                env.pop("PSModulePath", None)
                sleeper = None
                try:
                    sleeper = subprocess.Popen([str(powershell), "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "[Threading.Thread]::Sleep(120000)"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    owned_sleep_children += 1
                    require(sleeper.poll() is None, "OWNED_SLEEP_CHILD_EXITED_BEFORE_FIXTURE")
                    profile_path = profiles / (ALIAS + ".yaml")
                    alias_record = {"alias": ALIAS, "tunnel_id": TUNNEL, "admin_profile": "fixture-admin", "profile_name": ALIAS, "profile_dir": str(profiles), "profile_path": str(profile_path)}
                    process_record = dict(alias_record, pid=sleeper.pid, mode="process", target_kind="server_url", target_value="http://127.0.0.1:3200/synthetic-profile-only/mcp")
                    (state/"aliases.yaml").write_text(json.dumps({ALIAS: alias_record}), encoding="utf-8")
                    (state/"processes.yaml").write_text(json.dumps({ALIAS: process_record}), encoding="utf-8")
                    target = "http://127.0.0.1:3200/synthetic-profile-only/mcp"
                    command = [str(client), "runtimes", "connect", "--alias", ALIAS,
                               "--tunnel-id", TUNNEL, "--runtime-api-key", "env:CONTROL_PLANE_API_KEY",
                               "--mcp-server-url", target, "--profile", ALIAS, "--profile-dir", str(profiles),
                               "--admin-profile", "fixture-admin", "--admin-key", "env:CONTROL_PLANE_ADMIN_KEY",
                               "--control-plane-base-url", f"https://127.0.0.1:{reserved.getsockname()[1]}",
                               "--json"]
                    if url_path:
                        command += ["--control-plane-url-path", url_path]
                    code, out, err = invoke(command, env, evidence/f"case-{index}-first.stdout.private.txt",
                                            evidence/f"case-{index}-first.stderr.private.txt")
                    calls += 1
                    receipt = json.loads(out.decode("utf-8-sig"))
                    require(code == 2 and receipt["launched"] is False and receipt["already_running"] is True and receipt["pid"] == sleeper.pid and sleeper.poll() is None,
                            "OWNED_SLEEP_REUSE_NOT_ESTABLISHED")
                    profile = profiles / (ALIAS + ".yaml"); original = profile.read_bytes()
                    admin = state / "admin_profiles.yaml"; admin_hash = hashlib.sha256(admin.read_bytes()).hexdigest()
                    admin_kernel, admin_pin = read_pin(admin)
                    try:
                        code, out, err = invoke(command, env, evidence/f"case-{index}-repeat.stdout.private.txt",
                                                evidence/f"case-{index}-repeat.stderr.private.txt")
                        calls += 1
                        receipt = json.loads(out.decode("utf-8-sig"))
                        require(code == 2 and receipt["launched"] is False and receipt["already_running"] is True and receipt["pid"] == sleeper.pid and sleeper.poll() is None,
                                "PINNED_ADMIN_PROFILE_NOT_REUSABLE")
                    finally:
                        admin_kernel.CloseHandle(admin_pin)
                    require(profile.read_bytes() == original, "NATIVE_PROFILE_REGENERATION_CHANGED")
                    require(hashlib.sha256(admin.read_bytes()).hexdigest() == admin_hash, "NATIVE_ADMIN_METADATA_CHANGED")
                    retained_process = json.loads((state/"processes.yaml").read_text(encoding="utf-8"))[ALIAS]
                    require(retained_process["pid"] == sleeper.pid and not list((state/"health").glob("*.url")),
                            "NATIVE_RUNTIME_START_NOT_EXCLUDED")
                    probe_env = dict(env, CATDESK_FIXTURE_SOURCE=str(ROOT), CATDESK_FIXTURE_ALIAS=ALIAS,
                                     CATDESK_FIXTURE_TUNNEL=TUNNEL, CATDESK_FIXTURE_PROFILE=str(profile),
                                     CATDESK_FIXTURE_TARGET=target)
                    validator = fixture/"validate.ps1"; validator.write_text(PS, encoding="utf-8")
                    code, out, err = invoke([str(powershell), "-NoProfile", "-NonInteractive", "-File", str(validator)],
                                            probe_env, evidence/f"case-{index}-validator.stdout.private.json",
                                            evidence/f"case-{index}-validator.stderr.private.txt")
                    require(code == 0, "SOURCE_VALIDATOR_REJECTED_NATIVE_PROFILE")
                    verified = json.loads(out.decode("utf-8-sig"))
                    require(verified["profileAccepted"] and verified["adminAccepted"] and
                            verified["predictedSha256"] == hashlib.sha256(original).hexdigest(),
                            "PREDICTED_BYTES_DIFFER_FROM_PINNED_NATIVE")
                    cases.append({"case": index, "optionalPath": bool(url_path),
                                  "exactNativePreimageVerified": True, "adminReadPinPreserved": True,
                                  "ownedSleepReusedWithoutNativeLaunch": True})
                finally:
                    reserved.close()
                    if sleeper is not None:
                        if sleeper.poll() is None:
                            sleeper.kill()
                        sleeper.wait(timeout=5)
            require(not fixture.exists(), "FIXTURE_CLEANUP_INCOMPLETE")
        require(dict(os.environ) == original_environment, "PARENT_ENVIRONMENT_CHANGED")
        require(all(hashlib.sha256(p.read_bytes()).hexdigest() == source_identities[p.name] for p in source_paths), "QUALIFIED_SOURCE_CHANGED_DURING_TEST")
        result = {"startedUtc": started_utc, "finishedUtc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
                  "sourceSha256": source_identities, "powershellHostSha256": hashlib.sha256(powershell.read_bytes()).hexdigest(),
                  "state": "PASS", "nativeConnectCalls": calls, "cases": cases, "clientSha256": PIN,
                  "registeredProductionAliasUsed": False, "realRuntimeLaunches": 0, "realOwnedSleepChildren": owned_sleep_children,
                  "nativeProcessMetadataSynthetic": True, "ownedChildrenExited": True,
                  "productionActions": 0, "codexModelCalls": 0, "temporaryFixturesRemoved": True,
                  "parentEnvironmentPreserved": True, "qualification": "PINNED_NATIVE_GENERATOR_NOT_MCP_SERVING"}
        (evidence/"result.private.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        print(json.dumps(result))
    finally:
        kernel.CloseHandle(image_pin)

if __name__ == "__main__":
    main()
