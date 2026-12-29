<#
.SYNOPSIS
  Writes the title and "What's new" notes for a KeyMate build release.

.DESCRIPTION
  Lists the commits between the previous build-N tag and -Ref (default HEAD), then adds the matching
  CHANGELOG.md section: [Unreleased] if it has entries, otherwise the section for the workspace version.
  Used by .github/workflows/release.yml and by hand to retitle older releases.

.EXAMPLE
  pwsh scripts/release-notes.ps1 -Build 21 -NotesFile notes.md -TitleFile title.txt
  pwsh scripts/release-notes.ps1 -Build 14 -Ref build-14 -NotesFile n.md   # an older build
#>
param(
  [Parameter(Mandatory)][int]$Build,
  [string]$Ref = 'HEAD',
  [string]$PreviousTag,
  [string]$NotesFile,
  [string]$TitleFile,
  [switch]$NoChangelog
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
  # Version of the source being released: Cargo.toml at -Ref; the C# builds before the Rust rewrite were 0.2.0.
  $cargo = git show "${Ref}:Cargo.toml" 2>$null
  $version = if ($LASTEXITCODE -eq 0 -and ($cargo -join "`n") -match '(?m)^version\s*=\s*"([^"]+)"') { $Matches[1] } else { '0.2.0' }
  $sha = (git rev-parse --short $Ref).Trim()
  $refFull = (git rev-parse $Ref).Trim()

  # Earlier build tags, newest first. A tag on the same commit means CI re-ran it ($sameAs);
  # the previous release is the newest earlier tag on a different ancestor commit.
  $tags = @(git tag --list 'build-*' | ForEach-Object { [pscustomobject]@{ Tag = $_; N = [int]($_ -replace '^build-', '') } } |
    Where-Object { $_.N -lt $Build } | Sort-Object N -Descending)
  $sameAs = $null
  foreach ($t in $tags) {
    $tc = (git rev-list -n 1 $t.Tag).Trim()
    if ($tc -eq $refFull) { if (-not $sameAs) { $sameAs = $t.Tag }; continue }
    if ($PreviousTag) { break }
    git merge-base --is-ancestor $tc $Ref 2>$null
    if ($LASTEXITCODE -eq 0) { $PreviousTag = $t.Tag; break }
  }
  $range = if ($PreviousTag) { "$PreviousTag..$Ref" } else { $Ref }
  $noise = '^(cargo fmt|Merge |Remove stray|Track PROGRESS|Stop tracking|Ignore local)'
  $commits = @(git log --no-merges --format='%h%x09%s' $range | ForEach-Object {
      $h, $s = $_ -split "`t", 2; [pscustomobject]@{ Hash = $h; Subject = $s } } |
    Where-Object { $_.Subject -notmatch $noise })

  # Headline: the newest meaningful subject, cut at a word boundary.
  # Prefer a feature commit over bookkeeping (docs/PARITY/PROGRESS/CI/tests/results).
  $bookkeeping = '^(PARITY|PROGRESS|docs?|CI|Tests?|README|CHANGELOG|Stress results|e2e compat)\b'
  # A version commit ("KeyMate 0.3.0: ...") names the build best; then the newest feature commit.
  $lead = $commits | Where-Object { $_.Subject -match '^KeyMate \d+\.\d+' } | Select-Object -First 1
  if (-not $lead) { $lead = $commits | Where-Object { $_.Subject -notmatch $bookkeeping } | Select-Object -First 1 }
  if (-not $lead -and $commits.Count) { $lead = $commits[0] }
  $headline = if ($lead) { $lead.Subject } else { 'Rebuild of the previous commit' }
  # "ipc: fix X" -> "fix X"; "Remote participants: encrypted ..." -> "Remote participants".
  $headline = $headline -replace '^KeyMate \d+\.\d+(\.\d+)?:\s*', ''
  if ($headline -match '^(?<pre>[^:]{1,12}):\s*(?<rest>.+)$') { $headline = $Matches.rest }
  $headline = ($headline -split '[:;(]')[0].Trim()
  if ($headline.Length) { $headline = $headline.Substring(0, 1).ToUpper() + $headline.Substring(1) }
  if ($headline.Length -gt 64) { $headline = $headline.Substring(0, 64); $headline = $headline.Substring(0, $headline.LastIndexOf(' ')) + '…' }
  $title = "KeyMate $version build $Build — $headline"

  $sb = [System.Text.StringBuilder]::new()
  [void]$sb.AppendLine("## What's new in build $Build")
  [void]$sb.AppendLine()
  if ($sameAs) {
    [void]$sb.AppendLine("Same source as **$sameAs** (CI ran again on commit $sha), so the changes are the same:")
    [void]$sb.AppendLine()
  }
  if ($commits.Count) {
    foreach ($c in $commits) { [void]$sb.AppendLine("- $($c.Subject) ($($c.Hash))") }
  } else {
    [void]$sb.AppendLine("- No code changes since $PreviousTag; this build re-packages commit $sha.")
  }
  [void]$sb.AppendLine()
  if ($PreviousTag) { [void]$sb.AppendLine("Changes since **$PreviousTag**. Full diff: https://github.com/abdelkareemm/KeyMate/compare/$PreviousTag...$sha") }
  else { [void]$sb.AppendLine("First published build.") }

  if (-not $NoChangelog -and (Test-Path CHANGELOG.md)) {
    $text = Get-Content CHANGELOG.md -Raw
    $sections = [regex]::Matches($text, '(?ms)^## \[(?<name>[^\]]+)\][^\n]*\n(?<body>.*?)(?=^## \[|^\[[^\]]+\]:|\z)')
    $pick = $null
    foreach ($s in $sections) {
      if ($s.Groups['name'].Value -eq 'Unreleased' -and $s.Groups['body'].Value.Trim()) { $pick = $s; break }
    }
    if (-not $pick) { $pick = $sections | Where-Object { $_.Groups['name'].Value -eq $version } | Select-Object -First 1 }
    if ($pick) {
      $label = if ($pick.Groups['name'].Value -eq 'Unreleased') { "Not yet in a numbered version" } else { "KeyMate $version" }
      [void]$sb.AppendLine()
      [void]$sb.AppendLine("## $label (from CHANGELOG.md)")
      [void]$sb.AppendLine()
      [void]$sb.AppendLine(($pick.Groups['body'].Value.Trim() -replace '(?m)^### ', '#### '))
    }
  }

  [void]$sb.AppendLine()
  [void]$sb.AppendLine('## Downloads')
  [void]$sb.AppendLine()
  [void]$sb.AppendLine('- `KeyMate-Setup-x64.msi`: per-user installer, no admin rights needed. It adds **KeyMate** and **Restore normal input** to the Start menu.')
  [void]$sb.AppendLine('- `KeyMate-Portable-x64.zip`: unzip it and run `KeyMate.exe`.')
  [void]$sb.AppendLine('- `KeyMate-macOS-universal.dmg`: macOS 11 or later, Apple silicon and Intel. Drag **KeyMate** to Applications (Remote Desktop is a page inside it).')
  [void]$sb.AppendLine('- `KeyMate-macOS-universal.zip`: the same two apps as a zip.')
  [void]$sb.AppendLine('- `SHA256SUMS.txt`: checksums for every file.')
  [void]$sb.AppendLine()
  [void]$sb.AppendLine('The macOS apps are ad-hoc signed and **not notarized**. The first time, right-click the app and choose **Open**, or run `xattr -dr com.apple.quarantine /Applications/KeyMate.app`. Then allow KeyMate in System Settings, under Privacy & Security, for Accessibility and Input Monitoring (and Screen Recording if people join this Mac remotely). On a Mac, Ctrl+Option+F11 restores normal input.')
  [void]$sb.AppendLine()
  [void]$sb.AppendLine("Built automatically from commit $sha. The build is unsigned, so SmartScreen may warn. CI runs every automated test, but behaviour with physical multi-device hardware is not verified by CI (see docs/hardware-verification.md). Ctrl+Alt+F11 always restores normal input.")

  $notes = $sb.ToString()
  if ($NotesFile) { [System.IO.File]::WriteAllText([System.IO.Path]::Combine((Get-Location).Path, $NotesFile), $notes, [System.Text.UTF8Encoding]::new($false)) } else { $notes }
  if ($TitleFile) { [System.IO.File]::WriteAllText([System.IO.Path]::Combine((Get-Location).Path, $TitleFile), $title, [System.Text.UTF8Encoding]::new($false)) } else { Write-Host "TITLE: $title" }
} finally { Pop-Location }
