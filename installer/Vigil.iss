#define MyAppName "Vigil"
#define MyAppVersion "0.2.11"
#define MyAppPublisher "Vigil"
#define MyAppExeName "VigilRecorder.exe"
#define LegacyExeName "Vigil.exe"

[Setup]
AppId={{8E7C3A14-4F92-4B8E-9D21-6C5A7F1E2026}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\{#MyAppName}
DefaultGroupName={#MyAppName}
UsePreviousAppDir=yes
UsePreviousTasks=yes
DisableDirPage=auto
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=Vigil-Setup-{#MyAppVersion}
SetupIconFile=..\assets\vigil.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} {#MyAppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式 (Create a desktop shortcut)"; GroupDescription: "附加选项:"
Name: "autostart"; Description: "开机自动静默启动到托盘 (Start Vigil on Windows login)"; GroupDescription: "附加选项:"; Flags: unchecked

[InstallDelete]
Type: files; Name: "{app}\{#LegacyExeName}"

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "Vigil 游戏高光录制与剪辑"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "Vigil 游戏高光录制与剪辑"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Vigil"; ValueData: """{app}\{#MyAppExeName}"" --tray"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "立即启动 {#MyAppName} (Launch Vigil)"; Flags: nowait postinstall skipifsilent

[Code]
procedure StopRunningVigil();
var
  ResultCode, WaitStep: Integer;
  StopFlag: String;
begin
  StopFlag := ExpandConstant('{userappdata}\Vigil\.graceful_stop');
  if DirExists(ExpandConstant('{userappdata}\Vigil')) then
  begin
    SaveStringToFile(StopFlag, 'setup', False);
    for WaitStep := 0 to 13 do
    begin
      Sleep(250);
      if not FileExists(StopFlag) then
      begin
        Sleep(1200);
        Break;
      end;
    end;
    DeleteFile(StopFlag);
  end;
  Exec('taskkill.exe', '/F /IM {#MyAppExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM {#LegacyExeName}', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function InitializeSetup(): Boolean;
begin
  // Stop any running Vigil instance (current or legacy Vigil.exe) before replacing files
  StopRunningVigil();
  Sleep(450);
  Result := True;
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningVigil();
  Result := True;
end;