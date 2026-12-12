param(
    [string] $Binaries = "target/release",
    [string] $Output = "dist",
    [ValidateSet("x64", "arm64")] [string] $Architecture = "x64",
    [string] $Wix = "wix"
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "../..")).Path
$Binaries = (Resolve-Path $Binaries).Path
$Output = (New-Item -ItemType Directory -Path $Output -Force).FullName
foreach ($File in @("drift.exe", "drift-browser-host.exe")) {
    if (-not (Test-Path -LiteralPath (Join-Path $Binaries $File) -PathType Leaf)) {
        throw "Missing $File in $Binaries."
    }
}

$VersionPattern = '(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+)"\r?$'
$Cargo = Get-Content -Raw -LiteralPath (Join-Path $Root "Cargo.toml")
$Match = [regex]::Match($Cargo, $VersionPattern)
if (-not $Match.Success) {
    throw "Cargo.toml must specify a three-part workspace version for MSI."
}
$Version = $Match.Groups[1].Value
$Temporary = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("drift-msi-" + [guid]::NewGuid()))
try {
    & python (Join-Path $Root "browser/package.py") windows-manifests $Temporary.FullName
    if ($LASTEXITCODE -ne 0) {
        throw "Could not generate browser host manifests."
    }

    $Installer = Join-Path $Output "drift-$Version-$Architecture.msi"
    $WixArguments = @(
        "build", (Join-Path $PSScriptRoot "Drift.wxs"), "-arch", $Architecture,
        "-d", "BinaryDir=$Binaries", "-d", "ManifestDir=$($Temporary.FullName)",
        "-d", "ProductVersion=$Version", "-d", "LicenseFile=$(Join-Path $Root 'LICENSE')",
        "-o", $Installer
    )
    & $Wix @WixArguments | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "WiX failed to build the installer."
    }
    Write-Output $Installer
} finally {
    Remove-Item -LiteralPath $Temporary.FullName -Recurse -Force
}
