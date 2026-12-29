# Production SDK and installed C++ client check. No second V8 build.
param(
    [string]$BuildDirectory='build/runtime-ninja',
    [string]$V8Root='build/v8-sdk/versions/15.4.68/v8',
    [string]$CargoDirectory,
    [ValidateRange(1,20)][int]$Repeat=1
)
$ErrorActionPreference='Stop'
$rootPath=Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $rootPath
try {
    $options = @('--build-directory', $BuildDirectory, '--v8-root', $V8Root, '--repeat', $Repeat)
    if ($CargoDirectory) { $options += '--cargo-directory', $CargoDirectory }
    & python tools/verify_native.py @options
    if ($LASTEXITCODE) { throw 'Native SDK verification failed' }
} finally { Pop-Location }
