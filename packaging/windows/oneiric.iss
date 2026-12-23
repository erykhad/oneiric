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
; activate also lifts an update fence (state.sqlite.updating) that no update
; owns any more (the install that set it no longer has that update pending),
; which would otherwise keep the daemon from starting; an update still
; pending, here or in another install on the same state, refuses setup. What
; the updater prints is in the setup log, and a refusal shows its reason.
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
AppName=Oneiric
AppVersion={#AppVersion}
AppVerName=Oneiric {#AppVersion}
AppPublisher=Oneiric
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
; Always write a setup log (%TEMP%\Setup Log <date> #<n>.txt): what
; oneiric-updater printed when it refused goes there.
SetupLogging=yes
; setup.exe's own icon; the programs carry the same one (their build
; scripts compile assets/brand/oneiric.rc), so the shortcut and the
; uninstall entry show it too.
SetupIconFile={#SourcePath}..\..\assets\brand\oneiric.ico
UninstallDisplayIcon={app}\oneiric-launcher.exe
UninstallDisplayName=Oneiric

[Files]
Source: "{#SourceDir}\oneiric-launcher.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiric.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiricd.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion
Source: "{#SourceDir}\oneiric-updater.exe"; DestDir: "{app}\versions\{#AppVersion}"; Flags: ignoreversion

[Icons]
; AppUserModelID is the identity the app gives itself (APP_ID in
; crates/oneiric/src/notify.rs): with it Windows takes the shortcut and the
; running window for one app, and shows its icon on the app's notifications.
; AppUserModelToastActivatorCLSID (ACTIVATOR in notify/toasts.rs) has Windows
; keep them in the notification center; no COM server has that id.
Name: "{autoprograms}\Oneiric"; Filename: "{app}\oneiric-launcher.exe"; WorkingDir: "{app}"; \
  AppUserModelID: "Oneiric.Oneiric"; \
  AppUserModelToastActivatorCLSID: "C2A7D3F4-5B0E-4E39-9C61-8F1D7A64B2E5"

[Registry]
; The app writes these at each start (notify/toasts.rs): its name on
; notifications, and that it opens the oneiric: links they carry. Setup only
; removes them when oneiric is uninstalled.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\Oneiric.Oneiric"; Flags: dontcreatekey uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\oneiric"; Flags: dontcreatekey uninsdeletekey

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
; An update fence on the state (state.sqlite.updating) is left alone: it may
; belong to another install on the same state. One this install set names
; it; with the records above gone, no update owns it any more, and the next
; `oneiric-updater activate` (setup) or `recover` lifts it.

[Code]
// Run oneiric-updater, log every line it prints, and keep what it wrote to
// stderr (the reason for a refusal) in Reason.
function RunUpdater(const Exe, Params: String; var Code: Integer; var Reason: String): Boolean;
var
  Output: TExecOutput;
  I: Integer;
begin
  Reason := '';
  Log('Running ' + Exe + ' ' + Params);
  Result := ExecAndCaptureOutput(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Code, Output);
  if not Result then
  begin
    Log(Format('Could not run oneiric-updater: %s', [SysErrorMessage(Code)]));
    Exit;
  end;
  for I := 0 to GetArrayLength(Output.StdOut) - 1 do
    Log('oneiric-updater: ' + Output.StdOut[I]);
  for I := 0 to GetArrayLength(Output.StdErr) - 1 do
  begin
    Log('oneiric-updater: ' + Output.StdErr[I]);
    if Reason <> '' then
      Reason := Reason + #13#10;
    Reason := Reason + Output.StdErr[I];
  end;
  Log(Format('oneiric-updater exit code: %d', [Code]));
end;

// What an oneiric-updater exit code from `preinstall` or `activate` means.
// Reason is what it printed; it is in the setup log too. These two commands
// exit only with 0 or 1 and the refusals 4 to 6; 2, 3, 7 and 8 report the
// outcome of `apply` and `recover`, which setup does not run.
function UpdaterMessage(Code: Integer; const Reason: String): String;
begin
  case Code of
    4: Result := 'A newer version of oneiric is already installed. Setup does not install ' +
         'an older version over it; uninstall oneiric first to go back.';
    5: Result := 'oneiric is running. Quit the oneiric app and its daemon (oneiricd), ' +
         'then run setup again.';
    6: Result := 'An oneiric update is in progress or was left unfinished, in this ' +
         'installation or in another one that uses the same data. Let it finish (or run ' +
         '"oneiric-updater recover" from the folder of the installed version the message ' +
         'below names), then run setup again.';
  else
    Result := Format('oneiric-updater could not check the existing installation ' +
      '(exit code %d).', [Code]);
  end;
  if Reason <> '' then
    Result := Result + #13#10#13#10 + Reason;
  if ExpandConstant('{log}') <> '' then
    Result := Result + #13#10#13#10 + 'The setup log has the details: ' + ExpandConstant('{log}');
end;

// Refuse before copying anything: no downgrade, no running daemon, no
// update in flight. The new version's updater runs from setup's temp folder.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Reason: String;
begin
  Result := '';
  ExtractTemporaryFile('oneiric-updater.exe');
  if not RunUpdater(ExpandConstant('{tmp}\oneiric-updater.exe'),
      Format('preinstall --root "%s" --version {#AppVersion}', [ExpandConstant('{app}')]),
      Code, Reason) then
    Result := 'Setup could not run oneiric-updater to check the existing installation.'
  else if Code <> 0 then
  begin
    Log(Format('oneiric-updater preinstall refused (exit code %d)', [Code]));
    Result := UpdaterMessage(Code, Reason);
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
  Reason: String;
  Msg: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  if RunUpdater(ExpandConstant('{app}\versions\{#AppVersion}\oneiric-updater.exe'),
      Format('activate --root "%s" --version {#AppVersion}', [ExpandConstant('{app}')]),
      Code, Reason) and (Code = 0) then
    Exit;
  Msg := 'oneiric {#AppVersion} was copied but not made the current version. ' +
    UpdaterMessage(Code, Reason);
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
