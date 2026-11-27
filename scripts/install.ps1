# Install the latest verified `woof.exe` binary on Windows (x86_64).
$ErrorActionPreference = 'Stop'

$Repo = if ($env:WOOF_REPO) { $env:WOOF_REPO } else { 'Braden1996/woof' }
$InstallDir = if ($env:WOOF_INSTALL_DIR) { $env:WOOF_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'woof\bin' }
$BaseUrl = if ($env:WOOF_BASE_URL) { $env:WOOF_BASE_URL } else { "https://github.com/$Repo/releases/latest/download" }

$Archive = 'woof-x86_64-pc-windows-msvc.tar.gz'
$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("woof-install-" + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $TmpDir | Out-Null

try {
  $ArchivePath = Join-Path $TmpDir $Archive
  $HashPath = Join-Path $TmpDir "$Archive.sha256"

  Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath
  Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl/$Archive.sha256" -OutFile $HashPath

  $Expected = ((Get-Content $HashPath -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
  $Actual = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($Actual -ne $Expected) {
    throw "SHA-256 mismatch for ${Archive}: expected $Expected, got $Actual"
  }

  New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
  tar.exe -xzf $ArchivePath -C $InstallDir
  Write-Host "Installed woof.exe to $(Join-Path $InstallDir 'woof.exe')"
} finally {
  Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue
}
