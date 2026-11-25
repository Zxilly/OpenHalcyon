param(
    [Parameter(Mandatory)][string]$BaseApk,
    [Parameter(Mandatory)][string]$OutputApk,
    [Parameter(Mandatory)][string]$Keystore,
    [Parameter(Mandatory)][string]$KeyAlias,
    [string]$AndroidSdk = "$env:LOCALAPPDATA/Android/Sdk",
    [string]$ApkTool = 'apktool',
    [string]$BuildToolsVersion = '36.0.0',
    [switch]$DiagnosticStandardCrittercism,
    [switch]$EnableReplayHttpApi
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
function Invoke-Checked {
    param([string]$Command, [string[]]$Arguments)
    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Command failed with code $LASTEXITCODE" }
}

$base = (Resolve-Path -LiteralPath $BaseApk).Path
$key = (Resolve-Path -LiteralPath $Keystore).Path
$output = [IO.Path]::GetFullPath($OutputApk)
if (Test-Path -LiteralPath $output) { throw 'Choose a fresh APK output path.' }
$baseline = '4332C5FBB2D36A1896E41E4ACBBEDD8B2156686EC686020A207DF5F0594D109F'
if ((Get-FileHash -LiteralPath $base).Hash -ne $baseline) {
    throw 'The base APK is not the supported CE 4.13.4 LAN package.'
}
if (-not $env:OH_ANDROID_KEYSTORE_PASS -or -not $env:OH_ANDROID_KEY_PASS) {
    throw 'Provide the existing signing credentials through OH_ANDROID_KEYSTORE_PASS and OH_ANDROID_KEY_PASS.'
}
$tools = Join-Path $AndroidSdk "build-tools/$BuildToolsVersion"
$platform = Join-Path $AndroidSdk 'platforms/android-34/android.jar'
$signer = Join-Path $tools 'apksigner.bat'
function Read-Signer {
    param([string]$Apk)
    $report = & $signer verify --print-certs $Apk
    if ($LASTEXITCODE -ne 0) { throw 'APK signature verification failed.' }
    $digests = @($report | Select-String '^Signer #\d+ certificate SHA-256 digest: (\S+)$' |
        ForEach-Object { $_.Matches[0].Groups[1].Value })
    if ($digests.Count -ne 1) { throw 'Expected one verified APK signer.' }
    $digests[0]
}
$originalSigner = Read-Signer $base
$work = Join-Path ([IO.Path]::GetTempPath()) ("oh-ce-picker-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
$decoded = Join-Path $work 'decoded'
$classes = Join-Path $work 'classes'
$dex = Join-Path $work 'dex'
$unsigned = Join-Path $work 'unsigned.apk'
$merged = Join-Path $work 'merged.apk'
$aligned = Join-Path $work 'aligned.apk'
$signed = Join-Path $work 'signed.apk'
try {
    Invoke-Checked $ApkTool @('d', '-o', $decoded, $base)
    Invoke-Checked 'python' @((Join-Path $PSScriptRoot 'overlay.py'), 'notification', $decoded)
    Invoke-Checked 'python' @((Join-Path $PSScriptRoot 'overlay.py'), 'game-replay-entry', $decoded)
    Invoke-Checked 'python' @((Join-Path $PSScriptRoot 'overlay.py'), 'manifest', $decoded)
    New-Item -ItemType Directory -Path $classes,$dex | Out-Null
    $sources = @(Get-ChildItem (Join-Path $PSScriptRoot 'src') -Filter '*.java' -Recurse |
        ForEach-Object FullName)
    $config = Join-Path $work 'ReplayHttpBuild.java'
    $enabled = $EnableReplayHttpApi.IsPresent.ToString().ToLowerInvariant()
    [IO.File]::WriteAllText($config, "package org.openhalcyon.replay; final class ReplayHttpBuild { static final boolean ENABLED = $enabled; }")
    $sources += $config
    Invoke-Checked 'javac' (@('--release', '8', '-encoding', 'UTF-8', '-classpath', $platform, '-d', $classes) + $sources)
    $classFiles = @(Get-ChildItem $classes -Filter '*.class' -Recurse | ForEach-Object FullName)
    Invoke-Checked (Join-Path $tools 'd8.bat') (@('--min-api', '21', '--lib', $platform, '--output', $dex) + $classFiles)
    Invoke-Checked $ApkTool @('b', '-o', $unsigned, $decoded)
    $roundtrip = Join-Path $work 'roundtrip'
    Invoke-Checked $ApkTool @('d', '--no-res', '-o', $roundtrip, $unsigned)
    Invoke-Checked 'python' @((Join-Path $PSScriptRoot 'overlay.py'), 'verify-smali', $decoded, $roundtrip)
    $dexOperation = 'dex'
    if ($DiagnosticStandardCrittercism) { $dexOperation = 'dex-standard-crittercism' }
    Invoke-Checked 'python' @((Join-Path $PSScriptRoot 'overlay.py'), $dexOperation, $base, $unsigned, (Join-Path $dex 'classes.dex'), $merged)
    Invoke-Checked (Join-Path $tools 'zipalign.exe') @('-f', '4', $merged, $aligned)
    Invoke-Checked $signer @('sign', '--ks', $key, '--ks-key-alias', $KeyAlias,
        '--ks-pass', 'env:OH_ANDROID_KEYSTORE_PASS', '--key-pass', 'env:OH_ANDROID_KEY_PASS',
        '--out', $signed, $aligned)
    if ((Read-Signer $signed) -ne $originalSigner) { throw 'Original APK signer did not match the signing key.' }
    Invoke-Checked (Join-Path $tools 'zipalign.exe') @('-c', '4', $signed)
    [IO.File]::Copy($signed, $output, $false)
    Get-FileHash -LiteralPath $output
} finally {
    $verified = [IO.Path]::GetFullPath($work)
    $temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
    if ((Split-Path -Parent $verified).TrimEnd('/', '\') -ne $temp.TrimEnd('/', '\') -or
        (Split-Path -Leaf $verified) -notmatch '^oh-ce-picker-[0-9a-f]{32}$') {
        throw 'Could not verify the temporary build directory.'
    }
    Remove-Item -LiteralPath $verified -Recurse -Force
}
