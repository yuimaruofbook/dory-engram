# Copies the llama.cpp DLLs next to the shim and compiles native/dory_engine.cpp.
# Usage:
#   powershell -ExecutionPolicy Bypass -File tools\build_native.ps1 -LlamaDir C:\src\llama.cpp-dory
param(
    [Parameter(Mandatory = $true)][string]$LlamaDir,
    [string]$OutDir = ""
)
$ErrorActionPreference = "Stop"
if (-not $OutDir) { $OutDir = Join-Path $PSScriptRoot "..\bin" }

$llama = (Resolve-Path $LlamaDir).Path
$out = [IO.Path]::GetFullPath($OutDir)
$bin = Join-Path $llama "build\bin"
New-Item -ItemType Directory -Force $out | Out-Null

Get-ChildItem $bin -Filter *.dll | Copy-Item -Destination $out -Force

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vcvars = $null
if (Test-Path $vswhere) {
    $inst = (& $vswhere -latest -products * -property installationPath | Select-Object -First 1)
    if ($inst) { $vcvars = Join-Path $inst "VC\Auxiliary\Build\vcvars64.bat" }
}
if (-not $vcvars -or -not (Test-Path $vcvars)) { throw "vcvars64.bat not found (install Visual Studio Build Tools)" }

$src = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "..\native\dory_engine.cpp"))
$compile = "call `"$vcvars`" >nul && cl /nologo /O2 /EHsc /MD /std:c++17 /I `"$llama\include`" /I `"$llama\ggml\include`" /LD `"$src`" /Fe:`"$out\dory_engine.dll`" /Fo:`"$out\dory_engine.obj`" /link `"$llama\build\src\llama.lib`""
cmd /c $compile
if ($LASTEXITCODE -ne 0) { throw "shim compilation failed" }
Remove-Item "$out\dory_engine.obj", "$out\dory_engine.lib", "$out\dory_engine.exp" -ErrorAction SilentlyContinue
Write-Host "built $out\dory_engine.dll"
