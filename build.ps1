param(
    [string]$BuildDirectory='build/runtime',
    [string]$V8Root='build/v8-sdk/versions/15.4.68/v8',
    [ValidateRange(1,20)][int]$Repeat=1,
    [string]$Python='build/visit315/Scripts/python.exe',
    [string[]]$VerifyPython=@(),
    [switch]$Wheel
)
$ErrorActionPreference='Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    & tools/verify.ps1 -V8Root $V8Root -BuildDirectory $BuildDirectory -Repeat $Repeat
    if ($Wheel) {
        $checks = @('--verify-python', $Python)
        foreach ($exe in $VerifyPython) { $checks += '--verify-python', $exe }
        & $Python tools/build_python.py --sdk "$BuildDirectory/sdk" --build $BuildDirectory @checks
        if ($LASTEXITCODE) { throw 'Wheel build or verification failed' }
    }
} finally { Pop-Location }
