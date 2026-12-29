; Built by CI: iscc /DDist=<staged folder> installer.iss
#define Name "Camera Studio"
[Setup]
AppId={{6E0C9B8A-52B1-4E55-9C2C-7C6B3F0A9D41}
AppName={#Name}
AppVersion=0.1.10
AppPublisher=Peter Hamilton
AppPublisherURL=https://github.com/EvolveWareSolution
AppSupportURL=https://github.com/EvolveWareSolution
LicenseFile=..\..\..\LICENSE
DefaultDirName={autopf}\{#Name}
DefaultGroupName={#Name}
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
PrivilegesRequired=admin
OutputDir=output
OutputBaseFilename=CameraStudio-Setup
SetupIconFile=..\icon.ico
UninstallDisplayIcon={app}\camera-studio.exe
Compression=lzma2
SolidCompression=yes

[Files]
Source: "{#Dist}\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{group}\{#Name}"; Filename: "{app}\camera-studio.exe"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\camera-studio.exe"

[Run]
Filename: "{app}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; Flags: skipifdoesntexist waituntilterminated
; Virtual camera (both bitnesses, so 32-bit apps see it too)
Filename: "{syswow64}\regsvr32.exe"; Parameters: "/s ""{app}\vcam\UnityCaptureFilter32.dll"" ""/i:UnityCaptureName={#Name}"""; Flags: runhidden waituntilterminated
Filename: "{sys}\regsvr32.exe"; Parameters: "/s ""{app}\vcam\UnityCaptureFilter64.dll"" ""/i:UnityCaptureName={#Name}"""; Flags: runhidden waituntilterminated
; Let phones on the local network connect
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""{#Name}"" dir=in action=allow program=""{app}\camera-studio.exe"" protocol=TCP localport=47800 profile=private"; Flags: runhidden
Filename: "{app}\camera-studio.exe"; Description: "Start {#Name}"; Flags: postinstall nowait skipifsilent runasoriginaluser

[UninstallRun]
Filename: "{syswow64}\regsvr32.exe"; Parameters: "/u /s ""{app}\vcam\UnityCaptureFilter32.dll"""; Flags: runhidden; RunOnceId: "vcam32"
Filename: "{sys}\regsvr32.exe"; Parameters: "/u /s ""{app}\vcam\UnityCaptureFilter64.dll"""; Flags: runhidden; RunOnceId: "vcam64"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#Name}"""; Flags: runhidden; RunOnceId: "fw"
