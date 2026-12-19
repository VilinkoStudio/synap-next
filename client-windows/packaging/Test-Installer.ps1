#Requires -Version 7.3
param([Parameter(Mandatory)][string]$Installer)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Installer lifecycle checks require a disposable GitHub-hosted Windows runner.'
}
$testRoot = [IO.Directory]::CreateTempSubdirectory('Synap-Installer-').FullName
$installDir = Join-Path $testRoot 'Synap Preview'
$env:SYNAP_WINDOWS_PROFILE = Join-Path $testRoot 'Profile'
$env:SYNAP_WINDOWS_VAULT = Join-Path $testRoot 'Vault'
$vaultFile = Join-Path $env:SYNAP_WINDOWS_VAULT 'vault.json'

function Invoke-SynapSetup([string]$File, [string]$Options) {
    $process = Start-Process -FilePath $File -ArgumentList "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART $Options" -WindowStyle Hidden -PassThru
    if (!$process.WaitForExit(120000) -or $process.ExitCode -ne 0) {
        throw "Setup failed or timed out: $File"
    }
}

Invoke-SynapSetup $Installer ('/DIR="{0}" /LANG=zhcn' -f $installDir)
$app = Start-Process -FilePath "$installDir/Synap.exe" -WindowStyle Hidden -PassThru
try {
    $deadline = [DateTime]::UtcNow.AddSeconds(45)
    while (!(Test-Path -LiteralPath $vaultFile)) {
        if ($app.HasExited -or [DateTime]::UtcNow -gt $deadline) {
            throw "Installed client did not create a vault. Exit code: $($app.ExitCode)"
        }
        Start-Sleep -Milliseconds 300
    }
    Start-Sleep -Seconds 2
    if ($app.HasExited) { throw "Client exited during startup: $($app.ExitCode)" }
} finally {
    if (!$app.HasExited -and (!$app.CloseMainWindow() -or !$app.WaitForExit(10000))) {
        $app.Kill()
        $app.WaitForExit()
    }
}
$original = (Get-FileHash $vaultFile).Hash
# A second install must reuse the registered directory, including spaces.
Invoke-SynapSetup $Installer '/LANG=en'
if (!(Test-Path "$installDir/synap_native.dll") -or @(Get-ChildItem "$installDir/unins*.exe").Count -ne 1) {
    throw 'Expected a single installation after reinstalling'
}
Invoke-SynapSetup "$installDir/unins000.exe" ''
if ((Test-Path "$installDir/Synap.exe") -or (Get-FileHash $vaultFile).Hash -ne $original) {
    throw 'Uninstall left the executable behind or changed vault metadata'
}
Write-Host 'Install, launch, reinstall and uninstall passed. Vault metadata preserved.'
