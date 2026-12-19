#Requires -Version 7.3
[CmdletBinding()]
param(
    [string]$Compiler = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    [switch]$PortableOnly
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$revision = git -C $root rev-parse --short=10 HEAD
$versionLine = (Select-String -Path "$root/client/pubspec.yaml" -Pattern '^version:').Line
if ($versionLine -notmatch '^version:\s+((\d+\.\d+\.\d+)(?:-[\w.-]+)?)') {
    throw 'Missing client version in client/pubspec.yaml'
}
$version = $Matches[1]
$fileVersion = "$($Matches[2]).0"
$name = "Synap-WinUI-$version-win-x64-$revision"
# A new directory ensures old DLLs or a prior build cannot enter the package.
$output = New-Item -ItemType Directory -Path "$root/target/windows-preview/$revision-$([guid]::NewGuid().ToString('N').Substring(0,8))" -Force
$publish = Join-Path $output.FullName 'app'

dotnet publish "$root/client-windows/Synap.Desktop" -c Release -r win-x64 --self-contained true -o $publish `
    -p:DebugSymbols=false -p:DebugType=None -p:Version=$version -p:SourceRevisionId=$revision

# Use the redistributable x64 CRT from Visual Studio for app-local deployment.
$crt = Get-ChildItem "$env:ProgramFiles/Microsoft Visual Studio/*/*/VC/Redist/MSVC/*/x64/Microsoft.VC*.CRT" -Directory |
    Sort-Object { [version]$_.Parent.Parent.Name } -Descending | Select-Object -First 1
if (!$crt) { throw 'Install the Visual Studio MSVC x64 redistributable files.' }
Copy-Item "$($crt.FullName)/*.dll" -Destination $publish
foreach ($file in 'Synap.exe','Synap.dll','Synap.Client.dll','synap_native.dll','Synap.pri','App.xbf',
    'MainWindow.xbf','WorkspaceView.xbf','Microsoft.UI.Xaml.dll','Assets/Synap.ico','coreclr.dll',
    'hostfxr.dll','vcruntime140.dll','msvcp140.dll') {
    if (!(Test-Path -LiteralPath "$publish/$file" -PathType Leaf)) { throw "Missing $file" }
}

$zip = Join-Path $output.FullName "$name-Portable.zip"
[IO.Compression.ZipFile]::CreateFromDirectory($publish, $zip)
$files = @($zip)
if (!$PortableOnly) {
    # The portable 6.7.4 compiler does not ship this translation.
    $chinese = Join-Path $output.FullName 'ChineseSimplified.isl'
    Invoke-WebRequest 'https://raw.githubusercontent.com/jrsoftware/issrc/6ef32198ef1f7b7b375cd4b6b90896c2a58eb4c2/Files/Languages/ChineseSimplified.isl' -OutFile $chinese
    if ((Get-FileHash $chinese -Algorithm SHA256).Hash -ne 'E0B0B350E2245F3C5E65586DFE43D574F6E7F06F2261149ABA284954B3FC9A8D') {
        throw 'Unexpected Inno Setup language file checksum'
    }
    $setup = Join-Path $output.FullName "$name-Setup.exe"
    & $Compiler /Qp "/DPublishDir=$publish" "/DPackageDir=$($output.FullName)" "/DSetupName=$name-Setup" `
        "/DAppVersion=$version+$revision" "/DFileVersion=$fileVersion" "/DChineseFile=$chinese" "$PSScriptRoot/Synap.iss"
    if (!(Test-Path -LiteralPath $setup -PathType Leaf)) { throw "Missing $setup" }
    $files += $setup
}

foreach ($file in $files) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    Write-Host "$file  SHA256 $hash"
    if ($env:GITHUB_STEP_SUMMARY) {
        "- $([IO.Path]::GetFileName($file)) · SHA256 $hash" >> $env:GITHUB_STEP_SUMMARY
    }
}
if ($env:GITHUB_OUTPUT) {
    "portable=$zip" >> $env:GITHUB_OUTPUT
    "installer=$setup" >> $env:GITHUB_OUTPUT
}
