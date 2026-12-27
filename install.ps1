# Installs lmcheck on Windows: downloads the program of the last release from GitHub, compares its checksum and puts it
# into %LOCALAPPDATA%\Programs\lmcheck, which is added to the PATH of the user.
#
# LMCHECK_INSTALL_DIR  another folder for the program. The PATH then stays as it is
# LMCHECK_VERSION      a certain version, such as 0.1.0
& {
  $ErrorActionPreference = 'Stop'
  $ProgressPreference = 'SilentlyContinue'
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072

  if (-not [Environment]::Is64BitOperatingSystem) { throw 'there is no program for 32-bit Windows' }

  $releases = 'https://github.com/tkachyn/lmcheck/releases'
  $source = "$releases/latest/download"
  if ($env:LMCHECK_VERSION) { $source = "$releases/download/v$($env:LMCHECK_VERSION -replace '^v')" }
  # For the test of this script.
  if ($env:LMCHECK_DOWNLOAD_URL) { $source = $env:LMCHECK_DOWNLOAD_URL }
  $target = Join-Path $env:LOCALAPPDATA 'Programs\lmcheck'
  if ($env:LMCHECK_INSTALL_DIR) { $target = $env:LMCHECK_INSTALL_DIR }
  $archive = 'lmcheck-win32-x64.zip'

  $folder = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
  New-Item -ItemType Directory $folder | Out-Null
  try {
    Invoke-WebRequest -UseBasicParsing "$source/$archive" -OutFile "$folder\$archive"
    Invoke-WebRequest -UseBasicParsing "$source/SHA256SUMS" -OutFile "$folder\SHA256SUMS"
    $line = Get-Content "$folder\SHA256SUMS" | Where-Object { ($_ -split '\s+\*?')[1] -eq $archive }
    if (-not $line) { throw "the release has no checksum for $archive" }
    $actual = (Get-FileHash -Algorithm SHA256 "$folder\$archive").Hash
    if ($actual -ne ($line -split '\s+')[0]) { throw "the checksum of $archive is wrong; nothing was installed" }

    Expand-Archive "$folder\$archive" "$folder\program"
    New-Item -ItemType Directory -Force $target | Out-Null
    Copy-Item -Force "$folder\program\lmcheck.exe" $target
  } finally {
    Remove-Item -Recurse -Force $folder
  }

  Write-Output "Installed $(& "$target\lmcheck.exe" --version) in $target"
  if (-not $env:LMCHECK_INSTALL_DIR) {
    $path = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $target) {
      [Environment]::SetEnvironmentVariable('Path', "$path;$target".TrimStart(';'), 'User')
      Write-Output 'Open a new terminal to use it.'
    }
  }
}
