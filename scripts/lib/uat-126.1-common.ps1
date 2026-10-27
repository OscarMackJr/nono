# uat-126.1-common.ps1 - shared library for the phase 126.1 UAT harnesses (plan 126.1-86).
#
# Dot-source it from a harness (resolved from the harness's own $PSScriptRoot):
#
#   . (Join-Path $PSScriptRoot 'lib\uat-126.1-common.ps1')
#
# Windows PowerShell 5.1 compatible. Nothing in this file writes, creates or re-ACLs anything,
# EXCEPT Complete-ElevatedBlocks, which writes (on PASS) or deletes (on FAIL) this run's own
# block files under the validated %TEMP%. It provides:
#
#   Write-Check / Register-UatCheckResult   a check row; the first FAIL row stops every later
#                                           elevated block (R6-C-IN-08).
#   Get-SinkSnapshot / Compare-SinkSnapshot / Get-SinkSnapshotSummary
#                                           the READ-only deep snapshot (R6-C-WR-04).
#   Resolve-UatBase                         a scratch base by FINAL path, refused under the
#                                           real <ProgramData>\nono (R6-C-WR-05).
#   Test-UatResiduePath / Get-UatResidueLines / Format-ElevatedLiteral
#                                           validated paths for elevated text (R6-C-WR-06).
#   Test-UatSymlinkFixture                  the plan-87 R7-S fixture rules.
#   Initialize-UatBlocks / Write-ElevatedBlock / Complete-ElevatedBlocks / Read-BlockTranscript
#                                           the deferred, transcript-wrapped block writer.
#   (plan 126.1-93) Save-UatPinnedSnapshot / Read-UatPinnedSnapshot   a pinned real-tree baseline;
#   Format-LinkSafeDelete                   a paste-time-checked, non-traversing delete line;
#   New-UatNonce / Clear-UatBlockArtifacts / Test-UatShellExercised   per-run block binding;
#   Set-UatCheckLog / Write-UatWarn / Write-UatResult                 rows also logged to a file.
# Save-UatPinnedSnapshot, Clear-UatBlockArtifacts and a set check log also write (or delete) this
# harness's own files under the validated %TEMP% only.
#
# Native reads go through a small Add-Type class (NonoUat.Native). Every handle it opens asks
# for read access only (FILE_READ_ATTRIBUTES, READ_CONTROL, FILE_READ_DATA, and an attempted
# ACCESS_SYSTEM_SECURITY for the SACL), with FILE_FLAG_OPEN_REPARSE_POINT on every entry so a
# link is described, never followed.

if (-not ('NonoUat.Native' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace NonoUat {
    public sealed class EntryFacts {
        public string Links = "unreadable";
        public string Sddl = "unreadable";
        public string Sacl = "unreadable";
        public string Streams = "unreadable";
        public string Reparse = "none";
        public List<string> Unreadable = new List<string>();
    }

    public static class Native {
        const uint FILE_READ_DATA = 0x1;
        const uint FILE_READ_ATTRIBUTES = 0x80;
        const uint READ_CONTROL = 0x20000;
        const uint SYNCHRONIZE = 0x100000;
        const uint ACCESS_SYSTEM_SECURITY = 0x01000000;
        const uint SHARE_ALL = 7;
        const uint OPEN_EXISTING = 3;
        const uint BACKUP_SEMANTICS = 0x02000000;
        const uint OPEN_REPARSE_POINT = 0x00200000;
        const uint OWNER_GROUP_DACL_LABEL = 0x1 | 0x2 | 0x4 | 0x10;
        const uint SACL_INFO = 0x8;
        const uint FSCTL_GET_REPARSE_POINT = 0x000900A8;

        [StructLayout(LayoutKind.Sequential)]
        struct BY_HANDLE_FILE_INFORMATION {
            public uint Attributes;
            public uint C1, C2, A1, A2, W1, W2;
            public uint Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow;
        }

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern uint GetFinalPathNameByHandleW(SafeFileHandle h, StringBuilder buffer, uint length, uint flags);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetFileInformationByHandle(SafeFileHandle h, out BY_HANDLE_FILE_INFORMATION info);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetFileInformationByHandleEx(SafeFileHandle h, int infoClass, IntPtr buffer, uint size);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool DeviceIoControl(SafeFileHandle h, uint code, IntPtr inBuffer, uint inSize, IntPtr outBuffer, uint outSize, out uint returned, IntPtr overlapped);
        [DllImport("advapi32.dll", SetLastError = true)]
        static extern uint GetSecurityInfo(SafeFileHandle h, int objectType, uint info, IntPtr owner, IntPtr group, IntPtr dacl, IntPtr sacl, out IntPtr descriptor);
        [DllImport("advapi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern bool ConvertSecurityDescriptorToStringSecurityDescriptorW(IntPtr descriptor, uint revision, uint info, out IntPtr text, out uint length);
        [DllImport("kernel32.dll")]
        static extern IntPtr LocalFree(IntPtr p);

        static SafeFileHandle Open(string path, uint access, bool noFollow) {
            uint flags = BACKUP_SEMANTICS | (noFollow ? OPEN_REPARSE_POINT : 0);
            SafeFileHandle h = CreateFileW(path, access, SHARE_ALL, IntPtr.Zero, OPEN_EXISTING, flags, IntPtr.Zero);
            if (h.IsInvalid) {
                int e = Marshal.GetLastWin32Error();
                h.Dispose();
                throw new Win32Exception(e);
            }
            return h;
        }

        static string Hex(byte[] bytes) {
            StringBuilder sb = new StringBuilder(bytes.Length * 2);
            foreach (byte b in bytes) { sb.Append(b.ToString("x2")); }
            return sb.ToString();
        }

        public static string Sha256Text(string text) {
            using (SHA256 sha = SHA256.Create()) {
                return Hex(sha.ComputeHash(Encoding.UTF8.GetBytes(text)));
            }
        }

        // The final (long-form, link-resolved) path of an EXISTING object, without the \\?\ prefix.
        // Opened for FILE_READ_ATTRIBUTES only; links ARE followed (that is the point).
        public static string FinalPath(string path) {
            using (SafeFileHandle h = Open(path, FILE_READ_ATTRIBUTES, false)) {
                StringBuilder sb = new StringBuilder(1024);
                uint n = GetFinalPathNameByHandleW(h, sb, (uint)sb.Capacity, 0);
                if (n == 0) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                if (n >= sb.Capacity) {
                    sb = new StringBuilder((int)n + 1);
                    n = GetFinalPathNameByHandleW(h, sb, (uint)sb.Capacity, 0);
                    if (n == 0 || n >= sb.Capacity) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                }
                string s = sb.ToString();
                if (s.StartsWith(@"\\?\UNC\", StringComparison.Ordinal)) { return @"\\" + s.Substring(8); }
                if (s.StartsWith(@"\\?\", StringComparison.Ordinal)) { return s.Substring(4); }
                return s;
            }
        }

        static string SddlOf(SafeFileHandle h, uint info) {
            IntPtr sd;
            uint rc = GetSecurityInfo(h, 1, info, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, out sd);
            if (rc != 0) { throw new Win32Exception((int)rc); }
            try {
                IntPtr text;
                uint length;
                if (!ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, 1, info, out text, out length)) {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
                try { return Marshal.PtrToStringUni(text); } finally { LocalFree(text); }
            } finally {
                LocalFree(sd);
            }
        }

        // Owner + Group + DACL + mandatory label of one object, as SDDL, the object itself (never
        // a link target).
        public static string GetSddl(string path) {
            using (SafeFileHandle h = Open(path, READ_CONTROL, true)) {
                return SddlOf(h, OWNER_GROUP_DACL_LABEL);
            }
        }

        static string HashStream(string streamPath) {
            using (SafeFileHandle h = Open(streamPath, FILE_READ_DATA | SYNCHRONIZE, true))
            using (FileStream fs = new FileStream(h, FileAccess.Read))
            using (SHA256 sha = SHA256.Create()) {
                return Hex(sha.ComputeHash(fs));
            }
        }

        // Every data stream (unnamed and alternate) of the object behind h, sorted, each as
        // <escaped name>:<SHA-256 or 'unreadable'>. An object with no stream (a directory without
        // an ADS) is the empty string.
        static string Streams(string path, SafeFileHandle h, out bool contentUnreadable) {
            contentUnreadable = false;
            int size = 4096;
            while (true) {
                IntPtr buf = Marshal.AllocHGlobal(size);
                try {
                    if (!GetFileInformationByHandleEx(h, 7, buf, (uint)size)) {
                        int e = Marshal.GetLastWin32Error();
                        if (e == 38) { return ""; }
                        if ((e == 234 || e == 122) && size < (1 << 24)) { size *= 2; continue; }
                        throw new Win32Exception(e);
                    }
                    List<string> names = new List<string>();
                    int off = 0;
                    while (true) {
                        int next = Marshal.ReadInt32(buf, off);
                        int nameBytes = Marshal.ReadInt32(buf, off + 4);
                        if (nameBytes < 0 || off + 24 + nameBytes > size) { throw new InvalidDataException("stream list overruns its buffer"); }
                        names.Add(Marshal.PtrToStringUni(IntPtr.Add(buf, off + 24), nameBytes / 2));
                        if (next <= 0) { break; }
                        off += next;
                        if (off >= size) { throw new InvalidDataException("stream list overruns its buffer"); }
                    }
                    names.Sort(StringComparer.Ordinal);
                    List<string> parts = new List<string>();
                    foreach (string name in names) {
                        string digest;
                        try {
                            digest = HashStream(path + name);
                        } catch (Exception) {
                            digest = "unreadable";
                            contentUnreadable = true;
                        }
                        parts.Add(Uri.EscapeDataString(name) + ":" + digest);
                    }
                    return string.Join(";", parts.ToArray());
                } finally {
                    Marshal.FreeHGlobal(buf);
                }
            }
        }

        // <tag>:<SHA-256 of the whole reparse buffer>:<escaped substitute name for junctions and
        // symlinks, else empty>.
        static string Reparse(SafeFileHandle h) {
            int size = 16 * 1024;
            IntPtr buf = Marshal.AllocHGlobal(size);
            try {
                uint returned;
                if (!DeviceIoControl(h, FSCTL_GET_REPARSE_POINT, IntPtr.Zero, 0, buf, (uint)size, out returned, IntPtr.Zero)) {
                    throw new Win32Exception(Marshal.GetLastWin32Error());
                }
                if (returned < 8 || returned > size) { throw new InvalidDataException("short reparse buffer"); }
                byte[] data = new byte[returned];
                Marshal.Copy(buf, data, 0, (int)returned);
                uint tag = BitConverter.ToUInt32(data, 0);
                string target = "";
                int pathBuffer = -1;
                if (tag == 0xA0000003) { pathBuffer = 16; }
                if (tag == 0xA000000C) { pathBuffer = 20; }
                if (pathBuffer > 0 && returned >= pathBuffer) {
                    int subOff = BitConverter.ToUInt16(data, 8);
                    int subLen = BitConverter.ToUInt16(data, 10);
                    if (pathBuffer + subOff + subLen <= returned) {
                        target = Encoding.Unicode.GetString(data, pathBuffer + subOff, subLen);
                    }
                }
                using (SHA256 sha = SHA256.Create()) {
                    return tag.ToString("x8") + ":" + Hex(sha.ComputeHash(data)) + ":" + Uri.EscapeDataString(target);
                }
            } finally {
                Marshal.FreeHGlobal(buf);
            }
        }

        // Every per-entry fact except the path metadata, read-only, the entry itself (never a
        // link target). A fact that cannot be read is 'unreadable' and named in Unreadable; the
        // SACL is recorded as unreadable(privilege) or unreadable(denied) and is NOT counted.
        public static EntryFacts Probe(string path, bool isReparse) {
            EntryFacts f = new EntryFacts();
            try {
                using (SafeFileHandle h = Open(path, FILE_READ_ATTRIBUTES, true)) {
                    try {
                        BY_HANDLE_FILE_INFORMATION info;
                        if (!GetFileInformationByHandle(h, out info)) { throw new Win32Exception(Marshal.GetLastWin32Error()); }
                        f.Links = info.Links.ToString();
                    } catch (Exception) { f.Unreadable.Add("links"); }
                    try {
                        bool contentUnreadable;
                        f.Streams = Streams(path, h, out contentUnreadable);
                        if (contentUnreadable) { f.Unreadable.Add("content"); }
                    } catch (Exception) { f.Unreadable.Add("streams"); }
                    if (isReparse) {
                        try { f.Reparse = Reparse(h); } catch (Exception) { f.Reparse = "unreadable"; f.Unreadable.Add("reparse"); }
                    }
                }
            } catch (Exception) {
                f.Unreadable.Add("links");
                f.Unreadable.Add("streams");
                if (isReparse) { f.Reparse = "unreadable"; f.Unreadable.Add("reparse"); }
            }
            try {
                f.Sddl = Sha256Text(GetSddl(path));
            } catch (Exception) { f.Unreadable.Add("descriptor"); }
            try {
                using (SafeFileHandle h = Open(path, READ_CONTROL | ACCESS_SYSTEM_SECURITY, true)) {
                    f.Sacl = Sha256Text(SddlOf(h, SACL_INFO));
                }
            } catch (Win32Exception e) {
                f.Sacl = (e.NativeErrorCode == 1314) ? "unreadable(privilege)" : "unreadable(denied)";
            } catch (Exception) {
                f.Sacl = "unreadable(denied)";
            }
            return f;
        }
    }
}
'@
}

# ---------------------------------------------------------------------------------------------
# Check rows
# ---------------------------------------------------------------------------------------------
$script:UatAnyCheckFailed = $false
$script:UatCheckLog = $null

# Record one check result without printing it. The first $false stops every later elevated
# block (Write-ElevatedBlock refuses) and makes Complete-ElevatedBlocks delete instead of write.
function Register-UatCheckResult {
    param([bool]$Ok)
    if (-not $Ok) { $script:UatAnyCheckFailed = $true }
}

# Plan 126.1-93 (the sixth-run gap): every check row, WARN row and RESULT line is also appended
# to the phase log once Set-UatCheckLog has been called, so the operator evidence no longer
# depends on pasted console text. The path must be absolute; $null or '' turns logging off.
function Set-UatCheckLog {
    param([string]$Path)
    if ([string]::IsNullOrEmpty($Path)) { $script:UatCheckLog = $null; return }
    if (-not [System.IO.Path]::IsPathRooted($Path)) { throw ("Set-UatCheckLog: not an absolute path: {0}" -f $Path) }
    $script:UatCheckLog = $Path
}

function Add-UatCheckLogLine {
    param([string]$Line)
    if (-not $script:UatCheckLog) { return }
    [System.IO.File]::AppendAllText($script:UatCheckLog, ($Line + "`n"), (New-Object System.Text.UTF8Encoding($false)))
}

function Write-Check {
    param([string]$Name, [bool]$Ok, [string]$Detail)
    $verdict = if ($Ok) { 'PASS' } else { 'FAIL' }
    $line = "[{0}] {1} - {2}" -f $verdict, $Name, $Detail
    Write-Host $line
    Add-UatCheckLogLine $line
    Register-UatCheckResult $Ok
    return $Ok
}

# A WARN row: printed and logged, never fails the run.
function Write-UatWarn {
    param([string]$Name, [string]$Detail)
    $line = "[WARN] {0} - {1}" -f $Name, $Detail
    Write-Host $line
    Add-UatCheckLogLine $line
}

# The RESULT line, printed and logged.
function Write-UatResult {
    param([bool]$Ok)
    $line = if ($Ok) { 'RESULT: PASS (all checks)' } else { 'RESULT: FAIL' }
    Write-Host $line
    Add-UatCheckLogLine $line
}

# ---------------------------------------------------------------------------------------------
# Path helpers
# ---------------------------------------------------------------------------------------------

# A validated-path result. Only the functions in this file create one with Ok = $true.
function New-UatPathResult {
    param([bool]$Ok, [string]$Path, [string]$Reason)
    $o = New-Object PSObject -Property @{ Ok = $Ok; Path = $Path; Reason = $Reason }
    $o.PSObject.TypeNames.Insert(0, 'NonoUat.ValidatedPath')
    return $o
}

# Components of a drive-rooted absolute path, or $null when the path is not one.
function Split-UatPath {
    param([string]$Path)
    if ([string]::IsNullOrEmpty($Path)) { return $null }
    if ($Path -notmatch '^[A-Za-z]:[\\/]') { return $null }
    $parts = @($Path -split '[\\/]')
    $out = New-Object System.Collections.Generic.List[string]
    for ($i = 0; $i -lt $parts.Count; $i++) {
        if ($parts[$i] -eq '') {
            if ($i -eq $parts.Count - 1) { continue }
            return $null
        }
        $out.Add($parts[$i])
    }
    return , $out.ToArray()
}

# Equal-or-under by component, ASCII/Unicode case folded (never a string prefix).
function Test-UatUnder {
    param([string]$Child, [string]$Parent)
    $c = Split-UatPath $Child
    $p = Split-UatPath $Parent
    if (($null -eq $c) -or ($null -eq $p)) { return $false }
    if ($c.Count -lt $p.Count) { return $false }
    for ($i = 0; $i -lt $p.Count; $i++) {
        if (-not [string]::Equals($c[$i], $p[$i], [StringComparison]::OrdinalIgnoreCase)) { return $false }
    }
    return $true
}

# `'`, `;`, backtick, `$`, CR or LF: never allowed in a path that reaches elevated text.
function Test-UatMetachar {
    param([string]$Path)
    return ($Path.IndexOfAny([char[]]@([char]39, [char]59, [char]96, [char]36, [char]13, [char]10)) -ge 0)
}

# Attributes of the object itself (GetFileAttributes does not follow a link), or $null.
function Get-UatAttributes {
    param([string]$Path)
    try { return [System.IO.File]::GetAttributes($Path) } catch { return $null }
}

# The real <ProgramData>\nono, as one or two final-path spellings (ProgramData resolved, and
# nono itself resolved when it can be opened).
function Get-UatRealNono {
    $pd = [Environment]::GetFolderPath('CommonApplicationData')
    $forms = New-Object System.Collections.Generic.List[string]
    $forms.Add((Join-Path $pd 'nono'))
    try { $forms.Add((Join-Path ([NonoUat.Native]::FinalPath($pd)) 'nono')) } catch { }
    $nono = Join-Path $pd 'nono'
    if ($null -ne (Get-UatAttributes $nono)) {
        try { $forms.Add([NonoUat.Native]::FinalPath($nono)) } catch { }
    }
    return , $forms.ToArray()
}

# Resolve a scratch base WITHOUT creating anything (R6-C-WR-05):
#   - drive-rooted absolute, no '.' or '..' component;
#   - the nearest EXISTING ancestor's final path (GetFinalPathNameByHandleW: long names, links
#     resolved), with the missing tail re-joined;
#   - refused when the resolved path (or the path as written) is under the real
#     <ProgramData>\nono, by component, case-insensitively;
#   - refused when any EXISTING component is a reparse point.
# Returns a NonoUat.ValidatedPath: Ok, Path (resolved long form), Reason.
function Resolve-UatBase {
    param([string]$Path)
    $parts = Split-UatPath $Path
    if ($null -eq $parts) { return (New-UatPathResult $false $null ("not a drive-rooted absolute path: {0}" -f $Path)) }
    foreach ($p in $parts) {
        if (($p -eq '..') -or ($p -eq '.')) { return (New-UatPathResult $false $null ("a '{0}' component is refused: {1}" -f $p, $Path)) }
    }
    # Nearest existing ancestor (the drive root always exists on a live volume).
    $existing = -1
    for ($n = $parts.Count; $n -ge 1; $n--) {
        $prefix = ($parts[0..($n - 1)] -join '\')
        if ($n -eq 1) { $prefix = $prefix + '\' }
        if ($null -ne (Get-UatAttributes $prefix)) { $existing = $n; break }
    }
    if ($existing -lt 1) { return (New-UatPathResult $false $null ("no existing ancestor: {0}" -f $Path)) }
    $anchor = ($parts[0..($existing - 1)] -join '\')
    if ($existing -eq 1) { $anchor = $anchor + '\' }
    try {
        $final = [NonoUat.Native]::FinalPath($anchor).TrimEnd('\')
    } catch {
        return (New-UatPathResult $false $null ("the final path of {0} cannot be read: {1}" -f $anchor, $_.Exception.Message))
    }
    $resolved = $final
    if ($existing -lt $parts.Count) {
        $resolved = $final + '\' + ($parts[$existing..($parts.Count - 1)] -join '\')
    }
    foreach ($nono in (Get-UatRealNono)) {
        if ((Test-UatUnder $resolved $nono) -or (Test-UatUnder $Path $nono)) {
            return (New-UatPathResult $false $null ("{0} resolves to {1}, under the real {2} (the UAT only reads there)" -f $Path, $resolved, $nono))
        }
    }
    for ($n = 2; $n -le $existing; $n++) {
        $prefix = ($parts[0..($n - 1)] -join '\')
        $a = Get-UatAttributes $prefix
        if (($null -ne $a) -and (($a -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) {
            return (New-UatPathResult $false $null ("the component {0} is a reparse point" -f $prefix))
        }
    }
    return (New-UatPathResult $true $resolved '')
}

# [IO.Path]::GetTempPath() in final (long) form, or $null.
function Get-UatTempRoot {
    $r = Resolve-UatBase ([System.IO.Path]::GetTempPath())
    if (-not $r.Ok) { return $null }
    return $r.Path
}

# The leaf names the probe tests leave behind (tempfile adds 6 alphanumerics), the req-end-25
# scratch root, the round-7 scratch roots (plan 87 added `fresh`, the UAT row (e) root), and
# tempfile's default name. Derived from the
# `.prefix("...")` calls in sink_acl_probe_tests.rs, receipt_sink.rs, receipt_commands.rs and
# the broker's main.rs (plan 126.1-86 SUMMARY lists them).
$script:UatResidueLeafPattern = '^(nono-(sink-probe|chainhold-probe|chainhold-launch|chainhold-latency|unguarded-probe|broker-hold-probe|legacy-guard-probe|unguarded-lowil|unguarded-ac|p78-e2e-low|p78-e2e-ctl)-[A-Za-z0-9]{6}|nono-r5-live-[0-9]{1,10}|nono-r7-(uat|hint|foreign|fresh|symlink|live)(-[A-Za-z0-9]{1,16})?|\.tmp(fresh)?[A-Za-z0-9]{6})$'

# Validate a path for elevated text (R6-C-WR-06). Rules, in order:
#   - no `'`, `;`, backtick, `$`, CR or LF;
#   - absolute, no '.'/'..', resolved by final path (Resolve-UatBase: never under the real nono,
#     no reparse point on any component);
#   - by component under the long-form [IO.Path]::GetTempPath(), or under -ScratchBase (which is
#     itself re-validated through Resolve-UatBase);
#   - it exists, is a directory, and is not a reparse point;
#   - with -Residue, its leaf matches the probe allow-pattern.
# Re-validate every path at print time; a path read back from a state file is never trusted.
function Test-UatResiduePath {
    param([string]$Path, [string]$ScratchBase, [switch]$Residue)
    if ([string]::IsNullOrEmpty($Path)) { return (New-UatPathResult $false $null 'empty path') }
    if (Test-UatMetachar $Path) { return (New-UatPathResult $false $null ('a quote, semicolon, backtick, dollar, CR or LF metacharacter is refused: {0}' -f $Path)) }
    $r = Resolve-UatBase $Path
    if (-not $r.Ok) { return $r }
    if (Test-UatMetachar $r.Path) { return (New-UatPathResult $false $null ("the resolved path holds a metacharacter: {0}" -f $r.Path)) }
    $roots = New-Object System.Collections.Generic.List[string]
    $tempRoot = Get-UatTempRoot
    if ($tempRoot) { $roots.Add($tempRoot) }
    if ($ScratchBase) {
        $b = Resolve-UatBase $ScratchBase
        if ($b.Ok) { $roots.Add($b.Path) }
    }
    $underRoot = $false
    foreach ($root in $roots) {
        $rp = Split-UatPath $r.Path
        $pp = Split-UatPath $root
        if ((Test-UatUnder $r.Path $root) -and ($rp.Count -gt $pp.Count)) { $underRoot = $true }
    }
    if (-not $underRoot) { return (New-UatPathResult $false $null ("{0} is not under the temp root or the validated scratch base" -f $r.Path)) }
    $a = Get-UatAttributes $r.Path
    if ($null -eq $a) { return (New-UatPathResult $false $null ("{0} does not exist" -f $r.Path)) }
    if (($a -band [System.IO.FileAttributes]::Directory) -eq 0) { return (New-UatPathResult $false $null ("{0} is not a directory" -f $r.Path)) }
    if (($a -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { return (New-UatPathResult $false $null ("{0} is a reparse point" -f $r.Path)) }
    if ($Residue) {
        $leaf = Split-Path -Leaf $r.Path
        if ($leaf -cnotmatch $script:UatResidueLeafPattern) { return (New-UatPathResult $false $null ("leaf {0} does not match the probe residue allow-pattern" -f $leaf)) }
    }
    return (New-UatPathResult $true $r.Path '')
}

# The paths of every `residue_path='<path>'` line in a test's output (quoted, so a space or a
# trailing `(os error N)` cannot truncate it). Each must still pass Test-UatResiduePath.
function Get-UatResidueLines {
    param([string[]]$Output)
    $paths = New-Object System.Collections.Generic.List[string]
    foreach ($line in @($Output)) {
        foreach ($m in [regex]::Matches("$line", "residue_path='([^'\r\n]+)'")) { $paths.Add($m.Groups[1].Value) }
    }
    return , $paths.ToArray()
}

# The plan-87 R7-S fixture rules (iteration 3 W-D). Returns a NonoUat.ValidatedPath whose Reason
# names the refused rule:
#   - Root passes Resolve-UatBase, exists as a non-reparse directory, is a DIRECT child of the
#     long-form temp root, and its leaf is nono-r7-symlink-<alphanumerics>;
#   - neither Link nor Target holds `'`, `;`, backtick, `$`, CR or LF;
#   - both leaves match ^[A-Za-z0-9-]+\.jsonl$;
#   - both lie by component strictly under the root, resolved through Resolve-UatBase;
#   - the link path does NOT exist (not even as a dangling link);
#   - the target exists and is a regular, non-reparse file.
function Test-UatSymlinkFixture {
    param([string]$Root, [string]$Link, [string]$Target)
    foreach ($p in @($Root, $Link, $Target)) {
        if ([string]::IsNullOrEmpty($p)) { return (New-UatPathResult $false $null 'empty path') }
        if (Test-UatMetachar $p) { return (New-UatPathResult $false $null ('a quote, semicolon, backtick, dollar, CR or LF metacharacter is refused: {0}' -f $p)) }
    }
    $r = Resolve-UatBase $Root
    if (-not $r.Ok) { return (New-UatPathResult $false $null ("root: {0}" -f $r.Reason)) }
    $ra = Get-UatAttributes $r.Path
    if (($null -eq $ra) -or (($ra -band [System.IO.FileAttributes]::Directory) -eq 0) -or (($ra -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) {
        return (New-UatPathResult $false $null ("root {0} is not an existing non-reparse directory" -f $r.Path))
    }
    $tempRoot = Get-UatTempRoot
    $parent = Split-Path -Parent $r.Path
    if ((-not $tempRoot) -or (-not [string]::Equals($parent, $tempRoot, [StringComparison]::OrdinalIgnoreCase))) {
        return (New-UatPathResult $false $null ("root {0} is not a direct child of the temp root" -f $r.Path))
    }
    if ((Split-Path -Leaf $r.Path) -cnotmatch '^nono-r7-symlink-[A-Za-z0-9]{1,32}$') {
        return (New-UatPathResult $false $null ("root leaf {0} is not nono-r7-symlink-<rand>" -f (Split-Path -Leaf $r.Path)))
    }
    $resolved = @{}
    foreach ($pair in @(@('link', $Link), @('target', $Target))) {
        $leaf = Split-Path -Leaf $pair[1]
        if ($leaf -cnotmatch '^[A-Za-z0-9-]+\.jsonl$') { return (New-UatPathResult $false $null ("{0} leaf {1} does not match ^[A-Za-z0-9-]+\.jsonl$" -f $pair[0], $leaf)) }
        $x = Resolve-UatBase $pair[1]
        if (-not $x.Ok) { return (New-UatPathResult $false $null ("{0}: {1}" -f $pair[0], $x.Reason)) }
        $xp = Split-UatPath $x.Path
        $rp = Split-UatPath $r.Path
        if ((-not (Test-UatUnder $x.Path $r.Path)) -or ($xp.Count -le $rp.Count)) {
            return (New-UatPathResult $false $null ("{0} {1} is not under the root {2}" -f $pair[0], $x.Path, $r.Path))
        }
        $resolved[$pair[0]] = $x.Path
    }
    if ($null -ne (Get-UatAttributes $resolved['link'])) {
        return (New-UatPathResult $false $null ("the link path {0} already exists" -f $resolved['link']))
    }
    $ta = Get-UatAttributes $resolved['target']
    if ($null -eq $ta) { return (New-UatPathResult $false $null ("the target {0} does not exist" -f $resolved['target'])) }
    if (($ta -band [System.IO.FileAttributes]::Directory) -ne 0) { return (New-UatPathResult $false $null ("the target {0} is a directory" -f $resolved['target'])) }
    if (($ta -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { return (New-UatPathResult $false $null ("the target {0} is a reparse point" -f $resolved['target'])) }
    $o = New-UatPathResult $true $resolved['link'] ''
    $o | Add-Member -NotePropertyName Root -NotePropertyValue $r.Path
    $o | Add-Member -NotePropertyName Link -NotePropertyValue $resolved['link']
    $o | Add-Member -NotePropertyName Target -NotePropertyValue $resolved['target']
    return $o
}

# Single-quote a VALIDATED path for elevated text, `'` doubled. Refuses (throws) anything that is
# not an Ok NonoUat.ValidatedPath, or whose path still holds a metacharacter.
function Format-ElevatedLiteral {
    param($Validated, [string]$Property = 'Path')
    if (($null -eq $Validated) -or ($Validated.PSObject.TypeNames -notcontains 'NonoUat.ValidatedPath') -or (-not $Validated.Ok)) {
        throw 'Format-ElevatedLiteral: refusing a path that did not pass validation'
    }
    $p = [string]$Validated.$Property
    if ([string]::IsNullOrEmpty($p) -or (Test-UatMetachar $p)) {
        throw 'Format-ElevatedLiteral: refusing an empty path or one holding a metacharacter'
    }
    return ("'" + $p.Replace("'", "''") + "'")
}

# Plan 126.1-93 (primitive for R7-C-WR-01): ONE elevated command line that deletes a validated
# directory tree without ever traversing a link. Only an Ok NonoUat.ValidatedPath is accepted
# (the literal comes from Format-ElevatedLiteral). At PASTE time the line:
#   1. re-reads the object with Get-Item -LiteralPath -Force (the print-time validation is stale
#      by then);
#   2. refuses a top-level reparse point ('stop: <path> is a reparse point');
#   3. refuses a non-directory;
#   4. UNLINKS every nested reparse point first, with a walk that never descends into one (the
#      attributes of each entry are read with File.GetAttributes, which does not follow a link;
#      a reparse directory is removed with Directory.Delete(<link>, $false), which is
#      RemoveDirectory on the link itself; a reparse file with File.Delete). Each directory the
#      walk is about to enumerate, the root included, is re-checked and refused ('stop: <dir>
#      became a reparse point') if it is now a link, so a root swapped after step 2 is refused
#      before the walk could unlink anything inside the swapped-in target;
#   5. deletes with [System.IO.Directory]::Delete(<path>, $true);
#   6. throws when the path still exists afterwards.
# Why step 4 (plan 126.1-93 measurement, 2026-10-27, both shells): Directory.Delete(<path>, $true)
# never descends into a nested junction, but for a mount-point reparse tag it first calls
# DeleteVolumeMountPoint, which fails with ERROR_ACCESS_DENIED for a non-elevated caller; .NET
# then throws "Access to the path 'j' is denied." and leaves the tree behind. Unlinking first
# makes the line behave the same elevated or not. A link created after the walk is still never
# traversed by Directory.Delete (at worst the line throws and the path is reported as residue).
# Rows D1 and D1b prove it at depth 1 and depth 2 under Windows PowerShell 5.1 and pwsh.
# Why not Remove-Item -Recurse: Windows PowerShell 5.1's provider recurses INTO a directory
# junction and deletes the target's contents. Why not the cmd shell's rd /s /q: the path would be
# interpreted by cmd, whose metacharacters (&, |, %, ^, ") are not refused by Test-UatMetachar.
# No cmd invocation of any kind is emitted.
# Errors stay visible: the line has no try/catch and no SilentlyContinue, so a throw (a ReadOnly
# attribute, which Directory.Delete does not clear; a sharing violation; access denied) lands in
# the block transcript as an error record, and the next phase reports the path as residue.
# Residual window: between a directory's reparse check and its enumeration (or between the last
# check and Directory.Delete) a same-user process could swap it for a junction. A swapped ROOT
# is safe at the final step because Directory.Delete(<reparse root>, $true) removes the link
# itself and does not recurse through it (self-test row D2-nocheck records the observed
# behaviour on each shell). A directory swapped inside that per-directory window would have its
# swapped-in target's entries enumerated: the walk only UNLINKS reparse entries there (it deletes
# no regular file), which is the same per-directory path race .NET's own recursive delete has.
function Format-LinkSafeDelete {
    param($Validated)
    $lit = Format-ElevatedLiteral $Validated
    $parts = @(
        ('$p = ' + $lit),
        '$i = Get-Item -LiteralPath $p -Force -ErrorAction Stop',
        "if ((`$i.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { throw ('stop: ' + `$p + ' is a reparse point') }",
        "if (-not `$i.PSIsContainer) { throw ('stop: ' + `$p + ' is not a directory') }",
        '$uatS = New-Object System.Collections.Generic.Stack[string]',
        '$uatS.Push($p)',
        'while ($uatS.Count -gt 0) { $uatD = $uatS.Pop(); if (([System.IO.File]::GetAttributes($uatD) -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { throw (''stop: '' + $uatD + '' became a reparse point'') }; foreach ($uatE in [System.IO.Directory]::GetFileSystemEntries($uatD)) { $uatA = [System.IO.File]::GetAttributes($uatE); if (($uatA -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { if (($uatA -band [System.IO.FileAttributes]::Directory) -ne 0) { [System.IO.Directory]::Delete($uatE, $false) } else { [System.IO.File]::Delete($uatE) } } elseif (($uatA -band [System.IO.FileAttributes]::Directory) -ne 0) { $uatS.Push($uatE) } } }',
        '[System.IO.Directory]::Delete($p, $true)',
        "if (Test-Path -LiteralPath `$p) { throw ('stop: ' + `$p + ' still exists') }"
    )
    $line = $parts -join '; '
    if (($line -match '[\r\n]') -or $line.StartsWith('=====') -or $line.StartsWith('PASTE|') -or $line.StartsWith('HINT|')) {
        throw 'Format-LinkSafeDelete: the line would be refused by Write-ElevatedBlock'
    }
    return $line
}

# ---------------------------------------------------------------------------------------------
# Deep snapshot (R6-C-WR-04)
# ---------------------------------------------------------------------------------------------
# READ-only. One line per entry (the root is '.'), sorted ordinally:
#   entry|<rel>|attrs=<int>|len=<n or d>|mtime=<ticks>|links=<n>|sddl=<sha256 of O:G:D: + label>|
#         sacl=<sha256 or unreadable(privilege|denied)>|streams=<name:sha256;...>|reparse=<none or
#         tag:sha256-of-buffer:target>|missing=
#   unreadable|<rel>|...same fields, the unreadable ones as 'unreadable' or '?'...|missing=<parts>
#   unreadable|<dir rel>\*|enumerate=unreadable
# Head lines: root=<path>, root_sddl=<full SDDL or unreadable>. Streams come from
# GetFileInformationByHandleEx(FileStreamInfo) on a no-follow handle, which lists the unnamed
# stream and every ADS on files AND directories (PowerShell 5.1's Get-Item -Stream rejects
# directories, so the handle API is used for both rather than a `dir /r` parse). Hard-link count:
# GetFileInformationByHandle. Reparse: FSCTL_GET_REPARSE_POINT. A link is never descended into.
# A root that does not exist is 'absent'.
function Get-UatSnapshotLine {
    param([System.IO.FileSystemInfo]$Info, [string]$Rel)
    $missing = New-Object System.Collections.Generic.List[string]
    $attrs = '?'; $len = '?'; $mtime = '?'; $isDir = $false; $isLink = $false
    try {
        $Info.Refresh()
        $a = [int]$Info.Attributes
        if ($a -eq -1) { throw 'no attributes' }
        $attrs = $a
        $isDir = ($a -band [int][System.IO.FileAttributes]::Directory) -ne 0
        $isLink = ($a -band [int][System.IO.FileAttributes]::ReparsePoint) -ne 0
        $mtime = $Info.LastWriteTimeUtc.Ticks
        if ($isDir) { $len = 'd' } else { $len = $Info.Length }
    } catch {
        $missing.Add('meta')
    }
    $f = [NonoUat.Native]::Probe($Info.FullName, $isLink)
    foreach ($u in $f.Unreadable) { if (-not $missing.Contains($u)) { $missing.Add($u) } }
    $kind = 'entry'
    if ($missing.Count -gt 0) { $kind = 'unreadable' }
    $line = ('{0}|{1}|attrs={2}|len={3}|mtime={4}|links={5}|sddl={6}|sacl={7}|streams={8}|reparse={9}|missing={10}' -f $kind, $Rel, $attrs, $len, $mtime, $f.Links, $f.Sddl, $f.Sacl, $f.Streams, $f.Reparse, ($missing -join ','))
    return New-Object PSObject -Property @{ Line = $line; IsDir = $isDir; IsLink = $isLink }
}

function Get-SinkSnapshot {
    param([Parameter(Mandatory = $true)][string]$Path)
    $ra = Get-UatAttributes $Path
    if (($null -eq $ra) -or (($ra -band [System.IO.FileAttributes]::Directory) -eq 0)) { return 'absent' }
    $rootInfo = New-Object System.IO.DirectoryInfo($Path)
    $rootFull = $rootInfo.FullName.TrimEnd('\')
    $head = New-Object System.Collections.Generic.List[string]
    $body = New-Object System.Collections.Generic.List[string]
    $head.Add('root=' + $rootFull)
    $rootSddl = 'unreadable'
    try { $rootSddl = [NonoUat.Native]::GetSddl($rootFull) } catch { }
    $head.Add('root_sddl=' + $rootSddl)
    $rootLine = Get-UatSnapshotLine $rootInfo '.'
    $body.Add($rootLine.Line)
    $pending = New-Object System.Collections.Generic.Stack[System.IO.DirectoryInfo]
    if (-not $rootLine.IsLink) { $pending.Push($rootInfo) }
    while ($pending.Count -gt 0) {
        $dir = $pending.Pop()
        $dirRel = '.'
        if ($dir.FullName.TrimEnd('\').Length -gt $rootFull.Length) { $dirRel = $dir.FullName.Substring($rootFull.Length + 1) }
        try {
            $children = @($dir.GetFileSystemInfos())
        } catch {
            $body.Add(('unreadable|{0}\*|enumerate=unreadable|missing=enumerate' -f $dirRel))
            continue
        }
        foreach ($e in $children) {
            $rel = $e.FullName.Substring($rootFull.Length + 1)
            $l = Get-UatSnapshotLine $e $rel
            $body.Add($l.Line)
            if ($l.IsDir -and -not $l.IsLink) { $pending.Push([System.IO.DirectoryInfo]$e) }
        }
    }
    $body.Sort([StringComparer]::Ordinal)
    return ((@($head) + @($body)) -join "`n")
}

# rel -> @{ Kind; Fields (ordered name -> value) } for one snapshot.
function ConvertFrom-UatSnapshot {
    param([string]$Snapshot)
    $map = New-Object 'System.Collections.Generic.Dictionary[string,object]' ([StringComparer]::Ordinal)
    foreach ($line in ($Snapshot -split "`n")) {
        if (-not ($line.StartsWith('entry|') -or $line.StartsWith('unreadable|'))) { continue }
        $parts = $line.Split('|')
        $fields = @{}
        for ($i = 2; $i -lt $parts.Count; $i++) {
            $eq = $parts[$i].IndexOf('=')
            if ($eq -gt 0) { $fields[$parts[$i].Substring(0, $eq)] = $parts[$i].Substring($eq + 1) }
        }
        $map[$parts[1]] = @{ Kind = $parts[0]; Fields = $fields }
    }
    return $map
}

# The console form of a snapshot: its SHA-256, the entry count and the unreadable count.
function Get-SinkSnapshotSummary {
    param([string]$Snapshot)
    if ($Snapshot -eq 'absent') { return 'absent' }
    $lines = @($Snapshot -split "`n")
    $entries = @($lines | Where-Object { $_.StartsWith('entry|') -or $_.StartsWith('unreadable|') }).Count
    $unreadable = @($lines | Where-Object { $_.StartsWith('unreadable|') }).Count
    return ('sha256={0} entries={1} unreadable={2}' -f [NonoUat.Native]::Sha256Text($Snapshot), $entries, $unreadable)
}

# Plan 126.1-93 (primitive for R7-C-CR-01): a PINNED real-tree baseline, written once at prepare
# and checked at every later phase, so the compare spans the elevated blocks (a per-phase
# before/after pair taken after a block ran cannot see that block's change).
# %TEMP%\uat-126.1-<harness>-real-pinned.txt, UTF-8 without BOM. Sha256 is the hash of the
# TEXT ([NonoUat.Native]::Sha256Text), not of the file bytes, so encoding cannot drift.
function Get-UatPinnedSnapshotPath {
    param([string]$Harness)
    if ($Harness -cnotmatch '^[a-z0-9-]{1,40}$') { throw ("bad harness name {0}" -f $Harness) }
    $tempRoot = Get-UatTempRoot
    if ((-not $tempRoot) -or (Test-UatMetachar $tempRoot)) { throw 'the temp root cannot be validated' }
    return (Join-Path $tempRoot ('uat-126.1-{0}-real-pinned.txt' -f $Harness))
}

function Save-UatPinnedSnapshot {
    param([Parameter(Mandatory = $true)][string]$Harness, [Parameter(Mandatory = $true)][AllowEmptyString()][string]$Snapshot)
    $path = Get-UatPinnedSnapshotPath $Harness
    [System.IO.File]::WriteAllText($path, $Snapshot, (New-Object System.Text.UTF8Encoding($false)))
    return @{ Path = $path; Sha256 = [NonoUat.Native]::Sha256Text($Snapshot) }
}

# Ok + Snapshot only when the file exists and the SHA-256 of its text equals ExpectedSha256.
function Read-UatPinnedSnapshot {
    param([Parameter(Mandatory = $true)][string]$Harness, [string]$ExpectedSha256)
    $fail = { param($p, $why) New-Object PSObject -Property @{ Ok = $false; Snapshot = $null; Path = $p; Reason = $why } }
    if ($Harness -cnotmatch '^[a-z0-9-]{1,40}$') { return (& $fail $null ("bad harness name {0}" -f $Harness)) }
    if ($ExpectedSha256 -cnotmatch '^[0-9a-f]{64}$') { return (& $fail $null 'the expected SHA-256 is not 64 lowercase hex digits') }
    $path = Get-UatPinnedSnapshotPath $Harness
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { return (& $fail $path ("missing: {0}" -f $path)) }
    try {
        $text = [System.IO.File]::ReadAllText($path, (New-Object System.Text.UTF8Encoding($false)))
    } catch {
        return (& $fail $path ("unreadable: {0}: {1}" -f $path, $_.Exception.Message))
    }
    $actual = [NonoUat.Native]::Sha256Text($text)
    if ($actual -cne $ExpectedSha256) { return (& $fail $path ("hash mismatch: {0} is {1}, expected {2}" -f $path, $actual, $ExpectedSha256)) }
    return (New-Object PSObject -Property @{ Ok = $true; Snapshot = $text; Path = $path; Reason = '' })
}

# Compare two snapshots of one root. Returns Verdict (PASS/FAIL/WARN), Text (names exactly what
# was compared), Diff (rel -> differing field names), UnreadableSetChanged, UnreadableCount.
#   PASS: both present, byte-equal, the root's own descriptor readable.
#   WARN: both absent (nothing was compared).
#   FAIL: anything else; in particular when the SET of unreadable entries changes (an entry
#         became, or stopped being, unreadable) or a listed entry's readable fields changed.
function Compare-SinkSnapshot {
    param([string]$Before, [string]$After, [string]$Label)
    $diff = @{}
    $setChanged = $false
    $unreadableCount = 0
    $saclNote = ''
    if (($Before -eq 'absent') -and ($After -eq 'absent')) {
        return (New-Object PSObject -Property @{ Verdict = 'WARN'; Text = ("{0}: absent before and after; nothing compared" -f $Label); Diff = $diff; UnreadableSetChanged = $false; UnreadableCount = 0 })
    }
    if (($Before -eq 'absent') -or ($After -eq 'absent')) {
        return (New-Object PSObject -Property @{ Verdict = 'FAIL'; Text = ("{0}: present on one side only (before {1}, after {2})" -f $Label, (Get-SinkSnapshotSummary $Before), (Get-SinkSnapshotSummary $After)); Diff = $diff; UnreadableSetChanged = $true; UnreadableCount = 0 })
    }
    $b = ConvertFrom-UatSnapshot $Before
    $a = ConvertFrom-UatSnapshot $After
    $rels = New-Object 'System.Collections.Generic.SortedSet[string]' ([StringComparer]::Ordinal)
    foreach ($k in $b.Keys) { [void]$rels.Add($k) }
    foreach ($k in $a.Keys) { [void]$rels.Add($k) }
    $saclUnreadable = 0
    foreach ($rel in $rels) {
        $x = $null; $y = $null
        [void]$b.TryGetValue($rel, [ref]$x)
        [void]$a.TryGetValue($rel, [ref]$y)
        if ($x -and ($x.Kind -eq 'unreadable')) { $unreadableCount++ }
        if ($x -and ("$($x.Fields['sacl'])".StartsWith('unreadable'))) { $saclUnreadable++ }
        if ((-not $x) -or (-not $y)) {
            $diff[$rel] = @('presence')
            if ((($x) -and ($x.Kind -eq 'unreadable')) -or (($y) -and ($y.Kind -eq 'unreadable'))) { $setChanged = $true }
            continue
        }
        $fields = New-Object System.Collections.Generic.List[string]
        if ($x.Kind -ne $y.Kind) { $fields.Add('readability'); $setChanged = $true }
        $names = New-Object 'System.Collections.Generic.SortedSet[string]' ([StringComparer]::Ordinal)
        foreach ($k in $x.Fields.Keys) { [void]$names.Add($k) }
        foreach ($k in $y.Fields.Keys) { [void]$names.Add($k) }
        foreach ($n in $names) {
            if (-not [string]::Equals([string]$x.Fields[$n], [string]$y.Fields[$n], [StringComparison]::Ordinal)) { $fields.Add($n) }
        }
        if ($fields.Count -gt 0) { $diff[$rel] = $fields.ToArray() }
    }
    $headEqual = ((@($Before -split "`n") | Select-Object -First 2) -join "`n") -eq ((@($After -split "`n") | Select-Object -First 2) -join "`n")
    $rootReadable = $Before.Contains("`nroot_sddl=O:")
    $sum = "before {0}, after {1}" -f (Get-SinkSnapshotSummary $Before), (Get-SinkSnapshotSummary $After)
    if ($saclUnreadable -gt 0) { $saclNote = ("; SACL unreadable(privilege) on {0} entries, recorded as such" -f $saclUnreadable) }
    $what = "per entry: path, attributes, length, LastWriteTimeUtc, hard-link count, owner+group+DACL+label SDDL, SACL where readable, every data stream's name and SHA-256 (unnamed and alternate, files and directories), reparse tag+buffer+target"
    $unr = ("; {0} unreadable entries compared by path, size, LastWriteTimeUtc and their other readable fields only (and the unreadable set itself)" -f $unreadableCount)
    if (($Before -ceq $After) -and $rootReadable) {
        return (New-Object PSObject -Property @{ Verdict = 'PASS'; Text = ("{0}: equal, read-only, {1}{2}{3}; {4}" -f $Label, $what, $saclNote, $unr, $sum); Diff = $diff; UnreadableSetChanged = $false; UnreadableCount = $unreadableCount })
    }
    $why = New-Object System.Collections.Generic.List[string]
    if (-not $rootReadable) { $why.Add("the root's own descriptor is unreadable (the comparison would be vacuous)") }
    if (-not $headEqual) { $why.Add('the root line or root SDDL changed') }
    if ($setChanged) { $why.Add('the unreadable set changed') }
    $shown = 0
    foreach ($k in ($diff.Keys | Sort-Object)) {
        if ($shown -ge 8) { $why.Add('...'); break }
        $why.Add(("{0}: {1}" -f $k, ($diff[$k] -join ',')))
        $shown++
    }
    return (New-Object PSObject -Property @{ Verdict = 'FAIL'; Text = ("{0}: DIFFERENT ({1}); {2}" -f $Label, ($why -join '; '), $sum); Diff = $diff; UnreadableSetChanged = $setChanged; UnreadableCount = $unreadableCount })
}

# ---------------------------------------------------------------------------------------------
# Deferred elevated-block writer (R6-C-IN-08 and the fifth-run transcript lesson)
# ---------------------------------------------------------------------------------------------
$script:UatBlocks = New-Object System.Collections.Generic.List[object]
$script:UatBlockHarness = $null
$script:UatBlockSilent = $false
$script:UatBlockNonce = $null

# The `<edition> <major>.<minor>` shells the plan-93 self-test exercised the link-safe delete
# rows D1, D1b, D2 and D2-nocheck under, with every row passing (plan-93 measurement,
# 2026-10-27: Windows PowerShell 5.1.26100.9711 Desktop, full self-test; pwsh 7.6.7 Core,
# -Only D). A transcript from any other shell is refused by Test-UatShellExercised (plan 96).
$script:UatExercisedShells = @('Desktop 5.1', 'Core 7.6')

# True when the transcript's shell stamp (Edition plus a version string such as 5.1.26100.9711)
# names a shell in $script:UatExercisedShells, compared on edition and major.minor.
function Test-UatShellExercised {
    param([string]$Edition, [string]$Version)
    if ([string]::IsNullOrEmpty($Edition) -or [string]::IsNullOrEmpty($Version)) { return $false }
    if ($Version -notmatch '^([0-9]+)\.([0-9]+)') { return $false }
    $key = '{0} {1}.{2}' -f $Edition, $Matches[1], $Matches[2]
    foreach ($s in $script:UatExercisedShells) {
        if ([string]::Equals($s, $key, [StringComparison]::Ordinal)) { return $true }
    }
    return $false
}

# A fresh per-run nonce (32 lowercase hex digits).
function New-UatNonce {
    return [guid]::NewGuid().ToString('N')
}

function Initialize-UatBlocks {
    param([Parameter(Mandatory = $true)][string]$Harness, [switch]$Silent, [string]$Nonce)
    if ($Harness -cnotmatch '^[a-z0-9-]{1,40}$') { throw ("Initialize-UatBlocks: bad harness name {0}" -f $Harness) }
    if ($PSBoundParameters.ContainsKey('Nonce') -and ($Nonce -cnotmatch '^[0-9a-f]{32}$')) { throw 'Initialize-UatBlocks: the nonce must be 32 lowercase hex digits' }
    $script:UatBlockHarness = $Harness
    $script:UatBlockSilent = [bool]$Silent
    $script:UatBlockNonce = $null
    if ($PSBoundParameters.ContainsKey('Nonce')) { $script:UatBlockNonce = $Nonce }
    $script:UatBlocks = New-Object System.Collections.Generic.List[object]
    $script:UatAnyCheckFailed = $false
}

# Plan 126.1-93 (R7-C-IN-02): delete this harness's block files, block transcripts and pinned
# snapshot from %TEMP% (files only, each by literal path) so nothing from an earlier run can
# satisfy a row. Returns the deleted file names.
function Clear-UatBlockArtifacts {
    param([Parameter(Mandatory = $true)][string]$Harness)
    if ($Harness -cnotmatch '^[a-z0-9-]{1,40}$') { throw ("Clear-UatBlockArtifacts: bad harness name {0}" -f $Harness) }
    $tempRoot = Get-UatTempRoot
    if (-not $tempRoot) { throw 'the temp root cannot be validated' }
    $h = [regex]::Escape($Harness)
    $re = '^uat-126\.1-{0}-(block-[A-Z0-9]+(-[A-Z0-9]+)*\.(ps1|transcript\.txt)|real-pinned\.txt)$' -f $h
    $deleted = New-Object System.Collections.Generic.List[string]
    foreach ($f in @(Get-ChildItem -LiteralPath $tempRoot -Filter ('uat-126.1-{0}-*' -f $Harness) -File -Force)) {
        if ($f.Name -cnotmatch $re) { continue }
        if (($f.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) { continue }
        Remove-Item -LiteralPath $f.FullName -Force
        $deleted.Add($f.Name)
    }
    return , $deleted.ToArray()
}

# %TEMP% (long form, validated) and the file names one block uses.
function Get-UatBlockPaths {
    param([string]$Id)
    $tempRoot = Get-UatTempRoot
    if ((-not $tempRoot) -or (Test-UatMetachar $tempRoot)) { throw 'the temp root cannot be validated' }
    $stem = 'uat-126.1-{0}-block-{1}' -f $script:UatBlockHarness, $Id
    return @{ Block = (Join-Path $tempRoot ($stem + '.ps1')); Transcript = (Join-Path $tempRoot ($stem + '.transcript.txt')) }
}

# Print one named elevated block (BEGIN/END markers) and buffer it; no file is written here.
# Refuses (returns $false, prints nothing) once any check has failed, for an empty block, for a
# command line that could read as a marker, and for any CR or LF in a command. The block starts
# with Start-Transcript to a validated %TEMP% path and ends with Stop-Transcript.
function Write-ElevatedBlock {
    param([string]$Id, [string]$Purpose, [string[]]$Commands)
    if (-not $script:UatBlockHarness) { return $false }
    if ($script:UatAnyCheckFailed) { return $false }
    if ($Id -cnotmatch '^[A-Z0-9]+(-[A-Z0-9]+)*$') { return $false }
    if ($Purpose -match '[\r\n]') { return $false }
    $cmds = @($Commands)
    if ($cmds.Count -eq 0) { return $false }
    foreach ($c in $cmds) {
        if (($null -eq $c) -or ($c.Trim() -eq '') -or $c.StartsWith('=====') -or $c.StartsWith('PASTE|') -or $c.StartsWith('HINT|') -or ($c -match '[\r\n]')) { return $false }
    }
    $paths = Get-UatBlockPaths $Id
    $transcript = "Start-Transcript -LiteralPath '{0}' -Force" -f $paths.Transcript
    # Plan 126.1-93: the per-run nonce line (R7-C-IN-02) right after Start-Transcript, then the
    # shell stamp, so Read-BlockTranscript can bind the transcript to this run and this shell.
    $stamp = New-Object System.Collections.Generic.List[string]
    if ($script:UatBlockNonce) { $stamp.Add(("Write-Output 'uat_nonce={0}'" -f $script:UatBlockNonce)) }
    $stamp.Add("Write-Output ('ps_version=' + `$PSVersionTable.PSVersion + ' edition=' + `$PSVersionTable.PSEdition)")
    $full = @($transcript) + @($stamp) + $cmds + @('Stop-Transcript')
    $script:UatBlocks.Add((New-Object PSObject -Property @{ Id = $Id; Purpose = $Purpose; Commands = $full; File = $paths.Block }))
    if (-not $script:UatBlockSilent) {
        Write-Host ''
        Write-Host ("===== BEGIN ELEVATED BLOCK {0}: {1} =====" -f $Id, $Purpose)
        $full | ForEach-Object { Write-Host $_ }
        Write-Host ("===== END ELEVATED BLOCK {0} =====" -f $Id)
        Write-Host ''
    }
    return $true
}

# Write the buffered blocks to %TEMP%\uat-126.1-<harness>-block-<id>.ps1 ONLY when the phase
# passed (and no check failed); otherwise delete those files so no stale block from this run's
# ids can be pasted later. Returns the list of files written.
function Complete-ElevatedBlocks {
    param([bool]$Passed)
    $written = New-Object System.Collections.Generic.List[string]
    if (-not $script:UatBlockHarness) { return , $written.ToArray() }
    $ok = $Passed -and (-not $script:UatAnyCheckFailed)
    foreach ($b in $script:UatBlocks) {
        if ($ok) {
            [System.IO.File]::WriteAllText($b.File, (($b.Commands -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))
            $written.Add($b.File)
            if (-not $script:UatBlockSilent) { Write-Host ("(block {0} saved as {1})" -f $b.Id, $b.File) }
        } elseif (Test-Path -LiteralPath $b.File) {
            Remove-Item -LiteralPath $b.File -Force
        }
    }
    if (-not $ok) {
        # Also delete the files of any id this harness may have saved on an earlier run whose
        # block this failed run never reached.
        $tempRoot = Get-UatTempRoot
        if ($tempRoot) {
            Get-ChildItem -LiteralPath $tempRoot -Filter ('uat-126.1-{0}-block-*.ps1' -f $script:UatBlockHarness) -File -ErrorAction SilentlyContinue | ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force }
        }
        if (-not $script:UatBlockSilent) { Write-Host 'No block file written: this phase did not pass.' }
    }
    $script:UatBlocks = New-Object System.Collections.Generic.List[object]
    return , $written.ToArray()
}

# The transcript an earlier elevated block wrote: Exists, Path, Text, HasError (an error record
# or a refusal text in it), HasNonce, PsVersion and Edition (the shell stamp; $null when absent).
# With -Nonce (32 lowercase hex), HasNonce is true only when the transcript holds the exact line
# uat_nonce=<nonce>; a transcript without it (or with an older run's nonce) sets HasError.
function Read-BlockTranscript {
    param([Parameter(Mandatory = $true)][string]$Harness, [Parameter(Mandatory = $true)][string]$Id, [string]$Nonce)
    if (($Harness -cnotmatch '^[a-z0-9-]{1,40}$') -or ($Id -cnotmatch '^[A-Z0-9]+(-[A-Z0-9]+)*$')) { throw 'Read-BlockTranscript: bad harness or id' }
    $wantNonce = $PSBoundParameters.ContainsKey('Nonce')
    if ($wantNonce -and ($Nonce -cnotmatch '^[0-9a-f]{32}$')) { throw 'Read-BlockTranscript: the nonce must be 32 lowercase hex digits' }
    $tempRoot = Get-UatTempRoot
    $path = Join-Path $tempRoot ('uat-126.1-{0}-block-{1}.transcript.txt' -f $Harness, $Id)
    if (-not (Test-Path -LiteralPath $path)) {
        return (New-Object PSObject -Property @{ Exists = $false; Path = $path; Text = ''; HasError = $true; HasNonce = $false; PsVersion = $null; Edition = $null })
    }
    $text = [System.IO.File]::ReadAllText($path)
    $hasError = [bool]($text -match '(FullyQualifiedErrorId|CategoryInfo|Exception|is not recognized|Access is denied|TerminatingError)')
    $hasNonce = $false
    if ($wantNonce) {
        $hasNonce = [bool]($text -cmatch ('(?m)^uat_nonce={0}\r?$' -f $Nonce))
        if (-not $hasNonce) { $hasError = $true }
    }
    $psVersion = $null
    $edition = $null
    $m = [regex]::Match($text, '(?m)^ps_version=([0-9][0-9.]*) edition=([A-Za-z]+)\r?$')
    if ($m.Success) { $psVersion = $m.Groups[1].Value; $edition = $m.Groups[2].Value }
    return (New-Object PSObject -Property @{ Exists = $true; Path = $path; Text = $text; HasError = $hasError; HasNonce = $hasNonce; PsVersion = $psVersion; Edition = $edition })
}
