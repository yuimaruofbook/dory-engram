# Makes dist\Dory.zip, ready to attach to a GitHub release. The model is not included.
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
$parts = "Dory.exe", "bin", "skills", "facts", "AGENT.md", "mcp.json", "README.md", "LICENSE", "THIRD_PARTY.md" | ForEach-Object { Join-Path $root $_ }
New-Item -ItemType Directory -Force (Join-Path $root "dist") | Out-Null
$zip = Join-Path $root "dist\Dory.zip"
Compress-Archive -Path $parts -DestinationPath $zip -Force
Write-Host "created $zip"
