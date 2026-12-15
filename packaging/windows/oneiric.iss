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
; Point version.json at this version (the old current becomes previous) and
; prune older versions, exactly as an update does.
Filename: "{app}\versions\{#AppVersion}\oneiric-updater.exe"; \
  Parameters: "activate --root ""{app}"" --version {#AppVersion}"; \
  Flags: runhidden waituntilterminated; StatusMsg: "Activating oneiric {#AppVersion}..."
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
// The uninstaller never stops processes. Windows lets a directory be renamed
// or partly deleted while a program in it runs, so instead check every
// installed program: one that is running cannot be opened for writing.
// Appending an empty string opens the file for writing without changing it.
function ProgramsInUse(): Boolean;
var
  Versions: String;
  Dir: TFindRec;
  Names: array of String;
  I: Integer;
begin
  Result := False;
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
            Result := True;
          end;
    until not FindNext(Dir);
  finally
    FindClose(Dir);
  end;
end;

function InitializeUninstall(): Boolean;
begin
  Result := not ProgramsInUse();
  if Result then
    Exit;
  if not UninstallSilent() then
    MsgBox('oneiric is still running. Quit the oneiric app and its daemon (oneiricd), then uninstall again.',
      mbError, MB_OK)
  else
    Log('oneiric is still running; uninstall cancelled.');
end;
