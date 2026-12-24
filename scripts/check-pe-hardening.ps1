#requires -Version 7
<#
.SYNOPSIS
  Reports the PE mitigation flags (ASLR, high-entropy ASLR, DEP/NX, Control Flow Guard, CET shadow-stack compatibility)
  of every .exe/.dll in a directory. Exit 1 if any binary lacks ASLR or NX.
#>
param([string]$Path = (Join-Path $PSScriptRoot '../dist/portable'), [switch]$Json)
$ErrorActionPreference = 'Stop'

function Get-PeFlags([string]$file) {
    $b = [IO.File]::ReadAllBytes($file)
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    if ([BitConverter]::ToUInt32($b, $pe) -ne 0x4550) { throw "$file is not a PE file" }
    $machine = [BitConverter]::ToUInt16($b, $pe + 4)
    $opt = $pe + 24
    $magic = [BitConverter]::ToUInt16($b, $opt)
    $dllChar = [BitConverter]::ToUInt16($b, $opt + 70)
    # Data directories start at 96 (PE32) / 112 (PE32+); index 10 = load config.
    $dd = $opt + $(if ($magic -eq 0x20B) { 112 } else { 96 })
    $lcSize = [BitConverter]::ToUInt32($b, $dd + 10 * 8 + 4)
    # Extended DLL characteristics (CET compat, bit 0x1) live in the debug directory, entry type 20.
    $cet = $false
    $sections = $opt + [BitConverter]::ToUInt16($b, $pe + 20)
    $nsec = [BitConverter]::ToUInt16($b, $pe + 6)
    $dbgRva = [BitConverter]::ToUInt32($b, $dd + 6 * 8); $dbgSize = [BitConverter]::ToUInt32($b, $dd + 6 * 8 + 4)
    for ($i = 0; $i -lt $nsec -and $dbgSize -gt 0; $i++) {
        $s = $sections + 40 * $i
        $va = [BitConverter]::ToUInt32($b, $s + 12); $vs = [BitConverter]::ToUInt32($b, $s + 8); $raw = [BitConverter]::ToUInt32($b, $s + 20)
        if ($dbgRva -ge $va -and $dbgRva -lt $va + $vs) {
            $off = $raw + ($dbgRva - $va)
            for ($e = 0; $e -lt $dbgSize / 28; $e++) {
                $ent = $off + 28 * $e
                if ([BitConverter]::ToUInt32($b, $ent + 12) -eq 20) {
                    $cet = [bool]($b[[BitConverter]::ToUInt32($b, $ent + 24)] -band 1)
                }
            }
        }
    }
    [pscustomobject]@{
        File              = Split-Path $file -Leaf
        Arch              = $(switch ($machine) { 0x8664 { 'x64' } 0x14C { 'x86' } default { '0x{0:X}' -f $machine } })
        DynamicBase       = [bool]($dllChar -band 0x40)
        HighEntropyVA     = [bool]($dllChar -band 0x20)
        NxCompat          = [bool]($dllChar -band 0x100)
        ControlFlowGuard  = [bool]($dllChar -band 0x4000)
        CetCompat         = $cet
        HasLoadConfig     = $lcSize -gt 0
    }
}

$rows = Get-ChildItem $Path -Recurse -Include *.exe, *.dll | Sort-Object Name | ForEach-Object { Get-PeFlags $_.FullName }
if ($Json) { $rows | ConvertTo-Json } else { $rows | Format-Table -AutoSize | Out-String | Write-Host }
if ($rows | Where-Object { -not $_.DynamicBase -or -not $_.NxCompat }) { exit 1 }
