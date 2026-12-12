param(
    [string] $Binary = "target/release/drift.exe",
    [string] $Output = "dist",
    [ValidateSet("x64", "arm64")] [string] $Architecture = "x64"
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "../..")).Path
$Binary = (Resolve-Path -LiteralPath $Binary).Path
$Output = (New-Item -ItemType Directory -Path $Output -Force).FullName
$Cargo = Get-Content -Raw -LiteralPath (Join-Path $Root "Cargo.toml")
$Version = [regex]::Match($Cargo, '(?m)^version = "([0-9]+\.[0-9]+\.[0-9]+)"\r?$')
if (-not $Version.Success) {
    throw "Cargo.toml must specify a three-part workspace version."
}

$Archive = Join-Path $Output "drift-$($Version.Groups[1].Value)-$Architecture-portable.zip"
$Staging = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("drift-portable-" + [guid]::NewGuid()))
try {
    Copy-Item -LiteralPath $Binary -Destination (Join-Path $Staging.FullName "drift.exe")
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot "Drift Portable.cmd") -Destination $Staging.FullName
    Copy-Item -LiteralPath (Join-Path $Root "LICENSE") -Destination $Staging.FullName
    Compress-Archive -Path (Join-Path $Staging.FullName "*") -DestinationPath $Archive -Force
    Write-Output $Archive
} finally {
    Remove-Item -LiteralPath $Staging.FullName -Recurse -Force
}
