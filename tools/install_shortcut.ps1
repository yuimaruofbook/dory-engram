# Adds Dory.exe to the Start menu.
$ErrorActionPreference = "Stop"
$exe = Join-Path (Split-Path $PSScriptRoot) "Dory.exe"
if (-not (Test-Path $exe)) { throw "Dory.exe not found; run tools\build_app.ps1 first" }
$lnk = (New-Object -ComObject WScript.Shell).CreateShortcut((Join-Path ([Environment]::GetFolderPath("Programs")) "Dory.lnk"))
$lnk.TargetPath = $exe
$lnk.Arguments = ""
$lnk.WorkingDirectory = Split-Path $exe
$lnk.Save()
Write-Host "created $($lnk.FullName)"
