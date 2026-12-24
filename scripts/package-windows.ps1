<#
.SYNOPSIS
    Build RoughCut for Windows into dist\: a self-contained folder, a .zip of it, and an installer.

.DESCRIPTION
    Run from a PowerShell prompt on Windows with Rust (MSVC toolchain) installed:

        powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1

    Produces:
        dist\RoughCut\                              RoughCut.exe, ffmpeg.exe, ffprobe.exe
        dist\RoughCut-<version>-windows-x64.zip     the same folder, zipped
        dist\RoughCut-<version>-windows-x64-setup.exe
                                                    installer with Start menu entry, uninstaller and
                                                    the .roughcut file association (needs Inno Setup 6)

.PARAMETER FfmpegDir
    Folder holding the ffmpeg.exe and ffprobe.exe to ship. Defaults to $env:FFMPEG_DIR, then to the
    ffmpeg.exe on PATH. Any .dll files beside them (a "shared" build) are copied too.

.PARAMETER NoFfmpeg
    Leave FFmpeg out; the app then needs it on PATH where it runs.

.PARAMETER NoInstaller
    Skip the installer even if Inno Setup is present.
#>
param(
    [string]$FfmpegDir = $env:FFMPEG_DIR,
    [switch]$NoFfmpeg,
    [switch]$NoInstaller
)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

$Name = 'RoughCut'
$Version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$Root = (Get-Location).Path
$Stage = Join-Path $Root "dist\$Name"
$Zip = Join-Path $Root "dist\$Name-$Version-windows-x64.zip"
$SetupName = "$Name-$Version-windows-x64-setup"

Write-Host "==> Building $Name $Version"
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }

Write-Host "==> Assembling dist\$Name"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force $Stage | Out-Null
Copy-Item 'target\release\roughcut.exe' (Join-Path $Stage "$Name.exe")
Copy-Item 'assets\icon.ico' $Stage

# FFmpeg: RoughCut looks beside its own executable first.
$Gpl = $false
if ($NoFfmpeg) {
    Write-Host '==> FFmpeg not bundled; the app will use the FFmpeg on PATH where it runs'
} else {
    $Ffmpeg = $null
    if ($FfmpegDir) {
        $Ffmpeg = Join-Path $FfmpegDir 'ffmpeg.exe'
    } else {
        $Found = Get-Command ffmpeg.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($Found) { $Ffmpeg = $Found.Source }
    }
    if (-not $Ffmpeg -or -not (Test-Path $Ffmpeg)) {
        throw 'ffmpeg.exe not found. Pass -FfmpegDir <folder with ffmpeg.exe and ffprobe.exe>, or -NoFfmpeg to leave it out.'
    }
    $Dir = Split-Path -Parent $Ffmpeg
    $Ffprobe = Join-Path $Dir 'ffprobe.exe'
    if (-not (Test-Path $Ffprobe)) { throw "ffprobe.exe not found beside $Ffmpeg" }
    # Package managers put small launcher stubs on PATH; those cannot be shipped.
    if ((Get-Item $Ffmpeg).Length -lt 1MB) {
        throw "$Ffmpeg is a launcher stub, not FFmpeg itself. Pass -FfmpegDir with the real install folder (its bin directory)."
    }
    Copy-Item $Ffmpeg, $Ffprobe $Stage
    $Dlls = @(Get-ChildItem -Path $Dir -Filter '*.dll' -ErrorAction SilentlyContinue)
    if ($Dlls.Count -gt 0) { $Dlls | Copy-Item -Destination $Stage }
    $Gpl = [bool]((& $Ffmpeg -version) -match '--enable-gpl')
    Write-Host "==> Bundled FFmpeg from $Dir ($($Dlls.Count) DLLs)"
}

Write-Host "==> Creating $(Split-Path -Leaf $Zip)"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Stage -DestinationPath $Zip

# Installer, if Inno Setup is installed.
$Setup = $null
if (-not $NoInstaller) {
    $Iscc = Get-Command iscc.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    $Iscc = if ($Iscc) { $Iscc.Source } else {
        @("${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") |
            Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    }
    if ($Iscc) {
        Write-Host "==> Creating $SetupName.exe"
        $Iss = Join-Path ([IO.Path]::GetTempPath()) "roughcut-$PID.iss"
        @"
[Setup]
AppId={{B3F6A0C4-6E0B-4C59-9D0B-5A7C2B7B5E11}
AppName=$Name
AppVersion=$Version
AppPublisher=$Name
DefaultDirName={autopf}\$Name
DefaultGroupName=$Name
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=$Root\dist
OutputBaseFilename=$SetupName
SetupIconFile=$Root\assets\icon.ico
UninstallDisplayIcon={app}\icon.ico
ChangesAssociations=yes
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "$Stage\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{group}\$Name"; Filename: "{app}\$Name.exe"; IconFilename: "{app}\icon.ico"
Name: "{autodesktop}\$Name"; Filename: "{app}\$Name.exe"; IconFilename: "{app}\icon.ico"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\.roughcut"; ValueType: string; ValueName: ""; ValueData: "$Name.Project"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\$Name.Project"; ValueType: string; ValueName: ""; ValueData: "$Name Project"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\$Name.Project\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\icon.ico"
Root: HKA; Subkey: "Software\Classes\$Name.Project\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\$Name.exe"" ""%1"""

[Run]
Filename: "{app}\$Name.exe"; Description: "Launch $Name"; Flags: nowait postinstall skipifsilent
"@ | Set-Content -Path $Iss -Encoding UTF8
        & $Iscc /Qp $Iss
        $Code = $LASTEXITCODE
        Remove-Item -Force $Iss
        if ($Code -ne 0) { throw 'Inno Setup failed' }
        $Setup = Join-Path $Root "dist\$SetupName.exe"
    } else {
        Write-Host '==> Inno Setup 6 not found, so no installer was made (winget install JRSoftware.InnoSetup)'
    }
}

Write-Host ''
Write-Host 'Done:'
Write-Host "  dist\$Name\"
Write-Host "  $(Split-Path -Leaf $Zip) ($([math]::Round((Get-Item $Zip).Length / 1MB)) MB)"
if ($Setup) { Write-Host "  $SetupName.exe ($([math]::Round((Get-Item $Setup).Length / 1MB)) MB)" }
if ($Gpl) {
    Write-Host "The bundled FFmpeg is a GPL build. Sharing this app means meeting the GPL's terms for FFmpeg;"
    Write-Host 'pass -FfmpegDir with an LGPL build to avoid that.'
}
Write-Host 'Not code-signed: Windows SmartScreen will warn on other PCs until the .exe files are signed.'
