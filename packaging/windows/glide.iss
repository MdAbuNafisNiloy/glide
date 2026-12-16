; Inno Setup script for the Glide installer. Built by GitHub Actions:
;   iscc /DAppVersion=0.4.0 /DSourceDir=dist\glide packaging\windows\glide.iss

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\dist\glide"
#endif

[Setup]
AppId={{6F1E3C2A-6B57-4C1E-9D2B-6A7C1F0E4B21}
AppName=Glide
AppVersion={#AppVersion}
AppPublisher=Glide contributors
AppPublisherURL=https://github.com/MdAbuNafisNiloy/glide
AppSupportURL=https://github.com/MdAbuNafisNiloy/glide/issues
DefaultDirName={localappdata}\Programs\Glide
DefaultGroupName=Glide
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputBaseFilename=Glide-Setup-{#AppVersion}-x64
OutputDir=..\..\dist
SetupIconFile=..\..\assets\glide.ico
UninstallDisplayIcon={app}\glide.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Shortcuts:"
Name: "startup"; Description: "Start Glide when I sign in"; GroupDescription: "Startup:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\Glide"; Filename: "{app}\glide.exe"
Name: "{autodesktop}\Glide"; Filename: "{app}\glide.exe"; Tasks: desktopicon
Name: "{userstartup}\Glide"; Filename: "{app}\glide.exe"; Tasks: startup

[Run]
Filename: "{app}\glide.exe"; Description: "Start Glide now"; Flags: nowait postinstall skipifsilent
