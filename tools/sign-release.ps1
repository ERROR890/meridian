param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(?:\.\d+|-[0-9A-Za-z.-]+)?$')][string]$Version,
    [Parameter(Mandatory)][string]$KeyPath,
    [switch]$Beta
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$zip = Join-Path $root "out\Meridian-$Version-update-win-x64.zip"
$signerRoot = Join-Path $PSScriptRoot 'signer'
$cli = Join-Path $signerRoot 'node_modules\@tauri-apps\cli'
$signer = Join-Path $signerRoot 'node_modules\@tauri-apps\cli-win32-x64-msvc\cli.win32-x64-msvc.node'
if (-not (Test-Path -LiteralPath $cli -PathType Container) -or -not (Test-Path -LiteralPath $signer -PathType Leaf)) {
    throw 'Run tools/prepare-signer.ps1 before signing.'
}
if (-not (Test-Path -LiteralPath $KeyPath -PathType Leaf)) { throw 'The signing key file was not found.' }
if (-not (Test-Path -LiteralPath $zip -PathType Leaf)) { throw 'The update ZIP was not found.' }
if (Test-Path -LiteralPath "$zip.sig") { throw 'Move the old signature aside before signing.' }
if ([Console]::IsInputRedirected) { throw 'Use an interactive terminal for the signer password prompt.' }
Push-Location $root
try {
    Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY, Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
    Remove-Item Env:TAURI_PRIVATE_KEY, Env:TAURI_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
    $password = Read-Host 'Signing key password' -AsSecureString
    if ($password.Length -eq 0) {
        $password.Dispose()
        throw 'A non-empty signing key password is required.'
    }
    $buffer = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($password)
    try {
        $env:TAURI_PRIVATE_KEY_PASSWORD = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($buffer)
        & node (Join-Path $cli 'tauri.js') signer sign -v -f $KeyPath $zip
        if ($LASTEXITCODE -ne 0) { throw 'Signing failed.' }
    } finally {
        Remove-Item Env:TAURI_PRIVATE_KEY_PASSWORD -ErrorAction SilentlyContinue
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($buffer)
        $password.Dispose()
    }
    & target\debug\examples\verify_update.exe $zip
    if ($LASTEXITCODE -ne 0) { throw 'Invalid update signature.' }
    if ($Beta) {
        python tools/package.py manifest --beta $zip "$zip.sig" out
    } else {
        python tools/package.py manifest $zip "$zip.sig" out
    }
    if ($LASTEXITCODE -ne 0) { throw 'Manifest generation failed.' }
} finally { Pop-Location }
