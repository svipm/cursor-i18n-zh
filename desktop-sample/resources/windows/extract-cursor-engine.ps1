Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$MaxArchiveBytes = 32MB
$MaxExpandedBytes = 96MB
$MaxFileBytes = 16MB
$MaxEntries = 2048
$ReservedDeviceName = '^(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9\u00B9\u00B2\u00B3])$'
$UnsafeNameCharacter = '[<>:"|?*\x00-\x1F\x7F-\x9F\u202A-\u202E\u2066-\u2069]'
$DirectoryAttribute = [IO.FileAttributes]::Directory
$UnsafeAttributes = [IO.FileAttributes]::ReparsePoint -bor [IO.FileAttributes]::Device

function Get-LocalFullPath([string]$Path) {
  if ($Path -notmatch '^[A-Za-z]:[\\/]') { throw 'Expected an absolute local Windows path.' }
  return [IO.Path]::GetFullPath($Path)
}

function Assert-PlainDirectory([string]$Path) {
  $attributes = [IO.File]::GetAttributes($Path)
  if (($attributes -band $UnsafeAttributes) -or -not ($attributes -band $DirectoryAttribute)) {
    throw "Unsafe staging directory: $Path"
  }
}

function Ensure-StagingDirectory([string]$Path) {
  Assert-PlainDirectory $Stage
  if ($Path -eq $Stage) { return }
  $current = $Stage
  foreach ($part in $Path.Substring($StagePrefix.Length).Split('\')) {
    $current = [IO.Path]::Combine($current, $part)
    [void][IO.Directory]::CreateDirectory($current)
    Assert-PlainDirectory $current
  }
}

try {
  Add-Type -AssemblyName System.IO.Compression

  $ZipPath = Get-LocalFullPath $env:I18N_CURSOR_ENGINE_ZIP
  $Stage = (Get-LocalFullPath $env:I18N_CURSOR_ENGINE_STAGING).TrimEnd('\')
  $StagePrefix = "$Stage\"
  $expectedHash = $env:I18N_CURSOR_ENGINE_SHA256
  if ($StagePrefix -eq [IO.Path]::GetPathRoot($StagePrefix)) {
    throw 'Staging must be a fresh directory below a drive root.'
  }
  if ($expectedHash -notmatch '\A[0-9a-fA-F]{64}\z') { throw 'Invalid Cursor package SHA256.' }

  for ($current = $Stage; $current; $current = [IO.Path]::GetDirectoryName($current)) {
    Assert-PlainDirectory $current
  }
  if ([IO.Directory]::GetFileSystemEntries($Stage).Length -ne 0) {
    throw 'Cursor package staging directory is not empty.'
  }
  if ([IO.File]::GetAttributes($ZipPath) -band ($UnsafeAttributes -bor $DirectoryAttribute)) {
    throw 'Cursor package must be a regular ZIP file.'
  }

  # Hash and extract the same open handle. FileShare.Read disallows replacement or writing.
  $zipStream = [IO.File]::Open($ZipPath, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
  try {
    if ($zipStream.Length -gt $MaxArchiveBytes) { throw 'Cursor package ZIP is too large.' }
    $sha256 = [Security.Cryptography.SHA256]::Create()
    try {
      $actualHash = [BitConverter]::ToString($sha256.ComputeHash($zipStream)).Replace('-', '')
    } finally {
      $sha256.Dispose()
    }
    if (-not $actualHash.Equals($expectedHash, [StringComparison]::OrdinalIgnoreCase)) {
      throw 'Cursor package SHA256 mismatch.'
    }
    $zipStream.Position = 0

    $archive = [IO.Compression.ZipArchive]::new($zipStream, [IO.Compression.ZipArchiveMode]::Read, $true)
    try {
      if ($archive.Entries.Count -eq 0 -or $archive.Entries.Count -gt $MaxEntries) {
        throw 'Cursor package ZIP entry count is outside the permitted range.'
      }

      $entryPaths = [Collections.Generic.Dictionary[string, bool]]::new([StringComparer]::OrdinalIgnoreCase)
      $planned = [Collections.Generic.List[object]]::new()
      $declaredTotal = 0L
      foreach ($entry in $archive.Entries) {
        $name = $entry.FullName.Replace('\', '/')
        $isDirectory = $name.EndsWith('/')
        $relative = if ($isDirectory) { $name.Substring(0, $name.Length - 1) } else { $name }
        $parts = $relative.Split('/')
        foreach ($part in $parts) {
          $baseName = $part.Split('.')[0].TrimEnd(' ')
          if (!$part -or $part.Length -gt 255 -or $part.EndsWith('.') -or $part.EndsWith(' ') -or
              $part -match $UnsafeNameCharacter -or $baseName -match $ReservedDeviceName) {
            throw 'Cursor package ZIP contains an unsafe file name.'
          }
        }

        # ZIP stores DOS/Windows flags in the low bits and Unix file type in the high bits.
        $attributes = $entry.ExternalAttributes
        $unixType = ($attributes -shr 16) -band 0xF000
        $expectedUnixType = if ($isDirectory) { 0x4000 } else { 0x8000 }
        if (($attributes -band $UnsafeAttributes) -or ($unixType -ne 0 -and $unixType -ne $expectedUnixType) -or
            (!$isDirectory -and ($attributes -band $DirectoryAttribute))) {
          throw 'Cursor package ZIP contains a link, device, or inconsistent entry type.'
        }
        $size = $entry.Length
        if ($size -lt 0 -or $size -gt $MaxFileBytes -or ($isDirectory -and $size -ne 0)) {
          throw 'Cursor package ZIP contains an invalid entry size.'
        }
        $declaredTotal += $size
        if ($declaredTotal -gt $MaxExpandedBytes) { throw 'Cursor package expanded size exceeds the limit.' }

        $destination = [IO.Path]::GetFullPath([IO.Path]::Combine($Stage, ($parts -join '\')))
        if (-not $destination.StartsWith($StagePrefix, [StringComparison]::OrdinalIgnoreCase)) {
          throw 'Cursor package ZIP entry leaves the staging directory.'
        }
        if ($entryPaths.ContainsKey($destination)) { throw 'Cursor package ZIP has duplicate paths.' }
        $entryPaths.Add($destination, $isDirectory)
        $planned.Add(@{ Entry = $entry; Destination = $destination; IsDirectory = $isDirectory; Size = $size })
      }

      foreach ($item in $planned) {
        for ($parent = [IO.Path]::GetDirectoryName($item.Destination); $parent -ne $Stage; $parent = [IO.Path]::GetDirectoryName($parent)) {
          if ($entryPaths.ContainsKey($parent) -and !$entryPaths[$parent]) {
            throw 'Cursor package ZIP has a file in place of a parent directory.'
          }
        }
      }

      $expandedTotal = 0L
      $buffer = New-Object byte[] (64KB)
      foreach ($item in $planned) {
        if ($item.IsDirectory) {
          Ensure-StagingDirectory $item.Destination
          continue
        }
        Ensure-StagingDirectory ([IO.Path]::GetDirectoryName($item.Destination))
        $source = $item.Entry.Open()
        try {
          $target = [IO.File]::Open($item.Destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
          try {
            $fileSize = 0L
            while (($read = $source.Read($buffer, 0, $buffer.Length)) -gt 0) {
              $fileSize += $read
              $expandedTotal += $read
              if ($fileSize -gt $item.Size -or $expandedTotal -gt $MaxExpandedBytes) {
                throw 'Cursor package entry expanded beyond its declared size or the total limit.'
              }
              $target.Write($buffer, 0, $read)
            }
            if ($fileSize -ne $item.Size) { throw 'Cursor package entry size mismatch.' }
          } finally {
            $target.Dispose()
          }
        } finally {
          $source.Dispose()
        }
      }
    } finally {
      $archive.Dispose()
    }
  } finally {
    $zipStream.Dispose()
  }
} catch {
  [Console]::Error.WriteLine($_.Exception.Message)
  exit 1
}
