#Requires -Version 7.5
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
. (Join-Path $PSScriptRoot '../wake/broker-state-access-native.ps1')
Initialize-WakeBrokerStateAccessNative
Add-Type -TypeDefinition @'
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Principal;
using Microsoft.Win32.SafeHandles;
public static class WakeReducedResourceFixture {
    [StructLayout(LayoutKind.Sequential)] struct SidAndAttributes { public IntPtr Sid; public uint Attributes; }
    [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
    [DllImport("advapi32.dll",SetLastError=true)] static extern bool OpenProcessToken(IntPtr process,uint access,out IntPtr token);
    [DllImport("advapi32.dll",SetLastError=true)] static extern bool CreateRestrictedToken(IntPtr original,uint flags,uint disabled,IntPtr disable,uint deleted,IntPtr delete,uint count,[In] SidAndAttributes[] sids,out SafeAccessTokenHandle reduced);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    public static void Exercise(string root,string sidText) {
        IntPtr original;
        if(!OpenProcessToken(GetCurrentProcess(),0xb,out original))throw new InvalidOperationException("FIXTURE_TOKEN_QUERY_FAILED");
        var sid=new SecurityIdentifier(sidText);var bytes=new byte[sid.BinaryLength];sid.GetBinaryForm(bytes,0);
        var buffer=Marshal.AllocHGlobal(bytes.Length);SafeAccessTokenHandle token=null;
        try {
            Marshal.Copy(bytes,0,buffer,bytes.Length);
            if(!CreateRestrictedToken(original,9,0,IntPtr.Zero,0,IntPtr.Zero,1,new[]{new SidAndAttributes{Sid=buffer}},out token))
                throw new InvalidOperationException("FIXTURE_REDUCED_TOKEN_FAILED");
            WindowsIdentity.RunImpersonated(token,()=>{
                // Only the caller's reduced token, and only owned fixture files.
                string temporary=Path.Combine(root,"next.tmp"),current=Path.Combine(root,"current.json");
                using(var f=new FileStream(temporary,FileMode.CreateNew,FileAccess.ReadWrite,FileShare.None)) {
                    f.WriteByte(71);f.Flush(true);
                }
                File.Move(temporary,current,true);
                using(var f=new FileStream(current,FileMode.Open,FileAccess.ReadWrite,FileShare.None)){f.WriteByte(72);f.Flush(true);}
                File.Delete(current);
                using(var f=new FileStream(Path.Combine(root,"browser-session.lock"),FileMode.CreateNew,FileAccess.ReadWrite,FileShare.None)){f.Lock(0,1);f.Unlock(0,1);}
                foreach(string name in new[]{"config.json",Path.Combine("browser-profile","Cookies"),Path.Combine("new-profile","nested-secret")}) {
                    bool refused=false;
                    try{using(var f=new FileStream(Path.Combine(root,name),FileMode.Open,FileAccess.Write,FileShare.ReadWrite)){} }
                    catch(UnauthorizedAccessException){refused=true;}
                    if(!refused)throw new InvalidOperationException("FIXTURE_PROTECTED_FILE_WRITABLE");
                }
                bool directoryRefused=false;
                try{Directory.CreateDirectory(Path.Combine(root,"unapproved-directory"));}catch(UnauthorizedAccessException){directoryRefused=true;}
                if(!directoryRefused)throw new InvalidOperationException("FIXTURE_ROOT_DIRECTORY_CREATION_ALLOWED");
                Directory.CreateDirectory(Path.Combine(root,"versions","stage"));
            });
        } finally {if(token!=null)token.Dispose();Marshal.FreeHGlobal(buffer);CloseHandle(original);}
    }
}
'@
$fixture = Join-Path ([IO.Path]::GetTempPath()) ('catdesk-state-access-' + [Guid]::NewGuid().ToString('N'))
$expected = [IO.Path]::GetFullPath($fixture)
$checks = 0
function Need([bool]$ok,[string]$reason) { if (!$ok) { throw $reason }; $script:checks++ }
function Observe([string]$relative,[bool]$directory=$false) {
    $path = if ($relative) { Join-Path $fixture $relative } else { $fixture }
    $pin = [CatDesk.WakeStateAccess.ResourcePin]::Capture($path,$directory,$false,$false)
    try { $pin.Read() } finally { $pin.Dispose() }
}
function Refused([scriptblock]$code,[string]$expectedCode) {
    $caught = $null
    try { & $code } catch { $caught = $_.Exception.GetBaseException().Message }
    Need ($caught -ceq $expectedCode) ('EXPECTED_REFUSAL_' + $expectedCode)
}
try {
    Initialize-WakeBrokerStateAccessNative
    $checks++
    $initializer = (Get-Command Initialize-WakeBrokerStateAccessNative).ScriptBlock.ToString()
    $staleInitializer = $initializer.Replace('// read/traverse + add file;','// fixture changed template;')
    Need ($staleInitializer -cne $initializer) 'STALE_TEMPLATE_TEST_NOT_CHANGED'
    try {
        . ([scriptblock]::Create('function Initialize-WakeBrokerStateAccessNative {' + $staleInitializer + '}'))
        Refused { Initialize-WakeBrokerStateAccessNative } 'WAKE_STATE_ACCESS_NATIVE_VERSION_CHANGED'
    } finally { . ([scriptblock]::Create('function Initialize-WakeBrokerStateAccessNative {' + $initializer + '}')) }
    $null = [IO.Directory]::CreateDirectory($fixture)
    $evidencePath = Join-Path $fixture 'evidence'
    $null = [IO.Directory]::CreateDirectory($evidencePath)
    $validPlan = Join-Path $evidencePath 'plan.private.json'
    Need ([CatDesk.WakeStateAccess.ResourcePin]::ValidateEvidencePath($evidencePath,$validPlan,(Join-Path $fixture 'state')) -ceq $validPlan) 'EVIDENCE_PATH_NOT_ADMITTED'
    Refused { [CatDesk.WakeStateAccess.ResourcePin]::ValidateEvidencePath($evidencePath,($evidencePath+'\..\state\attack.private.json'),(Join-Path $fixture 'state')) } 'WAKE_STATE_ACCESS_CANONICAL_PATH_REQUIRED'
    Refused { [CatDesk.WakeStateAccess.ResourcePin]::ValidateEvidencePath((Join-Path $fixture 'state'),(Join-Path $fixture 'state/plan.private.json'),(Join-Path $fixture 'state')) } 'WAKE_STATE_ACCESS_PROTECTED_EVIDENCE_DESTINATION_REFUSED'
    Refused { [CatDesk.WakeStateAccess.ResourcePin]::ValidateEvidencePath('C:\ProgramData\CatDesk','C:\ProgramData\CatDesk\plan.private.json',(Join-Path $fixture 'state')) } 'WAKE_STATE_ACCESS_PROTECTED_EVIDENCE_DESTINATION_REFUSED'
    $evidence = [CatDesk.WakeStateAccess.ResourcePin]::CaptureEvidence($evidencePath)
    try {
        $frozen = [Text.Encoding]::UTF8.GetBytes('same approved fixture plan')
        foreach ($name in @('plan.private.json','copied-plan.private.json')) {
            $file=$evidence.NewEvidenceFile($name)
            try { $file.Write($frozen); $file.Flush($true) } finally { $file.Dispose() }
        }
        $originalHash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([IO.File]::ReadAllBytes($validPlan))).ToLowerInvariant()
        $copyHash=[Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([IO.File]::ReadAllBytes((Join-Path $evidencePath 'copied-plan.private.json')))).ToLowerInvariant()
        Need ($originalHash -ceq $copyHash) 'COPIED_PLAN_BYTES_CHANGED'
        $fence=$evidence.NewEvidenceFile([CatDesk.WakeStateAccess.ResourcePin]::AttemptFileName($originalHash))
        try { $fence.Write([Text.Encoding]::UTF8.GetBytes('STARTED before any ACL mutation')); $fence.Flush($true) } finally { $fence.Dispose() }
        $duplicateRefused=$false
        try { $unexpected=$evidence.NewEvidenceFile([CatDesk.WakeStateAccess.ResourcePin]::AttemptFileName($copyHash)); $unexpected.Dispose() } catch [IO.IOException] { $duplicateRefused=$true }
        Need $duplicateRefused 'COPIED_PLAN_EVADED_PREWRITE_ATTEMPT_FENCE'
        $renameRefused=$false
        try { [IO.Directory]::Move($evidencePath,($evidencePath+'-moved')) } catch [IO.IOException] { $renameRefused=$true }
        Need $renameRefused 'EVIDENCE_PARENT_RENAME_ALLOWED'
    } finally { $evidence.Dispose() }
    $alias=Join-Path $fixture 'evidence-alias'
    $null=New-Item -Path $alias -ItemType Junction -Target $evidencePath
    try { Refused { $unexpected=[CatDesk.WakeStateAccess.ResourcePin]::CaptureEvidence($alias); $unexpected.Dispose() } 'WAKE_STATE_ACCESS_REPARSE_CLOUD_OR_KIND_REFUSED' }
    finally { [IO.Directory]::Delete($alias) }
    foreach ($name in @('browser-profile','versions')) { $null = [IO.Directory]::CreateDirectory((Join-Path $fixture $name)) }
    foreach ($name in @('current.json','config.json','install.lock','host.lock','transaction.lock','browser-profile/Cookies')) {
        [IO.File]::WriteAllText((Join-Path $fixture $name),'fixture sentinel',[Text.UTF8Encoding]::new($false))
    }
    $sidHash = [Security.Cryptography.SHA1]::HashData([Text.Encoding]::Unicode.GetBytes('CATDESK-OWNED-RESOURCE-FIXTURE'))
    $sid = 'S-1-5-80-' + ((0..4 | ForEach-Object { [BitConverter]::ToUInt32($sidHash,4*$_) }) -join '-')
    $rootBefore = Observe '' $true
    $profileBefore = Observe 'browser-profile' $true
    $cookieBefore = Observe 'browser-profile/Cookies'
    $configBefore = Observe 'config.json'
    $installer = Join-Path $PSScriptRoot '../wake/install.ps1'
    Refused { & $installer -StateAccessPlan (Join-Path $fixture 'unused.json') } 'WAKE_STATE_ACCESS_EXPLICIT_MODE_REQUIRED'
    Refused { & $installer -RepairBrokerStateAccess -BuildOnly } 'WAKE_STATE_ACCESS_EXCLUSIVE_FROZEN_MODE_REQUIRED'
    Refused { & $installer -RepairBrokerStateAccess -ExpectedStateAccessModuleSha256 ('0'*64) } 'WAKE_STATE_ACCESS_REVIEWED_MODULE_CHANGED'
    Refused { Invoke-WakeBrokerStateAccessRepair -PlanPath (Join-Path $fixture 'plan.json') -ExpectedPolicySha256 ('0'*64) -ExpectedHostSha256 ('0'*64) -Execute } 'WAKE_STATE_ACCESS_APPROVED_PLAN_HASH_REQUIRED'
    $held = [Collections.Generic.List[object]]::new()
    $root = [CatDesk.WakeStateAccess.ResourcePin]::Capture($fixture,$true,$true,$false)
    try {
        foreach ($item in @(@('install.lock','install-lock',$false),@('host.lock','host-lock',$false),@('transaction.lock','transaction-lock',$false),@('current.json','selection',$false),@('versions','versions',$true))) {
            $pin = [CatDesk.WakeStateAccess.ResourcePin]::CaptureChild($root,$item[0],$item[2],$true,$item[1].EndsWith('-lock'))
            $held.Add([pscustomobject]@{pin=$pin;role=$item[1];before=$pin.Read()})
        }
        Need ([Text.Encoding]::UTF8.GetString($held[3].pin.ReadContent()) -ceq 'fixture sentinel') 'PINNED_CONTENT_READ_FAILED'
        foreach ($item in $held) { $item.pin.Apply($item.before.Identity,$item.before.Sddl,$item.role,$sid); $checks++ }
        $writeRefused = $false
        try { $write = [IO.File]::Open((Join-Path $fixture 'current.json'),[IO.FileMode]::Open,[IO.FileAccess]::Write,[IO.FileShare]::ReadWrite); $write.Dispose() } catch [IO.IOException] { $writeRefused = $true }
        Need $writeRefused 'SELECTION_PIN_ALLOWED_CONCURRENT_DATA_WRITE'
    # Existing files first; root inheritance is committed LAST to avoid Windows re-inheritance.
        $before = $root.Read()
        Refused { $root.Apply('changed',$before.Sddl,'state-root',$sid) } 'WAKE_STATE_ACCESS_BASELINE_CHANGED'
        Refused { $root.Apply($before.Identity,$before.Sddl,'selection',$sid) } 'WAKE_STATE_ACCESS_ROLE_KIND_REFUSED'
        Refused { [CatDesk.WakeStateAccess.ResourcePin]::PlannedSddl($before.Sddl,'profile',$sid) } 'WAKE_STATE_ACCESS_ROLE_REFUSED'
        Refused { [CatDesk.WakeStateAccess.ResourcePin]::PlannedSddl($before.Sddl,'state-root','S-1-1-0') } 'WAKE_STATE_ACCESS_SERVICE_SID_REQUIRED'
        $root.Apply($before.Identity,$before.Sddl,'state-root',$sid)
        Need ([CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($root.Read().Sddl,[CatDesk.WakeStateAccess.ResourcePin]::PlannedSddl($before.Sddl,'state-root',$sid))) 'ROOT_ACL_READBACK'
        Refused { $root.Apply($before.Identity,$before.Sddl,'state-root',$sid) } 'WAKE_STATE_ACCESS_BASELINE_CHANGED'
    } finally { for ($i=$held.Count-1; $i -ge 0; $i--) { $held[$i].pin.Dispose() }; $root.Dispose() }
    foreach ($item in @(@('browser-profile',$true,$profileBefore),@('browser-profile/Cookies',$false,$cookieBefore),@('config.json',$false,$configBefore))) {
        $after = Observe $item[0] $item[1]
        Need ($after.Identity -ceq $item[2].Identity -and $after.Sddl -ceq $item[2].Sddl) 'EXISTING_CHILD_SECURITY_CHANGED'
    }
    $null = [IO.Directory]::CreateDirectory((Join-Path $fixture 'new-profile'))
    [IO.File]::WriteAllText((Join-Path $fixture 'new-profile/nested-secret'),'new sentinel',[Text.UTF8Encoding]::new($false))
    foreach ($path in @('new-profile','new-profile/nested-secret')) {
        $s = Observe $path ($path -ceq 'new-profile')
        Need (!$s.Sddl.Contains($sid)) 'SERVICE_ACE_PROPAGATED_TO_NEW_PROFILE'
    }
    [WakeReducedResourceFixture]::Exercise($fixture,$sid)
    $checks++
    Need ([IO.File]::ReadAllText((Join-Path $fixture 'config.json')) -ceq 'fixture sentinel') 'CONFIG_CONTENT_CHANGED'
    Need ([IO.File]::ReadAllText((Join-Path $fixture 'browser-profile/Cookies')) -ceq 'fixture sentinel') 'PROFILE_CONTENT_CHANGED'
    $null = New-Item -Path (Join-Path $fixture 'config-hardlink.json') -ItemType HardLink -Target (Join-Path $fixture 'config.json')
    Refused { $unexpected = [CatDesk.WakeStateAccess.ResourcePin]::Capture((Join-Path $fixture 'config-hardlink.json'),$false,$true,$false); $unexpected.Dispose() } 'WAKE_STATE_ACCESS_FILE_LINK_OR_INFO_REFUSED'
    [IO.File]::Delete((Join-Path $fixture 'config-hardlink.json'))
    $auditOnly = 'S:(AU;FA;0x2;;;WD)'
    Need ([CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($configBefore.Sddl,$configBefore.Sddl+$auditOnly)) 'DACL_EQUIVALENT_SACL_REPRESENTATION_REFUSED'
    $changed = [Security.AccessControl.RawSecurityDescriptor]::new($configBefore.Sddl)
    $changed.DiscretionaryAcl.InsertAce(0,[Security.AccessControl.CommonAce]::new([Security.AccessControl.AceFlags]::None,[Security.AccessControl.AceQualifier]::AccessAllowed,2,[Security.Principal.SecurityIdentifier]::new('S-1-1-0'),$false,$null))
    Need (![CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($configBefore.Sddl,$changed.GetSddlForm([Security.AccessControl.AccessControlSections]::Access -bor [Security.AccessControl.AccessControlSections]::Owner -bor [Security.AccessControl.AccessControlSections]::Group))) 'REAL_PERMISSION_DELTA_IGNORED'
    $pin = [CatDesk.WakeStateAccess.ResourcePin]::Capture((Join-Path $fixture 'config.json'),$false,$false,$false)
    try { $before = $pin.Read(); Refused { $pin.Apply($before.Identity,$before.Sddl,'selection',$sid) } 'WAKE_STATE_ACCESS_READ_ONLY_PIN' } finally { $pin.Dispose() }
    [ordered]@{state='PASS';checks=$checks;actualWindowsAclUpdates=6;reducedCallerTokenFileLifecycle=$true;existingProfileAndConfigAclBytesUnchanged=$true;newProfileDoesNotInheritServiceAce=$true;productionAclWrites=0;brokerStarts=0;submissionCalls=0;signatures=0} | ConvertTo-Json -Compress
} finally {
    # Only this exact GUID fixture, never a computed production or sibling path.
    if ([IO.Path]::GetFullPath($fixture) -cne $expected -or !(Split-Path -Leaf $fixture).StartsWith('catdesk-state-access-')) { throw 'FIXTURE_CLEANUP_PATH_REFUSED' }
    if (Test-Path -LiteralPath $fixture) { Remove-Item -LiteralPath $fixture -Recurse -Force -ErrorAction Stop }
    if (Test-Path -LiteralPath $fixture) { throw 'FIXTURE_CLEANUP_UNPROVEN' }
}
