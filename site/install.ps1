#Requires -Version 5.1
[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = if ($env:BOLT_REPO) { $env:BOLT_REPO } else { "memran/bolt" }
$Version = if ($env:BOLT_VERSION) { $env:BOLT_VERSION } else { "latest" }
$InstallDir = if ($env:BOLT_INSTALL_DIR) {
  $env:BOLT_INSTALL_DIR
} else {
  Join-Path $env:LOCALAPPDATA "Programs\bolt\bin"
}

# Do not use [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.
# In interactive Windows PowerShell 5.1, PSReadLine (loaded by default) defines a
# public type with that same name that has no OSArchitecture member, so the
# lookup returns $null. Environment variables work in every supported host.
$processorArchitecture = if ($env:PROCESSOR_ARCHITEW6432) {
  $env:PROCESSOR_ARCHITEW6432
} else {
  $env:PROCESSOR_ARCHITECTURE
}
$processorArchitecture = "$processorArchitecture".Trim()

switch ($processorArchitecture) {
  "AMD64" {
    $Target = "x86_64-pc-windows-msvc"
  }
  "ARM64" {
    Write-Warning "No native Windows ARM64 build is published yet; installing the x64 build (runs under emulation)."
    $Target = "x86_64-pc-windows-msvc"
  }
  "X86" {
    throw "Bolt's Windows release is 64-bit only; 32-bit Windows is not supported."
  }
  default {
    throw "Unsupported Windows architecture: '$processorArchitecture' (PROCESSOR_ARCHITECTURE='$env:PROCESSOR_ARCHITECTURE', PROCESSOR_ARCHITEW6432='$env:PROCESSOR_ARCHITEW6432')."
  }
}

if ($Version -eq "latest") {
  $release = Invoke-RestMethod `
    -UseBasicParsing `
    -Uri "https://api.github.com/repos/$Repo/releases/latest" `
    -Headers @{ "User-Agent" = "bolt-install" }
  $Tag = $release.tag_name
} elseif ($Version.StartsWith("v")) {
  $Tag = $Version
} else {
  $Tag = "v$Version"
}

if (-not $Tag) {
  throw "Could not determine the latest Bolt release tag."
}

$Asset = "bolt-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$Url = "$BaseUrl/$Asset"
$ChecksumUrl = "$BaseUrl/SHA256SUMS"

$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("bolt-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempDir | Out-Null

try {
  Write-Host "Downloading Bolt $Tag for $Target..."
  $ZipPath = Join-Path $TempDir $Asset
  Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $ZipPath

  try {
    $sums = Invoke-WebRequest -UseBasicParsing -Uri $ChecksumUrl
    $sumsText = if ($sums.Content -is [byte[]]) {
      [Text.Encoding]::UTF8.GetString($sums.Content)
    } else {
      [string]$sums.Content
    }
    $line = $sumsText -split "\r?\n" |
      Where-Object { $_ -match "\s+\*?$([regex]::Escape($Asset))$" } |
      Select-Object -First 1

    if ($line) {
      $expected = ($line -split "\s+")[0].ToLowerInvariant()
      $actual = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
      if ($actual -ne $expected) {
        throw "Checksum mismatch for $Asset."
      }
    } else {
      Write-Warning "Checksum for $Asset not found in SHA256SUMS; skipping verification."
    }
  } catch {
    if ($_.Exception.Message -like "*Checksum mismatch*") {
      throw
    }
    Write-Warning "Could not verify checksum: $($_.Exception.Message)"
  }

  Expand-Archive -Path $ZipPath -DestinationPath $TempDir -Force

  $Source = Join-Path (Join-Path $TempDir "bolt-$Tag-$Target") "bolt.exe"
  if (-not (Test-Path $Source)) {
    throw "bolt.exe was not found in the release archive."
  }

  New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
  $Destination = Join-Path $InstallDir "bolt.exe"
  Copy-Item -Path $Source -Destination $Destination -Force

  Write-Host ""
  Write-Host "Installed Bolt $Tag to $Destination"
  Write-Host ""

  $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
  $pathParts = @()
  if ($userPath) {
    $pathParts = $userPath -split ";"
  }

  if ($pathParts -notcontains $InstallDir) {
    $escapedInstallDir = $InstallDir.Replace("'", "''")
    Write-Host "Add Bolt to your PATH:"
    Write-Host "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';$escapedInstallDir', 'User')"
    Write-Host ""
    Write-Host "Then open a new terminal and run:"
    Write-Host "  bolt new myapp; cd myapp; bolt run"
  } else {
    Write-Host "Run:"
    Write-Host "  bolt new myapp; cd myapp; bolt run"
  }
} finally {
  Remove-Item -Recurse -Force $TempDir -ErrorAction SilentlyContinue
}
