; Keep this ID stable across preview updates. Data lives outside {app}.
[Setup]
AppId={{A149F879-0019-4B92-B86F-169995A72175}
AppName=Synap Preview
AppVersion={#AppVersion}
AppPublisher=VilinkoStudio
AppPublisherURL=https://github.com/VilinkoStudio/synap-next
VersionInfoVersion={#FileVersion}
VersionInfoProductTextVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\Synap Preview
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
MinVersion=10.0.19041
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile={#PublishDir}\Assets\Synap.ico
UninstallDisplayIcon={app}\Synap.exe
OutputBaseFilename={#SetupName}
OutputDir={#PackageDir}
WizardStyle=modern
Compression=lzma2/fast
SolidCompression=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zhcn"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#PublishDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\Synap Preview"; Filename: "{app}\Synap.exe"; WorkingDir: "{app}"
Name: "{userdesktop}\Synap Preview"; Filename: "{app}\Synap.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\Synap.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,Synap Preview}"; Flags: nowait postinstall skipifsilent
