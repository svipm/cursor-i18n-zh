Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$Dist = Join-Path $Root 'dist'
$PackageName = 'cursor-i18n-zh-windows.zip'
$ManifestName = 'cursor-compat.json'
$ChecksumsName = 'SHA256SUMS-cursor.txt'
$MaximumPackageBytes = 32MB
$RequiredAssetNames = @($PackageName, $ManifestName, $ChecksumsName)

function Assert-Version([object]$Value, [string]$Name) {
  if ($Value -isnot [string] -or $Value -notmatch '^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$') {
    throw "$Name is not a stable three-part version."
  }
}

function Assert-Commit([object]$Value, [string]$Name) {
  if ($Value -isnot [string] -or $Value -cnotmatch '^[0-9a-f]{40}$') {
    throw "$Name is not a lowercase 40-character commit."
  }
}

function Assert-File([string]$Path, [string]$Name, [long]$MaximumBytes = 0) {
  if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { throw "Missing ${Name}: $Path" }
  $item = Get-Item -LiteralPath $Path -Force
  if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
    throw "$Name must be a regular file, not a link."
  }
  if ($item.Length -le 0 -or ($MaximumBytes -gt 0 -and $item.Length -gt $MaximumBytes)) {
    throw "$Name has an invalid size of $($item.Length) bytes."
  }
  return $item
}

function Get-Sha256([string]$Path) {
  return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Read-JsonFile([string]$Path, [string]$Name) {
  try {
    return Get-Content -LiteralPath $Path -Raw | ConvertFrom-Json -Depth 30
  } catch {
    throw "$Name is not valid JSON: $($_.Exception.Message)"
  }
}

function Get-OptionalProperty([object]$Value, [string]$Name) {
  if ($null -eq $Value) { return $null }
  $property = $Value.PSObject.Properties[$Name]
  if ($null -eq $property) { return $null }
  return $property.Value
}

function Assert-PackageInputs {
  $version = $env:EXPECTED_VERSION
  $releaseCommit = $env:EXPECTED_RELEASE_COMMIT
  $sourceCommit = $env:GITHUB_SHA
  $repository = $env:GITHUB_REPOSITORY
  if ([string]::IsNullOrWhiteSpace($env:GH_TOKEN)) { throw 'GH_TOKEN is required to publish a Release.' }
  if ($repository -cnotmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$') {
    throw 'GITHUB_REPOSITORY must be an owner/repository pair.'
  }
  Assert-Version $version 'EXPECTED_VERSION'
  Assert-Commit $releaseCommit 'EXPECTED_RELEASE_COMMIT'
  Assert-Commit $sourceCommit 'GITHUB_SHA'
  $manifestPath = Join-Path $Dist $ManifestName
  $checksumsPath = Join-Path $Dist $ChecksumsName
  $packagePath = Join-Path $Dist $PackageName
  $stablePath = Join-Path $Dist 'cursor-stable.json'
  Assert-File $manifestPath $ManifestName 1MB | Out-Null
  Assert-File $checksumsPath $ChecksumsName 64KB | Out-Null
  $package = Assert-File $packagePath $PackageName $MaximumPackageBytes
  Assert-File $stablePath 'cursor-stable.json' | Out-Null

  $manifest = Read-JsonFile $manifestPath $ManifestName
  if ($manifest.schema -ne 1 -or $manifest.channel -cne 'stable' -or $manifest.platform -cne 'win32-x64-user') {
    throw 'Cursor compatibility manifest channel, platform, or schema is invalid.'
  }
  Assert-Version $manifest.version 'Manifest version'
  Assert-Version $manifest.engineVersion 'Manifest engineVersion'
  Assert-Commit $manifest.productCommit 'Manifest productCommit'
  Assert-Commit $manifest.releaseCommit 'Manifest releaseCommit'
  Assert-Commit $manifest.sourceCommit 'Manifest sourceCommit'
  if ($manifest.version -cne $version -or $manifest.releaseCommit -cne $releaseCommit -or
    $manifest.sourceCommit -cne $sourceCommit) {
    throw 'Cursor compatibility manifest does not match the expected build identity.'
  }

  $validatedAt = [DateTimeOffset]::MinValue
  if (![DateTimeOffset]::TryParse([string]$manifest.validatedAt, [Globalization.CultureInfo]::InvariantCulture,
      [Globalization.DateTimeStyles]::AssumeUniversal, [ref]$validatedAt) -or $validatedAt -eq [DateTimeOffset]::MinValue) {
    throw 'Cursor compatibility manifest validatedAt is invalid.'
  }
  $languagePackCommit = $manifest.languagePack.commit
  Assert-Commit $languagePackCommit 'Language pack commit'
  if ($manifest.languagePack.repository -cne 'https://github.com/microsoft/vscode-loc' -or $manifest.languagePack.license -cne 'MIT') {
    throw 'Cursor compatibility manifest has an unverified language pack source.'
  }
  foreach ($locale in @('zh-cn', 'zh-tw')) {
    $localeResult = $manifest.locales.$locale
    if ($null -eq $localeResult -or $localeResult.accountUsageEmbedded -isnot [bool]) {
      throw "Cursor compatibility manifest is missing the $locale result."
    }
  }

  $record = $manifest.assets.PSObject.Properties[$PackageName]
  if ($null -eq $record) { throw 'Cursor compatibility manifest is missing the Windows package asset.' }
  if ($record.Value.size -isnot [long] -and $record.Value.size -isnot [int]) {
    throw 'Cursor compatibility manifest package size is invalid.'
  }
  $expectedSize = [long]$record.Value.size
  if ($expectedSize -ne $package.Length) { throw 'Cursor compatibility package size does not match its manifest.' }
  $manifestHash = [string]$record.Value.sha256
  if ($manifestHash -cnotmatch '^[0-9a-f]{64}$') { throw 'Cursor compatibility package SHA256 is invalid.' }

  $checksumText = Get-Content -LiteralPath $checksumsPath -Raw
  $checksumPattern = '\A([0-9a-f]{64})  ' + [regex]::Escape($PackageName) + '\r?\n?\z'
  $checksumMatch = [regex]::Match($checksumText, $checksumPattern)
  if (!$checksumMatch.Success -or $checksumMatch.Groups[1].Value -cne $manifestHash) {
    throw 'SHA256SUMS-cursor.txt does not exactly match cursor-compat.json.'
  }
  $actualHash = Get-Sha256 $packagePath
  if ($actualHash -cne $manifestHash) { throw 'Cursor compatibility package SHA256 does not match its manifest.' }

  $stable = Read-JsonFile $stablePath 'cursor-stable.json'
  if ($stable.schema -ne 1 -or $stable.channel -cne 'stable' -or $stable.platform -cne 'win32-x64-user' -or
    $stable.version -cne $version -or $stable.releaseCommit -cne $releaseCommit -or
    $stable.commit -cne $manifest.productCommit) {
    throw 'cursor-stable.json does not match the validated Cursor release and installed product commit.'
  }
  if ($stable.metrics.codeReplacements -le 0 -or $stable.metrics.workbenchBundles -le 0 -or
    $stable.metrics.cursorNlsReplacements -le 0) {
    throw 'cursor-stable.json is missing successful compatibility metrics.'
  }

  return [PSCustomObject]@{
    Repository = $repository
    Version = $version
    ProductCommit = [string]$manifest.productCommit
    ReleaseCommit = $releaseCommit
    SourceCommit = $sourceCommit
    Tag = "cursor-compat-v$version-$($manifest.productCommit)"
    Manifest = $manifest
    ManifestPath = $manifestPath
    ChecksumsPath = $checksumsPath
    PackagePath = $packagePath
    AssetPaths = @($packagePath, $manifestPath, $checksumsPath)
    ExpectedHashes = @{
      $PackageName = $manifestHash
      $ManifestName = Get-Sha256 $manifestPath
      $ChecksumsName = Get-Sha256 $checksumsPath
    }
    ExpectedSizes = @{
      $PackageName = [long]$package.Length
      $ManifestName = (Get-Item -LiteralPath $manifestPath).Length
      $ChecksumsName = (Get-Item -LiteralPath $checksumsPath).Length
    }
  }
}

function Invoke-GhResult([string[]]$Arguments, [int]$Attempts = 3) {
  $lastError = ''
  for ($attempt = 1; $attempt -le $Attempts; $attempt++) {
    $output = @(& gh @Arguments 2>&1)
    $exitCode = $LASTEXITCODE
    if ($exitCode -eq 0) {
      return [PSCustomObject]@{ ExitCode = 0; Output = ($output -join [Environment]::NewLine) }
    }
    $lastError = ($output | ForEach-Object { $_.ToString() }) -join [Environment]::NewLine
    if ($attempt -lt $Attempts) { Start-Sleep -Seconds ([Math]::Min($attempt, 3)) }
  }
  return [PSCustomObject]@{ ExitCode = $LASTEXITCODE; Output = $lastError }
}

function Invoke-Gh([string[]]$Arguments, [int]$Attempts = 3) {
  $result = Invoke-GhResult $Arguments $Attempts
  if ($result.ExitCode -ne 0) { throw "gh $($Arguments[0]) failed after $Attempts attempt(s): $($result.Output)" }
  return $result.Output
}

function Get-Releases([string]$Repository) {
  $json = Invoke-Gh @('api', '--paginate', '--slurp', "repos/$Repository/releases?per_page=100")
  try {
    $pages = ConvertFrom-Json -InputObject $json -Depth 30
  } catch {
    throw "GitHub returned invalid Release JSON: $($_.Exception.Message)"
  }
  $releases = @()
  foreach ($page in $pages) {
    foreach ($release in $page) { $releases += $release }
  }
  return $releases
}

function Find-Release([string]$Repository, [string]$Tag) {
  $tagResult = Invoke-GhResult @('api', "repos/$Repository/releases/tags/$Tag") 1
  if ($tagResult.ExitCode -eq 0) {
    try {
      return ConvertFrom-Json -InputObject $tagResult.Output -Depth 30
    } catch {
      throw "GitHub returned invalid Release JSON for $Tag`: $($_.Exception.Message)"
    }
  }
  if ($tagResult.Output -notmatch '(?i)(HTTP 404|404 Not Found)') {
    throw "GitHub could not look up Release $Tag`: $($tagResult.Output)"
  }

  # The tag endpoint omits drafts. An authenticated release listing exposes
  # drafts and lets a retry resume an interrupted asset upload.
  $tagMatches = @(Get-Releases $Repository | Where-Object { $_.tag_name -ceq $Tag })
  if ($tagMatches.Count -gt 1) { throw "GitHub returned duplicate Releases for $Tag." }
  if ($tagMatches.Count) { return $tagMatches[0] }
  return $null
}

function Get-Asset([object]$Release, [string]$Name) {
  $assetMatches = @($Release.assets | Where-Object { $_.name -ceq $Name })
  if ($assetMatches.Count -gt 1) { throw "Release $($Release.tag_name) has duplicate asset $Name." }
  if ($assetMatches.Count) { return $assetMatches[0] }
  return $null
}

function Get-AssetFilePath([string]$TempRoot, [string]$Name) {
  return Join-Path $TempRoot $Name
}

function Download-ReleaseAssets([object]$Release, [string]$Repository, [string]$TempRoot, [string[]]$Names) {
  if (Test-Path -LiteralPath $TempRoot) { Remove-Item -LiteralPath $TempRoot -Recurse -Force }
  New-Item -ItemType Directory -Path $TempRoot | Out-Null
  foreach ($name in $Names) {
    Invoke-Gh @('release', 'download', $Release.tag_name, '--repo', $Repository, '--pattern', $name, '--dir', $TempRoot) | Out-Null
  }
}

function Assert-ReleaseAssets([object]$Release, [object]$Build) {
  $assets = @($Release.assets)
  $names = @($assets | ForEach-Object { [string]$_.name } | Sort-Object -Unique)
  $expectedNames = @($RequiredAssetNames | Sort-Object -Unique)
  if (($names -join "`n") -cne ($expectedNames -join "`n")) {
    throw "Release $($Release.tag_name) does not contain exactly the three required assets."
  }

  $needsDownload = $false
  foreach ($name in $RequiredAssetNames) {
    $asset = Get-Asset $Release $name
    $state = if ($asset.PSObject.Properties.Name -contains 'state') { [string]$asset.state } else { 'uploaded' }
    if ($state -cne 'uploaded') { throw "Release asset $name is not fully uploaded." }
    if ([long]$asset.size -ne [long]$Build.ExpectedSizes[$name]) { throw "Release asset $name has an unexpected size." }
    $digest = [string](Get-OptionalProperty $asset 'digest')
    if ($digest) {
      if ($digest -cne "sha256:$($Build.ExpectedHashes[$name])") {
        throw "Release asset $name digest does not match the verified build."
      }
    } else {
      $needsDownload = $true
    }
  }

  if (!$needsDownload) { return }
  $downloadRoot = Join-Path ([IO.Path]::GetTempPath()) ("cursor-compat-assets-" + [guid]::NewGuid().ToString('N'))
  try {
    Download-ReleaseAssets $Release $Build.Repository $downloadRoot $RequiredAssetNames
    foreach ($name in $RequiredAssetNames) {
      $path = Get-AssetFilePath $downloadRoot $name
      Assert-File $path "downloaded Release asset $name" | Out-Null
      if ((Get-Item -LiteralPath $path).Length -ne [long]$Build.ExpectedSizes[$name] -or
        (Get-Sha256 $path) -cne [string]$Build.ExpectedHashes[$name]) {
        throw "Downloaded Release asset $name does not match the verified build."
      }
    }
  } finally {
    if (Test-Path -LiteralPath $downloadRoot) { Remove-Item -LiteralPath $downloadRoot -Recurse -Force }
  }
}

function Assert-ExistingReleaseIdentity([object]$Release, [object]$Build, [bool]$AllowIncompleteDraft = $false) {
  if ($Release.tag_name -cne $Build.Tag -or $Release.prerelease -isnot [bool] -or !$Release.prerelease) {
    throw "Existing Release $($Build.Tag) has an unexpected tag or channel."
  }
  $asset = Get-Asset $Release $ManifestName
  if ($null -eq $asset) {
    if ($AllowIncompleteDraft -and $Release.draft) { return }
    throw "Existing Release $($Build.Tag) does not have a compatibility manifest asset."
  }
  $state = if ($asset.PSObject.Properties.Name -contains 'state') { [string]$asset.state } else { 'uploaded' }
  if ($state -cne 'uploaded') {
    if ($AllowIncompleteDraft -and $Release.draft) { return }
    throw "Existing Release $($Build.Tag) has an incomplete compatibility manifest asset."
  }
  if ([long]$asset.size -gt 1MB) { throw "Existing Release $($Build.Tag) has an oversized compatibility manifest asset." }
  $downloadRoot = Join-Path ([IO.Path]::GetTempPath()) ("cursor-compat-manifest-" + [guid]::NewGuid().ToString('N'))
  try {
    Download-ReleaseAssets $Release $Build.Repository $downloadRoot @($ManifestName)
    $manifestPath = Get-AssetFilePath $downloadRoot $ManifestName
    Assert-File $manifestPath 'downloaded existing compatibility manifest' 1MB | Out-Null
    $manifestContent = Read-JsonFile $manifestPath 'existing cursor-compat.json'
    if ($manifestContent.schema -ne 1 -or $manifestContent.channel -cne 'stable' -or
      $manifestContent.platform -cne 'win32-x64-user' -or $manifestContent.version -cne $Build.Version -or
      $manifestContent.productCommit -cne $Build.ProductCommit) {
      throw "Existing Release $($Build.Tag) is not validated for this signed Cursor product identity."
    }
    Assert-Commit $manifestContent.releaseCommit 'Existing Release API commit'
    Assert-Commit $manifestContent.sourceCommit 'Existing Release source commit'
    Assert-Version $manifestContent.engineVersion 'Existing Release engine version'
    Assert-Commit $manifestContent.languagePack.commit 'Existing Release language pack commit'
  } finally {
    if (Test-Path -LiteralPath $downloadRoot) { Remove-Item -LiteralPath $downloadRoot -Recurse -Force }
  }
}

function New-ReleaseDraft([object]$Build, [string]$NotesPath) {
  $arguments = @(
    'release', 'create', $Build.Tag,
    '--repo', $Build.Repository,
    '--draft',
    '--prerelease',
    '--latest=false',
    '--title', "Cursor $($Build.Version) 中文兼容包 ($($Build.ProductCommit.Substring(0, 8)))",
    '--notes-file', $NotesPath,
    '--target', $Build.SourceCommit
  )
  for ($attempt = 1; $attempt -le 3; $attempt++) {
    $result = Invoke-GhResult $arguments 1
    $existing = Find-Release $Build.Repository $Build.Tag
    if ($null -ne $existing) {
      if (!$existing.draft) { throw "Release $($Build.Tag) was published during draft creation. Rerun to verify it." }
      return $existing
    }
    if ($attempt -eq 3) { throw "gh release create failed after $attempt checked attempt(s): $($result.Output)" }
    Start-Sleep -Seconds $attempt
  }
  throw "GitHub did not retain the draft Release $($Build.Tag)."
}

function Assert-PublishedRelease([object]$Release, [object]$Build) {
  if ($Release.draft -isnot [bool] -or $Release.draft -or
    $Release.prerelease -isnot [bool] -or !$Release.prerelease) {
    throw "Published Release $($Build.Tag) has an unexpected draft or release channel state."
  }
  Assert-ExistingReleaseIdentity $Release $Build
  $names = @($Release.assets | ForEach-Object { [string]$_.name } | Sort-Object -Unique)
  $expectedNames = @($RequiredAssetNames | Sort-Object -Unique)
  if (($names -join "`n") -cne ($expectedNames -join "`n")) {
    throw "Published Release $($Build.Tag) does not contain exactly the three required assets."
  }

  $downloadRoot = Join-Path ([IO.Path]::GetTempPath()) ("cursor-compat-published-" + [guid]::NewGuid().ToString('N'))
  try {
    Download-ReleaseAssets $Release $Build.Repository $downloadRoot $RequiredAssetNames
    $downloadedFiles = @{}
    foreach ($name in $RequiredAssetNames) {
      $path = Get-AssetFilePath $downloadRoot $name
      Assert-File $path "downloaded published asset $name" | Out-Null
      $downloadedFiles[$name] = [PSCustomObject]@{
        Path = $path
        Size = (Get-Item -LiteralPath $path).Length
        Hash = Get-Sha256 $path
      }
      $asset = Get-Asset $Release $name
      if ($null -eq $asset -or $asset.state -cne 'uploaded' -or
        [long]$asset.size -ne [long]$downloadedFiles[$name].Size) {
        throw "Published asset $name is missing, incomplete, or has a size mismatch."
      }
      $digest = [string](Get-OptionalProperty $asset 'digest')
      if ($digest -and $digest -cne "sha256:$($downloadedFiles[$name].Hash)") {
        throw "Published asset $name digest does not match its downloaded bytes."
      }
    }

    $publishedManifest = Read-JsonFile $downloadedFiles[$ManifestName].Path 'published cursor-compat.json'
    $packageRecord = $publishedManifest.assets.PSObject.Properties[$PackageName]
    if ($publishedManifest.schema -ne 1 -or $publishedManifest.channel -cne 'stable' -or
      $publishedManifest.platform -cne 'win32-x64-user' -or $publishedManifest.version -cne $Build.Version -or
      $publishedManifest.productCommit -cne $Build.ProductCommit -or $null -eq $packageRecord -or
      [long]$packageRecord.Value.size -ne [long]$downloadedFiles[$PackageName].Size -or
      [string]$packageRecord.Value.sha256 -cne $downloadedFiles[$PackageName].Hash) {
      throw "Published Release $($Build.Tag) package does not match its compatibility manifest."
    }
    Assert-Commit $publishedManifest.releaseCommit 'Published Release API commit'
    Assert-Commit $publishedManifest.sourceCommit 'Published Release source commit'
    Assert-Version $publishedManifest.engineVersion 'Published Release engine version'
    Assert-Commit $publishedManifest.languagePack.commit 'Published Release language pack commit'
    if ($publishedManifest.languagePack.repository -cne 'https://github.com/microsoft/vscode-loc' -or
      $publishedManifest.languagePack.license -cne 'MIT') {
      throw "Published Release $($Build.Tag) language pack provenance is invalid."
    }
    $expectedSums = "$($downloadedFiles[$PackageName].Hash)  $PackageName"
    $checksumText = [IO.File]::ReadAllText($downloadedFiles[$ChecksumsName].Path).TrimEnd("`r", "`n")
    if ($checksumText -cne $expectedSums) {
      throw "Published Release $($Build.Tag) SHA256SUMS-cursor.txt does not match its package."
    }
  } finally {
    if (Test-Path -LiteralPath $downloadRoot) { Remove-Item -LiteralPath $downloadRoot -Recurse -Force }
  }
}

function Test-ReleaseAssetMatchesBuild([object]$Release, [object]$Build, [string]$Name) {
  $asset = Get-Asset $Release $Name
  if ($null -eq $asset -or $asset.state -cne 'uploaded' -or
    [long]$asset.size -ne [long]$Build.ExpectedSizes[$Name]) {
    return $false
  }
  $digest = [string](Get-OptionalProperty $asset 'digest')
  if ($digest) { return $digest -ceq "sha256:$($Build.ExpectedHashes[$Name])" }

  $downloadRoot = Join-Path ([IO.Path]::GetTempPath()) ("cursor-compat-asset-check-" + [guid]::NewGuid().ToString('N'))
  try {
    Download-ReleaseAssets $Release $Build.Repository $downloadRoot @($Name)
    $path = Get-AssetFilePath $downloadRoot $Name
    return (Get-Item -LiteralPath $path).Length -eq [long]$Build.ExpectedSizes[$Name] -and
      (Get-Sha256 $path) -ceq [string]$Build.ExpectedHashes[$Name]
  } catch {
    return $false
  } finally {
    if (Test-Path -LiteralPath $downloadRoot) { Remove-Item -LiteralPath $downloadRoot -Recurse -Force }
  }
}

function Write-ReleaseNotes([object]$Build) {
  $notesPath = Join-Path ([IO.Path]::GetTempPath()) ("cursor-compat-notes-" + [guid]::NewGuid().ToString('N') + '.md')
  $text = @"
Cursor $($Build.Version) 中文兼容包已通过 Windows 安装包签名身份校验和简繁中文兼容门禁。

- Cursor product commit: ``$($Build.ProductCommit)``
- Cursor API release commit: ``$($Build.ReleaseCommit)``
- 汉化源码 commit: ``$($Build.SourceCommit)``
- Microsoft vscode-loc commit: ``$($Build.Manifest.languagePack.commit)``
- 已验证时间: ``$($Build.Manifest.validatedAt)``
- 已适配账号用量入口: 简体 $($Build.Manifest.locales.'zh-cn'.accountUsageEmbedded), 繁体 $($Build.Manifest.locales.'zh-tw'.accountUsageEmbedded)

此预发布版仅包含通过兼容检查的 Windows 汉化包。
"@
  [IO.File]::WriteAllText($notesPath, $text, [Text.UTF8Encoding]::new($false))
  return $notesPath
}

function Publish-Release([object]$Release, [object]$Build, [string]$NotesPath) {
  $existing = Find-Release $Build.Repository $Build.Tag
  if ($null -eq $existing -or !$existing.draft) { throw "Release $($Release.tag_name) stopped being a draft before asset reconciliation." }
  Assert-ExistingReleaseIdentity $existing $Build $true

  foreach ($path in $Build.AssetPaths) {
    $name = Split-Path -Leaf $path
    $uploaded = $false
    for ($attempt = 1; $attempt -le 3; $attempt++) {
      $existing = Find-Release $Build.Repository $Build.Tag
      if ($null -eq $existing -or !$existing.draft) { throw "Release $($Build.Tag) stopped being a draft before reconciling $name." }
      Assert-ExistingReleaseIdentity $existing $Build $true
      $current = Get-Asset $existing $name
      if ($null -ne $current -and (Test-ReleaseAssetMatchesBuild $existing $Build $name)) {
        $uploaded = $true
        break
      }

      $upload = @('release', 'upload', $existing.tag_name, $path, '--repo', $Build.Repository)
      if ($null -ne $current) { $upload += '--clobber' }
      $result = Invoke-GhResult $upload 1
      $existing = Find-Release $Build.Repository $Build.Tag
      if ($null -eq $existing -or !$existing.draft) { throw "Release $($Build.Tag) changed while uploading $name." }
      Assert-ExistingReleaseIdentity $existing $Build $true
      $current = Get-Asset $existing $name
      if ($null -ne $current -and (Test-ReleaseAssetMatchesBuild $existing $Build $name)) {
        $uploaded = $true
        break
      }
      if ($attempt -eq 3) { throw "gh release upload failed for $name after $attempt checked attempt(s): $($result.Output)" }
      Start-Sleep -Seconds $attempt
    }
    if (!$uploaded) { throw "GitHub did not verify uploaded asset $name." }
  }

  $existing = Find-Release $Build.Repository $Release.tag_name
  if ($null -eq $existing -or !$existing.draft) { throw "Release $($Release.tag_name) changed before final verification." }
  $existing = Find-Release $Build.Repository $Build.Tag
  if ($null -eq $existing -or !$existing.draft) { throw "Release $($Build.Tag) stopped being a draft before publication." }
  Assert-ExistingReleaseIdentity $existing $Build
  Assert-ReleaseAssets $existing $Build
  $editArguments = @(
    'release', 'edit', $existing.tag_name,
    '--repo', $Build.Repository,
    '--draft=false',
    '--prerelease',
    '--latest=false',
    '--title', "Cursor $($Build.Version) 中文兼容包 ($($Build.ProductCommit.Substring(0, 8)))",
    '--notes-file', $NotesPath
  )
  $published = $null
  for ($attempt = 1; $attempt -le 3; $attempt++) {
    $result = Invoke-GhResult $editArguments 1
    $published = Find-Release $Build.Repository $Build.Tag
    if ($null -ne $published -and !$published.draft) { break }
    if ($null -eq $published -or !$published.draft) { throw "GitHub could not confirm Release $($Build.Tag) state after publication." }
    Assert-ExistingReleaseIdentity $published $Build
    Assert-ReleaseAssets $published $Build
    if ($attempt -eq 3) { throw "gh release edit failed after $attempt checked attempt(s): $($result.Output)" }
    Start-Sleep -Seconds $attempt
  }
  if ($null -eq $published -or $published.draft -or !$published.prerelease) {
    throw "GitHub did not confirm publication of Release $($Build.Tag)."
  }
  Assert-PublishedRelease $published $Build
  return $published
}

function Write-ReleaseUrl([string]$Url) {
  if ($Url -notmatch '^https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/releases/tag/[A-Za-z0-9_.-]+$') {
    throw 'GitHub returned an invalid Release URL.'
  }
  if (![string]::IsNullOrWhiteSpace($env:GITHUB_OUTPUT)) {
    Add-Content -LiteralPath $env:GITHUB_OUTPUT -Value "url=$Url" -Encoding utf8
  }
  Write-Host "Cursor compatibility Release: $Url"
}

$build = Assert-PackageInputs
$notesPath = Write-ReleaseNotes $build
try {
  $release = Find-Release $build.Repository $build.Tag
  if ($null -eq $release) {
    $release = New-ReleaseDraft $build $notesPath
  }
  if ($release.prerelease -isnot [bool] -or !$release.prerelease) {
    throw "Existing Release $($build.Tag) is not marked as a prerelease."
  }

  if (!$release.draft) {
    Assert-PublishedRelease $release $build
    Write-ReleaseUrl ([string]$release.html_url)
    return
  }

  $published = Publish-Release $release $build $notesPath
  Write-ReleaseUrl ([string]$published.html_url)
} finally {
  if (Test-Path -LiteralPath $notesPath) { Remove-Item -LiteralPath $notesPath -Force }
}
