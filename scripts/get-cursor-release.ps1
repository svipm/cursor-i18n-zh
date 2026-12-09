param(
  [string]$OutputPath = 'build/cursor-release.json',
  [string]$BaselinePath = 'compat/cursor-stable.json',
  [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Channel = 'stable'
$Platform = 'win32-x64-user'
$Repository = if ($env:GITHUB_REPOSITORY -match '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$') {
  $env:GITHUB_REPOSITORY
} else {
  'svipm/cursor-i18n-zh'
}
$ApiUrl = "https://cursor.com/api/download?platform=$Platform&releaseTrack=$Channel"

function Resolve-RepoPath([string]$Value) {
  if ([IO.Path]::IsPathRooted($Value)) { return $Value }
  return Join-Path $Root $Value
}

$OutputFile = Resolve-RepoPath $OutputPath
$BaselineFile = Resolve-RepoPath $BaselinePath
$response = Invoke-RestMethod -Uri $ApiUrl -Method Get
$version = [string]$response.version
$commit = [string]$response.commitSha
$downloadUrl = [string]$response.downloadUrl

if ($version -notmatch '^(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)$') {
  throw "Cursor API returned an invalid version: $version"
}
if ($commit -cnotmatch '^[0-9a-f]{40}$') {
  throw "Cursor API returned an invalid commit: $commit"
}
$uri = [Uri]$downloadUrl
if ($uri.Scheme -ne 'https' -or $uri.Host -ne 'downloads.cursor.com') {
  throw "Cursor API returned an unexpected download URL: $downloadUrl"
}

$release = [ordered]@{
  schema = 1
  channel = $Channel
  platform = $Platform
  version = $version
  commit = $commit
  downloadUrl = $downloadUrl
  checkedAt = [DateTime]::UtcNow.ToString('o')
}

$directory = Split-Path $OutputFile -Parent
New-Item -ItemType Directory -Force -Path $directory | Out-Null
[IO.File]::WriteAllText(
  $OutputFile,
  (($release | ConvertTo-Json -Depth 4) + [Environment]::NewLine),
  [Text.UTF8Encoding]::new($false)
)

$baselineVersion = ''
$baselineCommit = ''
if (Test-Path -LiteralPath $BaselineFile -PathType Leaf) {
  $baseline = Get-Content -LiteralPath $BaselineFile -Raw | ConvertFrom-Json
  $baselineVersion = [string]$baseline.version
  $baselineCommit = if ($baseline.PSObject.Properties.Name -contains 'releaseCommit') {
    [string]$baseline.releaseCommit
  } else {
    [string]$baseline.commit
  }
}
$identityChanged = $version -ne $baselineVersion -or $commit -ne $baselineCommit
$compatibilityReleaseMissing = $false
if (!$Force.IsPresent -and !$identityChanged -and $baselineCommit -match '^[0-9a-f]{40}$') {
  $compatibilityTag = "cursor-compat-v$version-$([string]$baseline.commit)"
  $headers = @{
    Accept = 'application/vnd.github+json'
    'User-Agent' = 'cursor-i18n-zh-compatibility-check'
  }
  if (![string]::IsNullOrWhiteSpace($env:GH_TOKEN)) {
    $headers.Authorization = "Bearer $env:GH_TOKEN"
  }
  try {
    $existingRelease = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repository/releases/tags/$compatibilityTag" `
      -Headers $headers -TimeoutSec 30
    $requiredAssets = @('cursor-i18n-zh-windows.zip', 'cursor-compat.json', 'SHA256SUMS-cursor.txt')
    $publishedAssets = @($existingRelease.assets | ForEach-Object { [string]$_.name })
    $missingAssets = @($requiredAssets | Where-Object { $_ -notin $publishedAssets })
    if ($existingRelease.draft -or !$existingRelease.prerelease -or $missingAssets.Count -gt 0) {
      $compatibilityReleaseMissing = $true
      $missingText = if ($missingAssets.Count) { " Missing assets: $($missingAssets -join ', ')." } else { '' }
      Write-Warning "The published compatibility Release for the recorded Cursor build is incomplete.$missingText"
    }
  } catch {
    $statusCode = 0
    if ($null -ne $_.Exception.Response -and $null -ne $_.Exception.Response.StatusCode) {
      $statusCode = [int]$_.Exception.Response.StatusCode
    }
    if ($statusCode -eq 404) {
      $compatibilityReleaseMissing = $true
      Write-Warning "No public compatibility Release exists for the recorded Cursor build ($compatibilityTag)."
    } else {
      throw "Unable to check the existing Cursor compatibility Release: $($_.Exception.Message)"
    }
  }
}

$changed = $Force.IsPresent -or $identityChanged -or $compatibilityReleaseMissing

if ($env:GITHUB_OUTPUT) {
  Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "changed=$($changed.ToString().ToLowerInvariant())"
  Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "version=$version"
  Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "commit=$commit"
}

Write-Host "Cursor stable: $version ($($commit.Substring(0, 8)))"
Write-Host "Recorded baseline: $baselineVersion ($($baselineCommit.Substring(0, [Math]::Min(8, $baselineCommit.Length))))"
Write-Host "Compatibility build required: $changed"
