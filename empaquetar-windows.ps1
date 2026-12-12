param(
    [Parameter(Mandatory)]
    [string]$Executable,
    [string]$CameraDirectory = (Join-Path $PSScriptRoot 'target/windows-camera'),
    [string]$AndroidNotice = (Join-Path $PSScriptRoot 'target/android/ixtli-android.jar'),
    [string]$Destination = (Join-Path $PSScriptRoot 'target/ixtli-windows.zip')
)

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if ((Split-Path -Leaf $executablePath) -ne 'ixtli.exe') {
    throw 'El binario debe llamarse ixtli.exe.'
}
$files = @(
    $executablePath
    (Join-Path $PSScriptRoot 'LICENSE')
    (Join-Path $PSScriptRoot 'docs/windows.md')
    (Join-Path $PSScriptRoot 'registrar-camara.ps1')
    (Join-Path $CameraDirectory 'ixtli-camera.dll')
    (Join-Path $CameraDirectory 'LICENSE-Softcam.txt')
)
if (Test-Path -LiteralPath $AndroidNotice -PathType Leaf) {
    $files += $AndroidNotice
}
Compress-Archive -LiteralPath $files -DestinationPath $Destination -Force
