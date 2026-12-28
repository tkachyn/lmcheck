# Installs the archive in the folder $Release the way install.ps1 gets it from a release.
param([Parameter(Mandatory)][string]$Release)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$folder = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
New-Item -ItemType Directory $folder | Out-Null
$archive = 'culp-win32-x64.zip'
Copy-Item (Join-Path $Release $archive) $folder
$hash = (Get-FileHash -Algorithm SHA256 "$folder\$archive").Hash.ToLower()
Set-Content "$folder\SHA256SUMS" "$hash  $archive"

$port = 18973
$server = Start-Process python -ArgumentList '-m', 'http.server', '--bind', '127.0.0.1', $port -WorkingDirectory $folder -PassThru -WindowStyle Hidden
try {
  for ($try = 0; $try -lt 50; $try++) {
    try { Invoke-WebRequest -UseBasicParsing "http://127.0.0.1:$port/SHA256SUMS" | Out-Null; break } catch { Start-Sleep -Milliseconds 200 }
  }
  $env:CULP_DOWNLOAD_URL = "http://127.0.0.1:$port"
  $env:CULP_INSTALL_DIR = "$folder\with space"
  $said = Get-Content -Raw "$root\install.ps1" | Invoke-Expression
  if ("$said" -notlike 'Installed culp *') { throw "unexpected: $said" }
  & "$env:CULP_INSTALL_DIR\culp.exe" --version
  if ($LASTEXITCODE -ne 0) { throw 'the program does not run' }

  Remove-Item "$env:CULP_INSTALL_DIR\culp.exe"
  Set-Content "$folder\SHA256SUMS" "$('0' * 64)  $archive"
  $failure = $null
  try { Get-Content -Raw "$root\install.ps1" | Invoke-Expression } catch { $failure = "$_" }
  if ($failure -notlike 'the checksum of*nothing was installed') { throw "unexpected: $failure" }
  if (Test-Path "$env:CULP_INSTALL_DIR\culp.exe") { throw 'a damaged archive was installed' }
  Write-Output 'installer works'
} finally {
  Stop-Process $server
}
