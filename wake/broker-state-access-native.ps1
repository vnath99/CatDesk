# Handle-bound resource ACL primitives used by the existing installer.
# Loading this file only defines code; it opens or changes no resource.
function Initialize-WakeBrokerStateAccessNative {
    $definition = @'
using System;
using System.Collections.Generic;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text;
using System.Threading.Tasks;
using Microsoft.Win32.SafeHandles;

namespace CatDesk.WakeStateAccess {
    public sealed class Snapshot {
        public string Identity;
        public string VolumeSerial;
        public string FileId;
        public string Owner;
        public string Group;
        public int DaclControlFlags;
        public string DaclSha256;
        public string Sddl;
    }

    public sealed class ResourcePin : IDisposable {
        public const string TemplateSha256 = "__WAKE_STATE_ACCESS_NATIVE_SHA256__";
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern SafeFileHandle CreateFileW(string path, uint access, uint share,
            IntPtr security, uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GetFileInformationByHandleEx(SafeFileHandle file, int kind, byte[] data, uint size);
        [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
        static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, uint size, uint flags);
        [DllImport("advapi32.dll")]
        static extern uint GetSecurityInfo(SafeFileHandle file, int type, uint information,
            out IntPtr owner, out IntPtr group, out IntPtr dacl, out IntPtr sacl, out IntPtr descriptor);
        [DllImport("advapi32.dll")]
        static extern uint GetSecurityDescriptorLength(IntPtr descriptor);
        [DllImport("advapi32.dll")]
        static extern uint SetSecurityInfo(SafeFileHandle file, int type, uint information,
            IntPtr owner, IntPtr group, IntPtr dacl, IntPtr sacl);
        [DllImport("kernel32.dll")]
        static extern IntPtr LocalFree(IntPtr value);
        [DllImport("kernel32.dll", SetLastError=true)]
        static extern bool GetFileSizeEx(SafeFileHandle file, out long size);

        public static async Task<string> Drain(TextReader reader, int limit) {
            var text = new StringBuilder(); var buffer = new char[1024]; int count; bool overflow = false;
            while ((count = await reader.ReadAsync(buffer, 0, buffer.Length).ConfigureAwait(false)) != 0) {
                int keep = Math.Min(count, limit - text.Length);
                if (keep > 0) text.Append(buffer, 0, keep);
                if (keep < count) overflow = true;
            }
            if (overflow) throw Refuse("NATIVE_OUTPUT_BOUNDS");
            return text.ToString();
        }

        readonly List<SafeFileHandle> parents = new List<SafeFileHandle>();
        readonly List<string> parentIds = new List<string>();
        SafeFileHandle leaf;
        ResourcePin anchor;
        string path;
        bool directory, writable, evidence;
        bool disposed;
        const int DaclFlags = 0x150c; // present/defaulted/auto-inherit-request/auto-inherited/protected
        const uint MaximumAllowed = 0x02000000;

        static Exception Refuse(string reason) { return new InvalidOperationException("WAKE_STATE_ACCESS_" + reason); }
        static string Hash(byte[] bytes) { return Convert.ToHexString(SHA256.HashData(bytes)).ToLowerInvariant(); }
        static byte[] AclBytes(RawAcl acl) {
            if (acl == null || acl.Count == 0 || acl.BinaryLength > 65535) throw Refuse("DACL_REQUIRED");
            byte[] bytes = new byte[acl.BinaryLength]; acl.GetBinaryForm(bytes, 0); return bytes;
        }
        static RawSecurityDescriptor Descriptor(byte[] bytes) {
            var sd = new RawSecurityDescriptor(bytes, 0);
            if (sd.Owner == null || sd.Group == null) throw Refuse("OWNER_GROUP_REQUIRED");
            AclBytes(sd.DiscretionaryAcl);
            return sd;
        }
        static RawSecurityDescriptor Descriptor(string sddl) {
            var sd = new RawSecurityDescriptor(sddl);
            if (sd.Owner == null || sd.Group == null) throw Refuse("OWNER_GROUP_REQUIRED");
            AclBytes(sd.DiscretionaryAcl);
            return sd;
        }
        static bool SameSecurity(RawSecurityDescriptor a, RawSecurityDescriptor b) {
            return a.Owner.Equals(b.Owner) && a.Group.Equals(b.Group)
                && ((int)a.ControlFlags & DaclFlags) == ((int)b.ControlFlags & DaclFlags)
                && Hash(AclBytes(a.DiscretionaryAcl)) == Hash(AclBytes(b.DiscretionaryAcl));
        }
        static SecurityIdentifier ServiceSid(string text) {
            var sid = new SecurityIdentifier(text);
            if (!sid.Value.StartsWith("S-1-5-80-", StringComparison.Ordinal) || sid.Value.Split('-').Length != 9)
                throw Refuse("SERVICE_SID_REQUIRED");
            return sid;
        }
        public static string PlannedSddl(string baseline, string role, string serviceSid) {
            var original = Descriptor(baseline);
            var sid = ServiceSid(serviceSid);
            foreach (GenericAce entry in original.DiscretionaryAcl) {
                var known = entry as KnownAce;
                if (known != null && known.SecurityIdentifier.Equals(sid)) throw Refuse("EXISTING_SERVICE_ACE_REQUIRES_RECONCILIATION");
            }
            int mask;
            switch (role) {
                case "state-root": mask = 0x1200ab; break; // read/traverse + add file; no DELETE_CHILD/add directory
                case "versions": mask = 0x1200ad; break; // read/traverse + add directory; no DELETE_CHILD
                case "selection": case "handoff": mask = 0x13019f; break; // read/write/delete exact state file
                case "install-lock": case "host-lock": case "transaction-lock": case "browser-lock": mask = 0x12019f; break;
                default: throw Refuse("ROLE_REFUSED");
            }
            var acl = original.DiscretionaryAcl;
            int insert = 0;
            while (insert < acl.Count && (acl[insert].AceFlags & AceFlags.Inherited) == 0) insert++;
            acl.InsertAce(insert++, new CommonAce(AceFlags.None, AceQualifier.AccessAllowed, mask, sid, false, null));
            if (role == "state-root") {
                // Only immediate NEW files inherit. No container inheritance and no propagation
                // through new directories into profiles. Existing children are NOT rewritten.
                acl.InsertAce(insert, new CommonAce(AceFlags.ObjectInherit | AceFlags.InheritOnly | AceFlags.NoPropagateInherit,
                    AceQualifier.AccessAllowed, 0x13019f, sid, false, null));
            }
            return original.GetSddlForm(AccessControlSections.Owner | AccessControlSections.Group | AccessControlSections.Access);
        }
        public static bool EquivalentSecurity(string a, string b) { return SameSecurity(Descriptor(a), Descriptor(b)); }
        static string Full(string value) {
            if (String.IsNullOrEmpty(value) || value.Length > 2048 || value.Length < 4 || !Char.IsLetter(value[0])
                || value[1] != ':' || value[2] != '\\' || value.IndexOf(':', 2) >= 0) throw Refuse("LOCAL_PATH_REQUIRED");
            foreach (char c in value) if (Char.IsControl(c)) throw Refuse("LOCAL_PATH_REQUIRED");
            string full = Path.GetFullPath(value);
            if (!String.Equals(value, full, StringComparison.OrdinalIgnoreCase)) throw Refuse("CANONICAL_PATH_REQUIRED");
            foreach (string part in full.Substring(3).Split('\\'))
                if (part.Length == 0 || part.EndsWith(".", StringComparison.Ordinal) || part.EndsWith(" ", StringComparison.Ordinal))
                    throw Refuse("CANONICAL_PATH_REQUIRED");
            return full;
        }
        public static string ValidateEvidencePath(string evidenceDirectory, string planPath, string stateRoot) {
            string admitted = Full(evidenceDirectory), plan = Full(planPath), state = Full(stateRoot);
            foreach (string forbidden in new[] { state, @"C:\ProgramData", @"C:\Program Files", @"C:\Program Files (x86)", Environment.GetFolderPath(Environment.SpecialFolder.Windows) }) {
                if (String.Equals(admitted, forbidden, StringComparison.OrdinalIgnoreCase)
                    || admitted.StartsWith(forbidden + "\\", StringComparison.OrdinalIgnoreCase)) throw Refuse("PROTECTED_EVIDENCE_DESTINATION_REFUSED");
            }
            if (!String.Equals(Path.GetDirectoryName(plan), admitted, StringComparison.OrdinalIgnoreCase)
                || !System.Text.RegularExpressions.Regex.IsMatch(Path.GetFileName(plan), @"\A[a-z0-9][a-z0-9._-]{0,80}\.private\.json\z"))
                throw Refuse("ADMITTED_EVIDENCE_DIRECTORY_REQUIRED");
            return plan;
        }
        public static string AttemptFileName(string planSha256) {
            if (!System.Text.RegularExpressions.Regex.IsMatch(planSha256 ?? "", @"\A[a-f0-9]{64}\z")) throw Refuse("PLAN_DIGEST_REQUIRED");
            return planSha256 + ".attempt.private.jsonl";
        }
        static SafeFileHandle Open(string value, bool isDirectory, bool write, bool exclusive, bool evidenceDirectory = false) {
            // MAXIMUM_ALLOWED is intentional: Microsoft's SetSecurityInfo contract then
            // suppresses propagation to EXISTING children. The private handle is used only
            // for metadata/ACL operations, never content mutation, ownership or SACL writes.
            // LIST_DIRECTORY makes ancestor no-delete sharing effective. The
            // dedicated evidence leaf additionally excludes other write opens.
            var file = CreateFileW(value, evidenceDirectory ? 0x120083u : (write ? MaximumAllowed : (isDirectory ? 0x20081u : 0x80020080u)),
                exclusive ? 0u : (!isDirectory || evidenceDirectory ? 1u : 3u), IntPtr.Zero, 3, 0x00300000u | (isDirectory ? 0x02000000u : 0u), IntPtr.Zero);
            if (file.IsInvalid) { file.Dispose(); throw Refuse("RESOURCE_OPEN_REFUSED"); }
            try { Inspect(file, value, isDirectory); return file; } catch { file.Dispose(); throw; }
        }
        static string Inspect(SafeFileHandle file, string value, bool isDirectory) {
            byte[] attributes = new byte[8];
            if (!GetFileInformationByHandleEx(file, 9, attributes, 8)) throw Refuse("ATTRIBUTES_UNPROVEN");
            uint flags = BitConverter.ToUInt32(attributes, 0);
            if ((flags & 0x541400) != 0 || ((flags & 0x10) != 0) != isDirectory) throw Refuse("REPARSE_CLOUD_OR_KIND_REFUSED");
            byte[] standard = new byte[24];
            if (!GetFileInformationByHandleEx(file, 1, standard, 24) || (!isDirectory && BitConverter.ToUInt32(standard, 16) != 1))
                throw Refuse("FILE_LINK_OR_INFO_REFUSED");
            var final = new StringBuilder(32768);
            uint length = GetFinalPathNameByHandleW(file, final, 32768, 0);
            if (length == 0 || length >= 32768 || !String.Equals(final.ToString(), "\\\\?\\" + value, StringComparison.OrdinalIgnoreCase))
                throw Refuse("PATH_ALIAS_REFUSED");
            byte[] id = new byte[24];
            if (!GetFileInformationByHandleEx(file, 18, id, 24)) throw Refuse("IDENTITY_UNPROVEN");
            return Convert.ToHexString(id).ToLowerInvariant();
        }
        public static ResourcePin Capture(string value, bool isDirectory, bool write, bool exclusive) {
            return CaptureCore(value, isDirectory, write, exclusive, false);
        }
        public static ResourcePin CaptureEvidence(string value) { return CaptureCore(value, true, false, false, true); }
        public static ResourcePin CaptureChild(ResourcePin root, string name, bool isDirectory, bool write, bool exclusive) {
            if (root == null || !root.directory || String.IsNullOrEmpty(name) || name.IndexOfAny(new[] { '\\', '/', ':' }) >= 0)
                throw Refuse("DIRECT_CHILD_REQUIRED");
            root.Read();
            string child = Full(Path.Combine(root.path, name));
            var pin = new ResourcePin { path = child, directory = isDirectory, writable = write, anchor = root };
            try { pin.leaf = Open(child, isDirectory, write, exclusive); root.Read(); return pin; }
            catch { pin.Dispose(); throw; }
        }
        static ResourcePin CaptureCore(string value, bool isDirectory, bool write, bool exclusive, bool evidenceDirectory) {
            var pin = new ResourcePin { path = Full(value), directory = isDirectory, writable = write, evidence = evidenceDirectory };
            try {
                string current = Path.GetPathRoot(pin.path);
                string[] components = pin.path.Substring(current.Length).Split('\\');
                var parent = Open(current, true, false, false);
                pin.parents.Add(parent); pin.parentIds.Add(Inspect(parent, current, true));
                for (int i = 0; i < components.Length - 1; i++) {
                    current = Path.Combine(current, components[i]);
                    parent = Open(current, true, false, false);
                    pin.parents.Add(parent); pin.parentIds.Add(Inspect(parent, current, true));
                }
                pin.leaf = Open(pin.path, isDirectory, write, exclusive, evidenceDirectory);
                return pin;
            } catch { pin.Dispose(); throw; }
        }
        byte[] SecurityBytes() {
            if (disposed) throw new ObjectDisposedException("ResourcePin");
            IntPtr owner, group, dacl, sacl, descriptor;
            uint result = GetSecurityInfo(leaf, 1, 7, out owner, out group, out dacl, out sacl, out descriptor);
            if (result != 0) throw Refuse("DESCRIPTOR_UNAVAILABLE");
            try {
                uint length = GetSecurityDescriptorLength(descriptor);
                if (length < 20 || length > 131072) throw Refuse("DESCRIPTOR_BOUNDS");
                var bytes = new byte[length]; Marshal.Copy(descriptor, bytes, 0, (int)length); return bytes;
            } finally { if (descriptor != IntPtr.Zero) LocalFree(descriptor); }
        }
        public Snapshot Read() {
            if (anchor != null) anchor.Read();
            string current = Path.GetPathRoot(path);
            string[] parts = path.Substring(current.Length).Split('\\');
            for (int i = 0; i < parents.Count; i++) {
                if (i > 0) current = Path.Combine(current, parts[i - 1]);
                if (Inspect(parents[i], current, true) != parentIds[i]) throw Refuse("ANCESTOR_CHANGED");
            }
            string id = Inspect(leaf, path, directory);
            var sd = Descriptor(SecurityBytes());
            return new Snapshot { Identity = id, VolumeSerial = BitConverter.ToUInt64(Convert.FromHexString(id), 0).ToString("x16"),
                FileId = id.Substring(16), Owner = sd.Owner.Value, Group = sd.Group.Value,
                DaclControlFlags = (int)sd.ControlFlags & DaclFlags,
                DaclSha256 = Hash(AclBytes(sd.DiscretionaryAcl)),
                Sddl = sd.GetSddlForm(AccessControlSections.Owner | AccessControlSections.Group | AccessControlSections.Access) };
        }
        public byte[] ReadContent() {
            Read(); long length;
            if (directory || !GetFileSizeEx(leaf, out length) || length < 0 || length > 131072) throw Refuse("CONTENT_BOUNDS");
            var bytes = new byte[length];
            using (var borrowed = new SafeFileHandle(leaf.DangerousGetHandle(), false))
            using (var stream = new FileStream(borrowed, FileAccess.Read)) {
                stream.Position = 0; stream.ReadExactly(bytes);
            }
            Read(); return bytes;
        }
        public FileStream NewEvidenceFile(string name) {
            if (!evidence || name == null || !System.Text.RegularExpressions.Regex.IsMatch(name, @"\A[a-z0-9][a-z0-9._-]{0,159}\z"))
                throw Refuse("EVIDENCE_LEAF_REFUSED");
            // Pinned LIST_DIRECTORY ancestors and this READ|ADD_FILE leaf deny
            // rename, deletion and reparse-write opens throughout publication.
            Read();
            var stream = new FileStream(Path.Combine(path, name), FileMode.CreateNew, FileAccess.Write, FileShare.Read);
            try { Read(); return stream; } catch { stream.Dispose(); throw; }
        }
        public void Apply(string expectedIdentity, string expectedBeforeSddl, string role, string serviceSid) {
            if (!writable) throw Refuse("READ_ONLY_PIN");
            bool directoryRole = role == "state-root" || role == "versions";
            if (directoryRole != directory) throw Refuse("ROLE_KIND_REFUSED");
            var before = Read();
            if (before.Identity != expectedIdentity || !EquivalentSecurity(before.Sddl, expectedBeforeSddl)) throw Refuse("BASELINE_CHANGED");
            string desired = PlannedSddl(expectedBeforeSddl, role, serviceSid);
            byte[] acl = AclBytes(Descriptor(desired).DiscretionaryAcl);
            var memory = GCHandle.Alloc(acl, GCHandleType.Pinned);
            try {
                // Only DACL_SECURITY_INFORMATION; never owner/group, protection or SACL flags.
                uint result = SetSecurityInfo(leaf, 1, 4, IntPtr.Zero, IntPtr.Zero, memory.AddrOfPinnedObject(), IntPtr.Zero);
                if (result != 0) throw Refuse("DACL_WRITE_REFUSED");
            } finally { memory.Free(); }
            var after = Read();
            if (after.Identity != expectedIdentity || !EquivalentSecurity(after.Sddl, desired)) throw Refuse("DACL_READBACK_UNPROVEN");
        }
        public void Dispose() {
            if (disposed) return; disposed = true;
            if (leaf != null) leaf.Dispose();
            for (int i = parents.Count - 1; i >= 0; i--) parents[i].Dispose();
        }
    }
}

'@
    $digest = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($definition))).ToLowerInvariant()
    if ('CatDesk.WakeStateAccess.ResourcePin' -as [type]) {
        if ([CatDesk.WakeStateAccess.ResourcePin]::TemplateSha256 -cne $digest) { throw 'WAKE_STATE_ACCESS_NATIVE_VERSION_CHANGED' }
        return
    }
    Add-Type -TypeDefinition $definition.Replace('__WAKE_STATE_ACCESS_NATIVE_SHA256__',$digest)
}

# This is a resource repair in the existing installer, not release selection,
# signing or broker provisioning. The protected policy remains byte-for-byte
# unchanged. A prepared plan is evidence, never an approval or a release grant.
function Invoke-WakeBrokerStateAccessRepair {
    param([string]$PlanPath, [string]$ExpectedPolicySha256,
          [string]$ExpectedPlanSha256, [string]$QualifiedHost,
          [string]$ExpectedHostSha256, [string]$EvidenceDirectory, [switch]$Execute)
    Initialize-WakeBrokerStateAccessNative
    if ($ExpectedPolicySha256 -cnotmatch '^[a-f0-9]{64}$' -or $ExpectedHostSha256 -cnotmatch '^[a-f0-9]{64}$' -or
        ![IO.Path]::IsPathFullyQualified($PlanPath) -or
        $PlanPath -cnotmatch '^[A-Za-z]:\\' -or $PlanPath -match '[\x00-\x1f]') {
        throw 'WAKE_STATE_ACCESS_FROZEN_INPUT_REQUIRED'
    }
    if ($Execute -and $ExpectedPlanSha256 -cnotmatch '^[a-f0-9]{64}$') { throw 'WAKE_STATE_ACCESS_APPROVED_PLAN_HASH_REQUIRED' }
    function Hash-Bytes([byte[]]$bytes) { [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($bytes)).ToLowerInvariant() }
    function Open-Read([string]$path) {
        $stream = [IO.File]::Open($path,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
        if ($stream.Length -le 0 -or $stream.Length -gt 131072) { $stream.Dispose(); throw 'WAKE_STATE_ACCESS_INPUT_BOUNDS' }
        return $stream
    }
    function Read-Bytes([IO.FileStream]$stream) {
        $stream.Position = 0
        $bytes = [byte[]]::new($stream.Length)
        $stream.ReadExactly($bytes)
        return ,$bytes
    }
    function Save-New([string]$name,[byte[]]$bytes) {
        $stream = $evidencePin.NewEvidenceFile($name)
        try { $stream.Write($bytes); $stream.Flush($true) } finally { $stream.Dispose() }
    }
    function Assert-Stopped {
        $service = Get-CimInstance Win32_Service -Filter "Name='CatDeskWakeInstallBroker'" -ErrorAction Stop
        if ($null -eq $service -or $service.State -cne 'Stopped' -or $service.ProcessId -ne 0 -or
            $service.Name -cne 'CatDeskWakeInstallBroker') {
            throw 'WAKE_STATE_ACCESS_FIXED_BROKER_STOPPED_REQUIRED'
        }
        # No force-stop or service start. Existing lock opens below additionally
        # refuse a known host/browser owner while the security update is held.
        if (@(Get-CimInstance Win32_Process -Filter "Name='CatDeskWakeHost.exe'" -ErrorAction Stop).Count) {
            throw 'WAKE_STATE_ACCESS_WAKE_STOPPED_REQUIRED'
        }
    }
    function Observe-FixedNative {
        $info=[Diagnostics.ProcessStartInfo]::new()
        $info.FileName=$QualifiedHost; $info.UseShellExecute=$false; $info.CreateNoWindow=$true
        $info.RedirectStandardOutput=$true; $info.RedirectStandardError=$true
        $info.ArgumentList.Add('install-broker'); $info.ArgumentList.Add('preflight')
        $process=[Diagnostics.Process]::Start($info)
        try {
            $stdout=[CatDesk.WakeStateAccess.ResourcePin]::Drain($process.StandardOutput,32768)
            $stderr=[CatDesk.WakeStateAccess.ResourcePin]::Drain($process.StandardError,4096)
            if (!$process.WaitForExit(30000)) { $process.Kill(); if (!$process.WaitForExit(5000)) { throw 'WAKE_STATE_ACCESS_NATIVE_EXIT_UNPROVEN' }; throw 'WAKE_STATE_ACCESS_NATIVE_TIMEOUT' }
            if (!$stdout.Wait(2000) -or !$stderr.Wait(2000) -or $process.ExitCode -ne 0 -or $stderr.Result.Trim()) { throw 'WAKE_STATE_ACCESS_NATIVE_PREFLIGHT_REFUSED' }
            $result=$stdout.Result | ConvertFrom-Json -DateKind String
            if ($result.action -cne 'install_broker_preflight' -or
                $result.broker.disposition -cne 'READ_ONLY_IDENTITY_SNAPSHOT_NOT_INSTALL_AUTHORITY' -or
                $result.serviceStarted -ne $false -or $result.stateStoreOpened -ne $false -or $result.installationAttempted -ne $false) {
                throw 'WAKE_STATE_ACCESS_NATIVE_PREFLIGHT_UNPROVEN'
            }
            return $result.broker
        } finally { if (!$process.HasExited) { $process.Kill(); $null=$process.WaitForExit(5000) }; $process.Dispose() }
    }
    $pins = [Collections.Generic.List[IDisposable]]::new()
    $policyStream = $null; $planStream = $null; $journal = $null
    try {
        $hostPin=[CatDesk.WakeStateAccess.ResourcePin]::Capture($QualifiedHost,$false,$false,$false)
        $pins.Add($hostPin)
        $hostStream=[IO.File]::Open($QualifiedHost,[IO.FileMode]::Open,[IO.FileAccess]::Read,[IO.FileShare]::Read)
        $pins.Add($hostStream)
        if ($hostStream.Length -le 0 -or $hostStream.Length -gt 80MB -or
            [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($hostStream)).ToLowerInvariant() -cne $ExpectedHostSha256) {
            throw 'WAKE_STATE_ACCESS_QUALIFIED_NATIVE_CHANGED'
        }
        $nativeBefore=Observe-FixedNative
        # Fixed protected policy only; no caller-selected root, identity or SID.
        $policyPath = 'C:\ProgramData\CatDesk\WakeProtectedInstallV1\broker-policy.json'
        $policyPin = [CatDesk.WakeStateAccess.ResourcePin]::Capture($policyPath,$false,$false,$false)
        $pins.Add($policyPin)
        $policyStream = Open-Read $policyPath
        $policyBytes = Read-Bytes $policyStream
        if ((Hash-Bytes $policyBytes) -cne $ExpectedPolicySha256 -or $policyPin.Read().Owner -cne 'S-1-5-18') {
            throw 'WAKE_STATE_ACCESS_ENROLLED_POLICY_CHANGED'
        }
        $policy = [Text.UTF8Encoding]::new($false,$true).GetString($policyBytes) | ConvertFrom-Json -DateKind String
        if ($policy.schemaVersion -ne 2 -or $policy.allowLocalUserUpdates -ne $true -or
            $policy.operatorSid -cne [Security.Principal.WindowsIdentity]::GetCurrent().User.Value) {
            throw 'WAKE_STATE_ACCESS_EXISTING_LOCAL_USER_AUTHORITY_REQUIRED'
        }
        Assert-Stopped
        $rootPath = [string]$policy.sameStateRoot.path
        if ($QualifiedHost.StartsWith($rootPath + '\',[StringComparison]::OrdinalIgnoreCase)) { throw 'WAKE_STATE_ACCESS_QUALIFIED_NATIVE_OUTSIDE_STATE_REQUIRED' }
        $PlanPath=[CatDesk.WakeStateAccess.ResourcePin]::ValidateEvidencePath($EvidenceDirectory,$PlanPath,$rootPath)
        $evidencePin=[CatDesk.WakeStateAccess.ResourcePin]::CaptureEvidence($EvidenceDirectory)
        $pins.Add($evidencePin)
        $evidenceIdentity=$evidencePin.Read()
        if ($evidenceIdentity.Owner -cne $policy.operatorSid) { throw 'WAKE_STATE_ACCESS_ENROLLED_EVIDENCE_OWNER_REQUIRED' }
        # All existing files FIRST. Root inheritance is committed LAST: Windows
        # otherwise recalculates new parent inheritance during a child ACL set.
        $roles = @(
            @('install-lock','install.lock',$false), @('host-lock','host.lock',$false),
            @('transaction-lock','transaction.lock',$false), @('selection','current.json',$false)
        )
        if (Test-Path -LiteralPath (Join-Path $rootPath 'browser-session.lock')) { $roles += ,@('browser-lock','browser-session.lock',$false) }
        if (Test-Path -LiteralPath (Join-Path $rootPath 'reviewed-install-handoff.json')) {
            throw 'WAKE_STATE_ACCESS_EXISTING_HANDOFF_RECONCILIATION_REQUIRED'
        }
        $roles += ,@('versions','versions',$true)
        $roles += ,@('state-root','',$true)
        $observed = [Collections.Generic.List[object]]::new()
        $witness = [Collections.Generic.List[object]]::new()
        # Acquire the root's MAXIMUM_ALLOWED handle BEFORE its children. Child
        # pins borrow this exact retained ancestor instead of opening a second
        # incompatible no-delete ancestor handle over the same writable root.
        $rootPin=[CatDesk.WakeStateAccess.ResourcePin]::Capture($rootPath,$true,$Execute,$false)
        $pins.Add($rootPin)
        $rootIdentity=$rootPin.Read()
        if ([Convert]::ToUInt64($rootIdentity.VolumeSerial,16) -ne $policy.sameStateRoot.identity.volumeSerial -or
            $rootIdentity.FileId -cne $policy.sameStateRoot.identity.fileIdHex) { throw 'WAKE_STATE_ACCESS_ENROLLED_ROOT_IDENTITY_CHANGED' }
        foreach ($role in $roles) {
            $exclusive = $Execute -and $role[0].EndsWith('-lock')
            $pin = if ($role[1]) { [CatDesk.WakeStateAccess.ResourcePin]::CaptureChild($rootPin,$role[1],$role[2],$Execute,$exclusive) } else { $rootPin }
            if ($role[1]) { $pins.Add($pin) }
            $snapshot = $pin.Read()
            $observed.Add([pscustomobject]@{role=$role[0];relativePath=$role[1];directory=$role[2];snapshot=$snapshot;pin=$pin})
        }
        # Snapshot TOP-LEVEL descriptors only, never conversation/profile contents.
        # Inheritable ACEs do not propagate to these existing children.
        $targetNames = @($roles | ForEach-Object { [string]$_[1] })
        $children = @(Get-ChildItem -LiteralPath $rootPath -Force -ErrorAction Stop)
        if ($children.Count -gt 256) { throw 'WAKE_STATE_ACCESS_WITNESS_BOUNDS' }
        foreach ($child in $children) {
            if ($targetNames -ccontains $child.Name) { continue }
            $pin = [CatDesk.WakeStateAccess.ResourcePin]::CaptureChild($rootPin,$child.Name,$child.PSIsContainer,$false,$false)
            $pins.Add($pin)
            $witness.Add([pscustomobject]@{name=$child.Name;snapshot=$pin.Read();pin=$pin})
        }
        $stateHashes = [ordered]@{}
        foreach ($name in @('current.json','previous.json','control.json','config.json')) {
            $contentPin = if ($name -ceq 'current.json') { @($observed | Where-Object { $_.role -ceq 'selection' })[0].pin }
                          else { @($witness | Where-Object { $_.name -ceq $name })[0].pin }
            $bytes = $contentPin.ReadContent()
            $stateHashes[$name] = Hash-Bytes $bytes
            if ($name -ceq 'control.json') {
                $control = [Text.UTF8Encoding]::new($false,$true).GetString($bytes) | ConvertFrom-Json -DateKind String
                if ($control.desired -cne 'STOPPED') { throw 'WAKE_STATE_ACCESS_STOPPED_CONTROL_REQUIRED' }
            }
        }
        Assert-Stopped
        if (!(Test-Path -LiteralPath $PlanPath)) {
            if ($Execute -or $ExpectedPlanSha256) { throw 'WAKE_STATE_ACCESS_PREPARED_PLAN_REQUIRED' }
            $entries = @($observed | ForEach-Object {
                [ordered]@{role=$_.role;relativePath=$_.relativePath;directory=$_.directory;before=$_.snapshot;
                    afterSddl=[CatDesk.WakeStateAccess.ResourcePin]::PlannedSddl($_.snapshot.Sddl,$_.role,$policy.serviceSid)}
            })
            $plan = [ordered]@{schemaVersion=1;purpose='EXACT_EXISTING_WAKE_BROKER_STATE_ACCESS';createdUtc=[DateTimeOffset]::UtcNow.ToString('o');
                expiresUtc=[DateTimeOffset]::UtcNow.AddDays(3).ToString('o');policySha256=$ExpectedPolicySha256;
                qualifiedHostSha256=$ExpectedHostSha256;nativeBrokerSnapshot=$nativeBefore;
                evidenceDirectory=$EvidenceDirectory;evidenceIdentity=$evidenceIdentity.Identity;
                operatorSid=$policy.operatorSid;serviceSid=$policy.serviceSid;rootPath=$rootPath;rootIdentity=$rootIdentity.Identity;
                stateHashes=$stateHashes;entries=$entries;witnesses=@($witness | ForEach-Object { [ordered]@{name=$_.name;snapshot=$_.snapshot} });
                releaseSelectionAuthorized=$false;signatureAuthorized=$false;submissionAuthorized=$false}
            $bytes = [Text.UTF8Encoding]::new($false).GetBytes(($plan | ConvertTo-Json -Depth 12) + [Environment]::NewLine)
            Save-New ([IO.Path]::GetFileName($PlanPath)) $bytes
            [ordered]@{state='WAKE_STATE_ACCESS_PLAN_PREPARED_NOT_APPROVED';planSha256=(Hash-Bytes $bytes);resources=$entries.Count;
                preservedTopLevelDescriptors=$witness.Count;rootIdentityMatches=$true;protectedWrites=0;aclWrites=0;signatures=0;submissionCalls=0} | ConvertTo-Json -Compress
            return
        }
        $planPin=[CatDesk.WakeStateAccess.ResourcePin]::Capture($PlanPath,$false,$false,$false)
        $pins.Add($planPin)
        $planStream = Open-Read $PlanPath
        $planBytes = Read-Bytes $planStream
        $planHash = Hash-Bytes $planBytes
        if ($ExpectedPlanSha256 -cnotmatch '^[a-f0-9]{64}$' -or $planHash -cne $ExpectedPlanSha256) { throw 'WAKE_STATE_ACCESS_APPROVED_PLAN_HASH_REQUIRED' }
        $plan = [Text.UTF8Encoding]::new($false,$true).GetString($planBytes) | ConvertFrom-Json -DateKind String
        if ($plan.schemaVersion -ne 1 -or $plan.purpose -cne 'EXACT_EXISTING_WAKE_BROKER_STATE_ACCESS' -or
            $plan.policySha256 -cne $ExpectedPolicySha256 -or $plan.operatorSid -cne $policy.operatorSid -or
            $plan.qualifiedHostSha256 -cne $ExpectedHostSha256 -or
            $plan.evidenceDirectory -cne $EvidenceDirectory -or $plan.evidenceIdentity -cne $evidenceIdentity.Identity -or
            ($plan.nativeBrokerSnapshot|ConvertTo-Json -Depth 8 -Compress) -cne ($nativeBefore|ConvertTo-Json -Depth 8 -Compress) -or
            $plan.serviceSid -cne $policy.serviceSid -or $plan.rootPath -cne $rootPath -or $plan.rootIdentity -cne $rootIdentity.Identity -or
            [DateTimeOffset]::Parse($plan.expiresUtc) -le [DateTimeOffset]::UtcNow -or $plan.entries.Count -ne $observed.Count -or
            $plan.witnesses.Count -ne $witness.Count) { throw 'WAKE_STATE_ACCESS_PLAN_BINDING_OR_EXPIRY_CHANGED' }
        foreach ($name in $stateHashes.Keys) { if ($stateHashes[$name] -cne $plan.stateHashes.$name) { throw 'WAKE_STATE_ACCESS_STATE_BYTES_CHANGED' } }
        for ($i=0; $i -lt $witness.Count; $i++) {
            if ($witness[$i].name -cne $plan.witnesses[$i].name -or
                $witness[$i].snapshot.Identity -cne $plan.witnesses[$i].snapshot.Identity -or
                ![CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($witness[$i].snapshot.Sddl,$plan.witnesses[$i].snapshot.Sddl)) {
                throw 'WAKE_STATE_ACCESS_UNRELATED_WITNESS_CHANGED'
            }
        }
        $states = [Collections.Generic.List[string]]::new()
        for ($i=0; $i -lt $observed.Count; $i++) {
            $entry=$plan.entries[$i]; $actual=$observed[$i]
            if ($entry.role -cne $actual.role -or $entry.relativePath -cne $actual.relativePath -or $entry.directory -ne $actual.directory -or
                $actual.snapshot.Identity -cne $entry.before.Identity -or
                ![CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($entry.afterSddl,
                    [CatDesk.WakeStateAccess.ResourcePin]::PlannedSddl($entry.before.Sddl,$entry.role,$policy.serviceSid))) { throw 'WAKE_STATE_ACCESS_EXACT_RESOURCE_CHANGED' }
            $state = if ([CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($actual.snapshot.Sddl,$entry.before.Sddl)) { 'BEFORE' }
                     elseif ([CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($actual.snapshot.Sddl,$entry.afterSddl)) { 'AFTER' }
                     else { 'UNEXPECTED' }
            $states.Add($state)
        }
        # One authoritative fence per frozen plan digest in its admitted,
        # identity-bound namespace, regardless of a copied plan's basename.
        $attemptName=[CatDesk.WakeStateAccess.ResourcePin]::AttemptFileName($planHash)
        $attemptPath=Join-Path $EvidenceDirectory $attemptName
        if (!$Execute) {
            [ordered]@{state='WAKE_STATE_ACCESS_PLAN_OBSERVED';resourceStates=$states.ToArray();originalAttemptPresent=(Test-Path -LiteralPath $attemptPath);
                protectedWrites=0;aclWrites=0;signatures=0;submissionCalls=0} | ConvertTo-Json -Compress
            return
        }
        if (@($states | Where-Object { $_ -cne 'BEFORE' }).Count -or (Test-Path -LiteralPath $attemptPath)) {
            throw 'WAKE_STATE_ACCESS_ORIGINAL_ATTEMPT_RECONCILIATION_REQUIRED'
        }
        $journal = $evidencePin.NewEvidenceFile($attemptName)
        function Record([string]$phase,[string]$role) {
            $record=[ordered]@{observedUtc=[DateTimeOffset]::UtcNow.ToString('o');planSha256=$planHash;phase=$phase;role=$role}
            $bytes=[Text.UTF8Encoding]::new($false).GetBytes(($record|ConvertTo-Json -Compress)+[Environment]::NewLine)
            $journal.Write($bytes); $journal.Flush($true)
        }
        Record 'STARTED' ''
        for ($i=0; $i -lt $observed.Count; $i++) {
            Assert-Stopped
            $entry=$plan.entries[$i]; $actual=$observed[$i]
            Record 'APPLYING' $entry.role
            $actual.pin.Apply($entry.before.Identity,$entry.before.Sddl,$entry.role,$policy.serviceSid)
            Record 'VERIFIED' $entry.role
        }
        foreach ($item in $witness) {
            $after=$item.pin.Read()
            if ($after.Identity -cne $item.snapshot.Identity -or
                ![CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($after.Sddl,$item.snapshot.Sddl)) { throw 'WAKE_STATE_ACCESS_UNRELATED_READBACK_CHANGED' }
        }
        # Recheck the ENTIRE finished target set after the root-last operation,
        # not just each target at the earlier individual setter boundary.
        for ($i=0; $i -lt $observed.Count; $i++) {
            $after=$observed[$i].pin.Read(); $entry=$plan.entries[$i]
            if ($after.Identity -cne $entry.before.Identity -or
                ![CatDesk.WakeStateAccess.ResourcePin]::EquivalentSecurity($after.Sddl,$entry.afterSddl)) {
                throw 'WAKE_STATE_ACCESS_FINAL_RESOURCE_CHANGED'
            }
        }
        foreach ($name in $stateHashes.Keys) {
            $contentPin=if ($name -ceq 'current.json') { @($observed | Where-Object { $_.role -ceq 'selection' })[0].pin }
                        else { @($witness | Where-Object { $_.name -ceq $name })[0].pin }
            if ((Hash-Bytes $contentPin.ReadContent()) -cne $stateHashes[$name]) { throw 'WAKE_STATE_ACCESS_FINAL_STATE_BYTES_CHANGED' }
        }
        if ((Hash-Bytes (Read-Bytes $policyStream)) -cne $ExpectedPolicySha256) { throw 'WAKE_STATE_ACCESS_FINAL_POLICY_CHANGED' }
        $null=$policyPin.Read(); $null=$evidencePin.Read()
        Assert-Stopped
        Record 'COMPLETE' ''
        [ordered]@{state='WAKE_STATE_ACCESS_REPAIRED_BROKER_STOPPED';planSha256=$planHash;resources=$observed.Count;
            preservedTopLevelDescriptors=$witness.Count;stateBytesUnchanged=$true;brokerStarted=$false;selectionChanged=$false;
            signatures=0;submissionCalls=0} | ConvertTo-Json -Compress
    } finally {
        if ($journal) { $journal.Dispose() }
        if ($planStream) { $planStream.Dispose() }
        if ($policyStream) { $policyStream.Dispose() }
        for ($i=$pins.Count-1; $i -ge 0; $i--) { $pins[$i].Dispose() }
    }
}
