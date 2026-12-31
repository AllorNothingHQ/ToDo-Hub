; The Windows installer, built with Inno Setup 6:
;   ISCC /DVersion=0.1.0 /DSource=<full path of todo-hub-app.exe> installer\todo-hub.iss
; It installs for the current user only and asks for no administrator rights. The data folder
; (%LOCALAPPDATA%\ToDo-Hub) is not the program folder and stays unless the person says otherwise.

#ifndef Version
  #error Pass /DVersion=
#endif
#ifndef Source
  #error Pass /DSource=
#endif
; The same as "identifier" in crates/desktop/tauri.conf.json.
#define AppId "io.github.allornothinghq.todo-hub"
#define Exe "todo-hub-app.exe"

[Setup]
AppId={#AppId}
AppName=ToDo-Hub
AppVersion={#Version}
AppVerName=ToDo-Hub {#Version}
AppPublisher=AllorNothingHQ
AppPublisherURL=https://github.com/AllorNothingHQ/ToDo-Hub
VersionInfoVersion={#Version}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DefaultDirName={localappdata}\Programs\ToDo-Hub
DisableDirPage=no
DisableProgramGroupPage=yes
CloseApplications=no
LicenseFile=..\LICENSE
SetupIconFile=..\crates\desktop\icons\icon.ico
UninstallDisplayIcon={app}\{#Exe}
OutputDir=..\dist
OutputBaseFilename=ToDo-Hub-{#Version}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#Source}"; DestDir: "{app}"; DestName: "{#Exe}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The ID under which Windows shows the app's notifications.
Name: "{userprograms}\ToDo-Hub"; Filename: "{app}\{#Exe}"; AppUserModelID: "{#AppId}"

[Registry]
; The app writes these itself. Setup creates none of them; the uninstaller removes them.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "ToDo-Hub"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppId}"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\{#AppId}"; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\{#Exe}"; Description: "Start ToDo-Hub"; Flags: nowait postinstall skipifsilent

[Code]
var
  DeleteData: Boolean;

function DataFolder: String;
begin
  Result := ExpandConstant('{localappdata}\ToDo-Hub');
end;

function Running: Boolean;
begin
  Result := CheckForMutexes('{#AppId}-sim');
end;

{ Asks the running app to end, and waits up to 10 seconds for it. }
procedure QuitApp;
var
  Code, I: Integer;
  Program_: String;
begin
  Program_ := ExpandConstant('{app}\{#Exe}');
  if not Running then
    exit;
  if FileExists(Program_) then
    Exec(Program_, '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
  for I := 1 to 50 do
  begin
    if not Running then
      break;
    Sleep(200);
  end;
  Sleep(1000);
end;

{ The program folder and the data folder must not be inside one another: removing the one would
  take the other along. }
function FolderProblem: String;
var
  Chosen, Data: String;
begin
  Chosen := AddBackslash(Lowercase(ExpandConstant('{app}')));
  Data := AddBackslash(Lowercase(DataFolder));
  Result := '';
  if (Pos(Data, Chosen) = 1) or (Pos(Chosen, Data) = 1) then
    Result := 'Choose another folder. ' + DataFolder + ' holds your data.';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := FolderProblem;
  if Result <> '' then
    exit;
  QuitApp;
  if Running then
    Result := 'ToDo-Hub is still running. Quit it from its tray icon and try again.';
end;

function InitializeUninstall: Boolean;
var
  I: Integer;
begin
  DeleteData := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/DELETEDATA') = 0 then
      DeleteData := True;
  if not UninstallSilent then
    DeleteData := MsgBox('Also delete your data (to-dos, saved accounts and settings in ' +
      DataFolder + ')?' + #13#10#13#10 + 'Choose No to keep it for a later install.',
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES;
  QuitApp;
  Result := not Running;
  if not Result then
    SuppressibleMsgBox('ToDo-Hub is still running. Quit it from its tray icon and try again.',
      mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  I: Integer;
begin
  if (CurUninstallStep <> usPostUninstall) or not DeleteData then
    exit;
  { The window's browser processes can hold files for a moment. }
  for I := 1 to 20 do
  begin
    if not DirExists(DataFolder) or DelTree(DataFolder, True, True, True) then
      break;
    Sleep(500);
  end;
end;
