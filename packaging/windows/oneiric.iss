; Per-user installer for oneiric (Inno Setup 6). Build it with
; packaging/windows/build-installer.ps1 (or `just installer`), which passes:
;   /DAppVersion=<semver>   the workspace version
;   /DSourceDir=<dir>       oneiric.exe, oneiricd.exe, oneiric-updater.exe,
;                           oneiric-launcher.exe
;   /DOutputDir=<dir>       where the setup exe goes
;
; Layout (see crates/oneiric-update/src/layout.rs):
;   {app}\oneiric-launcher.exe       shortcuts point here; it starts the current version
;   {app}\versions\<version>\        the three programs
;   {app}\version.json               written by `oneiric-updater activate`
;   {app}\updates\                   written by the updater
; No admin rights are needed or asked for, and the installer never closes or
; kills running programs: new files go into a new version directory.
;
; Before copying anything, setup runs this version's `oneiric-updater
; preinstall` (from its temp folder) and stops if the installed version is
; newer (no downgrades), if oneiric's daemon is running (it holds the lock on
; %LOCALAPPDATA%\oneiric\state\state.sqlite), or if an update is in progress.
; After copying, `oneiric-updater activate` checks the same again while it
; switches version.json, so the pointer never moves under a running daemon.
;
; Remaining gap: this path takes no database snapshot and runs no trial.
; The new daemon migrates the state the first time it starts, without a way
; back. In-place updates (oneiric-updater apply) have both.

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef SourceDir
  #error Pass /DSourceDir=<directory with the built programs>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
; Never change AppId: it ties upgrades and the uninstaller to earlier installs.
AppId={{0545E3B1-2FE6-40EA-86CA-71D3553B89ED}
AppName=oneiric
AppVersion={#AppVersion}
AppVerName=oneiric {#AppVersion}
AppPublisher=oneiric
AppPublisherURL=https://github.com/erykhad/oneiric
AppSupportURL=https://github.com/erykhad/oneiric/issues
DefaultDirName={localappdata}\Programs\oneiric
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Files go into a new version directory, so nothing that is running needs
; closing; and the installer stops nothing it did not start.
CloseApplications=no
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename=oneiric-{#AppVersion}-windows-x86_64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\oneiric-launcher.exe
UninstallDisplayName=oneiric

[Files]
Source: "{#SourceDir}\oneiric-launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiric.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiricd.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiric-updater.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\oneiric"; Filename: "{app}\oneiric-launcher.exe"; WorkingDir: "{app}"

[Run]
; version.json is switched in CurStepChanged below, where its result is checked.
Filename: "{app}\oneiric-launcher.exe"; Description: "Start oneiric"; \
  Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Everything the updater created. User data (the daemon's state directory)
; lives elsewhere and is kept.
Type: filesandordirs; Name: "{app}\versions"
Type: filesandordirs; Name: "{app}\updates"
Type: files; Name: "{app}\version.json"
Type: files; Name: "{app}\launcher-error.log"

[Code]
// What an oneiric-updater exit code from `preinstall` or `activate` means.
function UpdaterMessage(Code: Integer): String;
begin
  case Code of
    4: Result := 'A newer version of oneiric is already installed. Setup does not install ' +
         'an older version over it; uninstall oneiric first to go back.';
    5: Result := 'oneiric is running. Quit the oneiric app and its daemon (oneiricd), ' +
         'then run setup again.';
    6: Result := 'An oneiric update is in progress. Let it finish, then run setup again.';
  else
    Result := Format('oneiric-updater could not check the existing installation ' +
      '(exit code %d); see the setup log.', [Code]);
  end;
end;

// Refuse before copying anything: no downgrade, no running daemon, no
// update in flight. The new version's updater runs from setup's temp folder.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  ExtractTemporaryFile('oneiric-updater.exe');
  if not Exec(ExpandConstant('{tmp}\oneiric-updater.exe'),
      Format('preinstall --root "%s" --version {#AppVersion}', [ExpandConstant('{app}')]),
      '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Result := 'Setup could not run oneiric-updater to check the existing installation.'
  else if Code <> 0 then
  begin
    Log(Format('oneiric-updater preinstall refused (exit code %d)', [Code]));
    Result := UpdaterMessage(Code);
  end;
end;

// Point version.json at this version (the old current becomes previous) and
// prune older versions, exactly as an update does. `activate` checks again
// (a daemon may have started since PrepareToInstall) and refuses rather
// than switch under it; the copied version then stays installed but not
// current, and the user is told.
procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Msg: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  if Exec(ExpandConstant('{app}\versions\{#AppVersion}\oneiric-updater.exe'),
      Format('activate --root "%s" --version {#AppVersion}', [ExpandConstant('{app}')]),
      '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
    Exit;
  Msg := 'oneiric {#AppVersion} was copied but not made the current version. ' + UpdaterMessage(Code);
  Log(Msg);
  if not WizardSilent() then
    MsgBox(Msg, mbError, MB_OK);
end;

// The uninstaller never stops processes. Windows lets a directory be renamed
// or partly deleted while a program in it runs, so instead check every
// installed program: one that is running cannot be opened for writing.
// Appending an empty string opens the file for writing without changing it.
// Returns the first program found in use, or '' if none is.
function ProgramInUse(): String;
var
  Versions: String;
  Dir: TFindRec;
  Names: array of String;
  I: Integer;
begin
  Result := '';
  Versions := ExpandConstant('{app}\versions');
  Names := ['oneiric.exe', 'oneiricd.exe', 'oneiric-updater.exe'];
  if FindFirst(Versions + '\*', Dir) then
  try
    repeat
      if (Dir.Attributes and FILE_ATTRIBUTE_DIRECTORY <> 0) and
         (Dir.Name <> '.') and (Dir.Name <> '..') then
        for I := 0 to GetArrayLength(Names) - 1 do
          if FileExists(Versions + '\' + Dir.Name + '\' + Names[I]) and
             not SaveStringToFile(Versions + '\' + Dir.Name + '\' + Names[I], '', True) then
          begin
            Log('In use: ' + Versions + '\' + Dir.Name + '\' + Names[I]);
            if Result = '' then
              Result := Versions + '\' + Dir.Name + '\' + Names[I];
          end;
    until not FindNext(Dir);
  finally
    FindClose(Dir);
  end;
end;

function InitializeUninstall(): Boolean;
var
  InUse: String;
begin
  InUse := ProgramInUse();
  Result := InUse = '';
  if Result then
    Exit;
  Log('Uninstall cancelled: ' + InUse + ' is in use.');
  if not UninstallSilent() then
    MsgBox('A file of oneiric is in use, so nothing was removed:' + #13#10 + InUse + #13#10#13#10 +
      'oneiric may still be running: quit the oneiric app and its daemon (oneiricd). ' +
      'Or a virus scanner or backup tool may have the file open for a moment. ' +
      'Wait a little and try again.', mbError, MB_OK);
end;
