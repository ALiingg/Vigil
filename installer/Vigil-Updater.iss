#define MyAppName "Vigil"
#define MyAppVersion "0.2.5"
#define MyAppPublisher "Vigil"
#define MyAppExeName "VigilRecorder.exe"
#define LegacyExeName "Vigil.exe"

[Setup]
; Same AppId as Vigil-Setup so Windows recognizes this as an in-place upgrade,
; preserving %APPDATA%\Vigil config, recordings, shortcuts, and autostart state.
AppId={{8E7C3A14-4F92-4B8E-9D21-6C5A7F1E2026}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion} (Updater)
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\{#MyAppName}
DefaultGroupName={#MyAppName}
UsePreviousAppDir=yes
UsePreviousTasks=yes
UsePreviousGroup=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=Vigil-Update-{#MyAppVersion}
SetupIconFile=..\assets\vigil.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} {#MyAppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Zero-click one-step in-place updater UX: skip wizard pages, update binary, relaunch Vigil
DisableWelcomePage=yes
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableFinishedPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[InstallDelete]
Type: files; Name: "{app}\{#LegacyExeName}"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "Vigil 游戏高光录制与剪辑"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "Vigil 游戏高光录制与剪辑"; Check: DesktopIconExists

[Run]
Filename: "{app}\{#MyAppExeName}"; Flags: nowait skipifsilent

[Code]
function DesktopIconExists(): Boolean;
begin
  Result := FileExists(ExpandConstant('{autodesktop}\{#MyAppName}.lnk'));
end;

function InitializeSetup(): Boolean;
var
  ResultCode: Integer;
begin
  // Stop any running Vigil tray/UI process (current or legacy Vigil.exe) and wait for file handle release
  Exec('taskkill.exe', '/F /IM {#MyAppExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM {#LegacyExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(500);
  Result := True;
end;