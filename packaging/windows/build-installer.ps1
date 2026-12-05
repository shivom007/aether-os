param(
    [string]$Version = "0.1.0",
    [string]$CertThumbprint = $env:WINDOWS_SIGN_THUMBPRINT
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$OutDir = Join-Path $RepoRoot "dist\windows"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Push-Location $RepoRoot
try {
    Write-Host "==> Building release binaries (aether-desktop & aether-cli)..."
    cargo build --release -p aether-desktop -p aether-engine --bin aether-desktop --bin aether-cli
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }

    $DesktopExe = Join-Path $RepoRoot "target\release\aether-desktop.exe"
    $CliExe = Join-Path $RepoRoot "target\release\aether-cli.exe"

    if ($CertThumbprint) {
        Write-Host "==> Signing executables with Authenticode thumbprint $CertThumbprint..."
        signtool sign /fd SHA256 /sha1 $CertThumbprint /tr http://timestamp.digicert.com /td SHA256 $DesktopExe $CliExe
    }

    if (Get-Command wix -ErrorAction SilentlyContinue) {
        $MsiOut = Join-Path $OutDir "aether-os-$Version-x86_64.msi"
        wix build (Join-Path $PSScriptRoot "aether-os.wxs") `
            -d ProductVersion=$Version `
            -d DesktopExePath=$DesktopExe `
            -d CliExePath=$CliExe `
            -o $MsiOut
        if ($CertThumbprint -and (Test-Path $MsiOut)) {
            signtool sign /fd SHA256 /sha1 $CertThumbprint /tr http://timestamp.digicert.com /td SHA256 $MsiOut
        }
        (Get-FileHash $MsiOut -Algorithm SHA256).Hash | Out-File "$MsiOut.sha256" -Encoding ascii
        Write-Host "==> Built MSI installer: $MsiOut"
    } else {
        Write-Warning "WiX v4 ('wix') not found on PATH; copying standalone release executables to $OutDir."
        Copy-Item $DesktopExe $OutDir -Force
        Copy-Item $CliExe $OutDir -Force
        (Get-FileHash (Join-Path $OutDir "aether-desktop.exe") -Algorithm SHA256).Hash.ToLowerInvariant() |
            Out-File (Join-Path $OutDir "aether-desktop.exe.sha256") -Encoding ascii
        (Get-FileHash (Join-Path $OutDir "aether-cli.exe") -Algorithm SHA256).Hash.ToLowerInvariant() |
            Out-File (Join-Path $OutDir "aether-cli.exe.sha256") -Encoding ascii
    }
}
finally {
    Pop-Location
}
