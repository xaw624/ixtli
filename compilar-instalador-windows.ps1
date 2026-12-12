param(
    [Parameter(Mandatory)] [string]$Executable,
    [string]$CameraDirectory = (Join-Path $PSScriptRoot 'target/windows-camera'),
    [string]$AndroidNotice = (Join-Path $PSScriptRoot 'target/android/ixtli-android.jar'),
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'target/installer'),
    [string]$Compiler = 'ISCC.exe'
)

$ErrorActionPreference = 'Stop'
$executablePath = (Resolve-Path -LiteralPath $Executable).Path
if ((Split-Path -Leaf $executablePath) -ne 'ixtli.exe') {
    throw 'El binario debe llamarse ixtli.exe.'
}
$cameraPath = (Resolve-Path -LiteralPath $CameraDirectory).Path
$noticePath = (Resolve-Path -LiteralPath $AndroidNotice).Path
$outputPath = (New-Item -Path $OutputDirectory -ItemType Directory -Force).FullName
$manifest = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml') -Raw
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"').Groups[1].Value
if (-not $version) {
    throw 'No encontré una versión válida en Cargo.toml.'
}

& $Compiler "/DVersion=$version" "/DExecutable=$executablePath" "/DCameraDirectory=$cameraPath" "/DAndroidNotice=$noticePath" `
    "/O$outputPath" (Join-Path $PSScriptRoot 'empaquetado/windows/ixtli.iss')
if ($LASTEXITCODE -ne 0) {
    throw "El compilador del instalador devolvió $LASTEXITCODE."
}
