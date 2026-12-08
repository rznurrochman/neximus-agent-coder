# Neximus Agent Coder prompt: colourful powerline segments in the style of Oh My Posh, with nothing to install.
# Dot-sourced into agent shells when Settings > Terminal > Prompt is "Neximus". Works in PowerShell 5.1 and 7.
# Segments: agent name > folder > git branch > last command duration > exit code, then a chevron on the next line.
# This file is kept ASCII-only so Windows PowerShell 5.1 reads it correctly without a BOM.

function global:NeximusAnsi([string]$hex, [int]$layer) {
  $n = [Convert]::ToInt32($hex.TrimStart('#'), 16)
  '{0}[{1};2;{2};{3};{4}m' -f [char]27, $layer, (($n -shr 16) -band 255), (($n -shr 8) -band 255), ($n -band 255)
}

# Dark text on light backgrounds, light text on dark ones.
function global:NeximusTextColor([string]$hex) {
  $n = [Convert]::ToInt32($hex.TrimStart('#'), 16)
  $luma = 0.299 * (($n -shr 16) -band 255) + 0.587 * (($n -shr 8) -band 255) + 0.114 * ($n -band 255)
  if ($luma -gt 150) { '#16181f' } else { '#f8fafc' }
}

# Reads .git/HEAD walking up from the current folder; no git.exe call, so the prompt stays fast.
function global:NeximusGitBranch {
  $location = Get-Location
  if ($location.Provider.Name -ne 'FileSystem') { return $null }
  $dir = $location.ProviderPath
  while ($dir) {
    $head = Join-Path $dir '.git\HEAD'
    if (Test-Path -LiteralPath $head -PathType Leaf) {
      $ref = Get-Content -LiteralPath $head -TotalCount 1
      if ($ref -match '^ref: refs/heads/(.+)$') { return $Matches[1] }
      return $ref.Substring(0, [Math]::Min(7, $ref.Length))
    }
    $parent = Split-Path -Parent $dir
    if (-not $parent -or $parent -eq $dir) { break }
    $dir = $parent
  }
  return $null
}

function global:prompt {
  $ok = $?
  $exitCode = $global:LASTEXITCODE
  $esc = [char]27
  $reset = "$esc[0m"
  $arrow = [string][char]0xE0B0

  $segments = New-Object System.Collections.ArrayList
  $agentColor = if ($env:NEXIMUS_AGENT_COLOR) { $env:NEXIMUS_AGENT_COLOR } else { '#d97757' }
  if ($env:NEXIMUS_AGENT_NAME) { [void]$segments.Add(@($agentColor, " $([char]0x25C6) $env:NEXIMUS_AGENT_NAME ")) }

  $path = (Get-Location).Path
  if ($HOME -and $path.StartsWith($HOME, [StringComparison]::OrdinalIgnoreCase)) { $path = '~' + $path.Substring($HOME.Length) }
  $parts = @($path -split '[\\/]' | Where-Object { $_ })
  if ($parts.Count -gt 4) { $path = (@($parts[0], [string][char]0x2026) + $parts[-3..-1]) -join '\' }
  [void]$segments.Add(@('#3b82f6', " $path "))

  $branch = NeximusGitBranch
  if ($branch) { [void]$segments.Add(@('#facc15', " $([char]0xE0A0) $branch ")) }

  $last = Get-History -Count 1
  if ($last -and $last.Id -ne $global:NeximusLastHistoryId) {
    $global:NeximusLastHistoryId = $last.Id
    $seconds = ($last.EndExecutionTime - $last.StartExecutionTime).TotalSeconds
    if ($seconds -ge 1) { [void]$segments.Add(@('#64748b', (' {0:0.0}s ' -f $seconds))) }
  }
  if (-not $ok) {
    $label = if ($exitCode) { " $([char]0x2718) $exitCode " } else { " $([char]0x2718) " }
    [void]$segments.Add(@('#ef4444', $label))
  }

  $out = ''
  for ($i = 0; $i -lt $segments.Count; $i++) {
    $bg = $segments[$i][0]
    $out += (NeximusAnsi $bg 48) + (NeximusAnsi (NeximusTextColor $bg) 38) + $segments[$i][1]
    if ($i + 1 -lt $segments.Count) {
      $out += (NeximusAnsi $segments[$i + 1][0] 48) + (NeximusAnsi $bg 38) + $arrow
    } else {
      $out += $reset + (NeximusAnsi $bg 38) + $arrow + $reset
    }
  }
  $chevron = if ($ok) { '#4ade80' } else { '#ef4444' }
  $global:LASTEXITCODE = $exitCode
  "$out`n$(NeximusAnsi $chevron 38)$([char]0x276F)$reset "
}
