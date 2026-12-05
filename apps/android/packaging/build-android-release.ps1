#!/usr/bin/env pwsh
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
$androidDir = Join-Path $repoRoot "apps\android"
$outDir = Join-Path $repoRoot "dist\android"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

if (-not $env:JAVA_HOME -and (Test-Path "C:\Program Files\Android\Android Studio\jbr")) {
    $env:JAVA_HOME = "C:\Program Files\Android\Android Studio\jbr"
}
if (-not $env:NDK_HOME) {
    $defaultNdk = Join-Path $env:LOCALAPPDATA "Android\Sdk\ndk\30.0.14904198"
    if (Test-Path $defaultNdk) { $env:NDK_HOME = $defaultNdk }
}

Push-Location $androidDir
try {
    & .\gradlew.bat :app:testDebugUnitTest :app:assembleRelease --no-daemon
    if ($LASTEXITCODE -ne 0) { throw "Gradle Android release build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$apkDir = Join-Path $androidDir "app\build\outputs\apk\release"
Get-ChildItem -Path $apkDir -Filter "*.apk" | ForEach-Object {
    Copy-Item $_.FullName -Destination (Join-Path $outDir $_.Name) -Force
    $hash = (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$hash  $($_.Name)" | Out-File -FilePath (Join-Path $outDir "$($_.Name).sha256") -Encoding utf8
}
Write-Host "Android release artifacts copied to $outDir"
