; Compilar con compilar-instalador-windows.ps1.
#ifndef Version
  #error Indica la versión de Cargo con /DVersion.
#endif

[Setup]
AppId={{9C862DB4-D042-49C5-BED6-83890FE88365}
AppName=Ixtli
AppVersion={#Version}
AppPublisher=Ixtli
AppPublisherURL=https://github.com/xaw624/ixtli
DefaultDirName={autopf}\Ixtli
DefaultGroupName=Ixtli
SetupIconFile=..\..\assets\ixtli.ico
UninstallDisplayIcon={app}\ixtli.ico
OutputBaseFilename=ixtli-{#Version}-windows-x64-setup
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0
PrivilegesRequired=admin
AppMutex=Local\Ixtli.Windows.App.v1
CloseApplicationsFilter=ixtli.exe,ixtli-camera.dll
RestartApplications=no
WizardStyle=modern
Compression=lzma2/fast
SolidCompression=yes

[Languages]
Name: spanish; MessagesFile: compiler:Languages\Spanish.isl
Name: english; MessagesFile: compiler:Default.isl

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"

[Files]
Source: "{#Executable}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#CameraDirectory}\ixtli-camera.dll"; DestDir: "{app}"; Flags: ignoreversion regserver 64bit
Source: "{#CameraDirectory}\LICENSE-Softcam.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#AndroidNotice}"; DestDir: "{app}"; DestName: "ixtli-android.jar"; Flags: ignoreversion
Source: "..\..\assets\ixtli.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE-Ixtli.txt"; Flags: ignoreversion
Source: "..\..\docs\windows.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Ixtli"; Filename: "{app}\ixtli.exe"; IconFilename: "{app}\ixtli.ico"
Name: "{commondesktop}\Ixtli"; Filename: "{app}\ixtli.exe"; IconFilename: "{app}\ixtli.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\ixtli.exe"; Description: "{cm:LaunchProgram,Ixtli}"; Flags: nowait postinstall skipifsilent unchecked runasoriginaluser
