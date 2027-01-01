#requires -Version 5.1
# Run from the installed MSI directory after closing Drift. The installed
# application authenticates the manifest. PowerShell owns the install step
# so Windows Installer never has to replace a running Drift executable.
[CmdletBinding(DefaultParameterSetName = 'Online')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Offline')]
    [string]$Manifest,
    [Parameter(Mandatory, ParameterSetName = 'Offline')]
    [string]$Installer
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Get-DriftPublisher([string]$FilePath) {
    $signature = Get-AuthenticodeSignature -LiteralPath $FilePath
    if ($signature.Status -ne 'Valid' -or $null -eq $signature.SignerCertificate) {
        throw 'Drift requires a valid Authenticode signature.'
    }
    return $signature.SignerCertificate.Thumbprint
}

$exe = Join-Path $PSScriptRoot 'drift.exe'
$publisher = Get-DriftPublisher $PSCommandPath
if ((Get-DriftPublisher $exe) -ne $publisher) {
    throw 'The application and update script have different publishers.'
}
$local = [Environment]::GetFolderPath('LocalApplicationData')
if ($PSScriptRoot -ne (Join-Path $local 'DriftApp') -or $local -ne $env:LOCALAPPDATA) {
    throw 'Run this script from the per-user Drift installation.'
}
$data = Join-Path $local 'Drift'
$updates = Join-Path $data 'updates'
$null = [IO.Directory]::CreateDirectory($updates)
$lock = [IO.File]::Open((Join-Path $data 'queue.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
try {
    $stage = Join-Path $updates ([Guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $stage
    $arguments = @('update', 'stage', $stage)
    if ($PSCmdlet.ParameterSetName -eq 'Offline') {
        $arguments += @((Get-Item -LiteralPath $Manifest).FullName, (Get-Item -LiteralPath $Installer).FullName)
    }
    $result = & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw 'Drift could not stage this release.' }
    $receipt = ConvertFrom-Json -InputObject $result
    $msi = Join-Path $stage 'Drift.msi'
    # Deny writes and deletion from this final check through installation.
    $file = [IO.File]::Open($msi, 'Open', 'Read', 'Read')
    try {
        $digest = (Get-FileHash -Algorithm SHA256 -InputStream $file).Hash
        if ($digest -ne $receipt.sha256 -or (Get-DriftPublisher $msi) -ne $publisher) {
            throw 'The MSI or its publisher does not match the verified update.'
        }
        if ([DateTimeOffset]::UtcNow.ToUnixTimeSeconds() -ge $receipt.expires) {
            throw 'The release expired before installation.'
        }
        $service = Join-Path ([Environment]::SystemDirectory) 'msiexec.exe'
        $process = Start-Process -FilePath $service -ArgumentList "/i `"$msi`" /qn /norestart" -Wait -PassThru
        if ($process.ExitCode -ne 0) {
            throw "Windows Installer returned $($process.ExitCode). Check the installation before restarting."
        }
    } finally {
        $file.Dispose()
    }
    if ((Get-DriftPublisher $exe) -ne $publisher) {
        throw 'Unexpected publisher after installation.'
    }
    $version = & $exe --version
    if ($LASTEXITCODE -ne 0 -or $version -ne "Drift $($receipt.version)") {
        throw 'The installed version does not match the release.'
    }
    [IO.File]::WriteAllText((Join-Path $updates 'last-good'), $msi)
} finally {
    $lock.Dispose()
}
Start-Process -FilePath $exe -WorkingDirectory $PSScriptRoot
