param(
    [string]$BuildDirectory='build/runtime-ninja',
    [string]$V8Root='build/v8-sdk/versions/15.4.68/v8',
    [ValidateRange(1,20)][int]$Repeat=1,
    [string]$Python='build/visit315/Scripts/python.exe',
    [string[]]$VerifyPython=@(),
    [switch]$Wheel
)
$ErrorActionPreference='Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $options = @('--build-directory', $BuildDirectory, '--v8-root', $V8Root, '--repeat', $Repeat)
    if ($Wheel) {
        $options += '--wheel'
        foreach ($exe in $VerifyPython) { $options += '--verify-python', $exe }
    }
    & $Python tools/verify_native.py @options
    if ($LASTEXITCODE) { throw 'Build or verification failed' }
} finally { Pop-Location }
