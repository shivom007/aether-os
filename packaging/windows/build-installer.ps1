param(
    [string]$Version = "0.1.0",
    [string]$CertThumbprint = $env:WINDOWS_SIGN_THUMBPRINT,
    [switch]$AllowUnsigned,
    [switch]$AllowUntrustedRoot
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$OutDir = Join-Path $RepoRoot "dist\windows"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

if (-not $CertThumbprint -and -not $AllowUnsigned) {
    throw "Windows release packaging requires Authenticode signing (-CertThumbprint or env:WINDOWS_SIGN_THUMBPRINT). Pass -AllowUnsigned strictly for local unsigned dev testing."
}

function Resolve-SignTool {
    $cmd = Get-Command signtool -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $sdkRoot = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    if (Test-Path $sdkRoot) {
        $found = Get-ChildItem $sdkRoot -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match "\\x64\\signtool\.exe$" } |
            Sort-Object FullName -Descending |
            Select-Object -First 1
        if ($found) { return $found.FullName }
    }
    throw "signtool.exe not found on PATH or under Windows Kits 10 SDK."
}

function Resolve-WixTool {
    $cmd = Get-Command wix -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $dotnetWix = Join-Path $env:USERPROFILE ".dotnet\tools\wix.exe"
    if (Test-Path $dotnetWix) { return $dotnetWix }
    return $null
}

function Invoke-SignAndVerify {
    param([string]$SigntoolExe, [string]$Thumbprint, [string[]]$Files, [switch]$SelfSignedAllowed)
    & $SigntoolExe sign /fd SHA256 /sha1 $Thumbprint /tr http://timestamp.digicert.com /td SHA256 @Files
    if ($LASTEXITCODE -ne 0) { throw "signtool signing failed ($LASTEXITCODE)" }
    & $SigntoolExe verify /pa @Files
    if ($LASTEXITCODE -ne 0) {
        if (-not $SelfSignedAllowed) {
            throw "signtool Authenticode chain verification failed ($LASTEXITCODE)"
        }
        foreach ($f in $Files) {
            $sig = Get-AuthenticodeSignature -FilePath $f
            if ($sig.Status -eq "NotSigned" -or $sig.Status -eq "HashMismatch") {
                throw "Authenticode signature integrity failed on ${f}: $($sig.Status)"
            }
            if (-not $sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne $Thumbprint) {
                throw "Authenticode signer thumbprint mismatch on $f"
            }
            Write-Warning "$f signed with local self-signed cert ($Thumbprint); chain root not yet trusted in Windows Root store (Status=$($sig.Status))."
        }
        $global:LASTEXITCODE = 0
    }
}

Push-Location $RepoRoot
try {
    Write-Host "==> Building release binaries (aether-desktop & aether-cli)..."
    cargo build --release -p aether-desktop -p aether-engine --bin aether-desktop --bin aether-cli
    if ($LASTEXITCODE -ne 0) { throw "Cargo release build failed" }

    $DesktopExe = Join-Path $RepoRoot "target\release\aether-desktop.exe"
    $CliExe = Join-Path $RepoRoot "target\release\aether-cli.exe"
    $SigntoolExe = $null

    if ($CertThumbprint) {
        $SigntoolExe = Resolve-SignTool
        Write-Host "==> Signing executables with Authenticode thumbprint $CertThumbprint..."
        Invoke-SignAndVerify -SigntoolExe $SigntoolExe -Thumbprint $CertThumbprint -Files @($DesktopExe, $CliExe) -SelfSignedAllowed:$AllowUntrustedRoot
    } else {
        Write-Warning "Building UNSIGNED development executables due to -AllowUnsigned."
    }

    $WixExe = Resolve-WixTool
    if ($WixExe) {
        $MsiOut = Join-Path $OutDir "aether-os-$Version-x86_64.msi"
        & $WixExe build (Join-Path $PSScriptRoot "aether-os.wxs") `
            -d ProductVersion=$Version `
            -d DesktopExePath=$DesktopExe `
            -d CliExePath=$CliExe `
            -o $MsiOut
        if ($LASTEXITCODE -ne 0) { throw "WiX MSI build failed" }
        if ($CertThumbprint -and (Test-Path $MsiOut)) {
            Invoke-SignAndVerify -SigntoolExe $SigntoolExe -Thumbprint $CertThumbprint -Files @($MsiOut) -SelfSignedAllowed:$AllowUntrustedRoot
        }
        (Get-FileHash $MsiOut -Algorithm SHA256).Hash.ToLowerInvariant() | Out-File "$MsiOut.sha256" -Encoding ascii
        Write-Host "==> Built MSI installer: $MsiOut"
    } else {
        Write-Warning "WiX v4 ('wix') not found; skipping MSI build and copying standalone release executables to $OutDir."
    }

    Copy-Item $DesktopExe $OutDir -Force
    Copy-Item $CliExe $OutDir -Force
    (Get-FileHash (Join-Path $OutDir "aether-desktop.exe") -Algorithm SHA256).Hash.ToLowerInvariant() |
        Out-File (Join-Path $OutDir "aether-desktop.exe.sha256") -Encoding ascii
    (Get-FileHash (Join-Path $OutDir "aether-cli.exe") -Algorithm SHA256).Hash.ToLowerInvariant() |
        Out-File (Join-Path $OutDir "aether-cli.exe.sha256") -Encoding ascii
}
finally {
    Pop-Location
}
