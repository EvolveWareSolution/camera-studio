# Collect the executable and everything it needs into .\dist
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$desktop = Resolve-Path "$PSScriptRoot\..\.."
$gst = $env:GST_ROOT
$dist = "$desktop\dist"
New-Item -ItemType Directory -Force $dist, "$dist\models", "$dist\vcam", "$dist\lib\gstreamer-1.0", "$dist\libexec\gstreamer-1.0" | Out-Null

Copy-Item "$desktop\target\release\camera-studio.exe" $dist
Copy-Item "$desktop\models\*" "$dist\models"
Copy-Item "$gst\bin\*.dll" $dist
Copy-Item "$gst\lib\gstreamer-1.0\*.dll" "$dist\lib\gstreamer-1.0"
Copy-Item "$gst\libexec\gstreamer-1.0\gst-plugin-scanner.exe" "$dist\libexec\gstreamer-1.0"

# Virtual camera filter (MIT), pinned to a known commit
$base = 'https://raw.githubusercontent.com/schellingb/UnityCapture/3ed54c325e0ad71afcf4f246c07e5e17b3d7f2d2'
foreach ($f in 'UnityCaptureFilter32.dll', 'UnityCaptureFilter64.dll') {
    Invoke-WebRequest "$base/Install/$f" -OutFile "$dist\vcam\$f"
}
Invoke-WebRequest "$base/README.md" -OutFile "$dist\vcam\UnityCapture-README.md"

windeployqt --release --compiler-runtime --qmldir "$desktop\qml" "$dist\camera-studio.exe"
