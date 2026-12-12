param(
    [Parameter(Mandatory)] [string]$AndroidJar,
    [Parameter(Mandatory)] [string]$R8Jar,
    [string]$JdkBin = '',
    [string]$Destination = (Join-Path $PSScriptRoot 'target/android')
)

$ErrorActionPreference = 'Stop'
$java = if ($JdkBin) { Join-Path $JdkBin 'java.exe' } else { 'java.exe' }
$javac = if ($JdkBin) { Join-Path $JdkBin 'javac.exe' } else { 'javac.exe' }
$android = (Resolve-Path -LiteralPath $AndroidJar).Path
$r8 = (Resolve-Path -LiteralPath $R8Jar).Path
$out = (New-Item -ItemType Directory -Force -Path $Destination).FullName
$classes = (New-Item -ItemType Directory -Force -Path (Join-Path $out 'classes')).FullName
$source = Join-Path $PSScriptRoot 'native/android/CameraNotice.java'
& $javac --release 8 -encoding UTF-8 -classpath $android -d $classes $source
if ($LASTEXITCODE -ne 0) { throw 'No se pudo compilar CameraNotice.java.' }
& $java -cp $r8 com.android.tools.r8.D8 --release --min-api 31 --lib $android `
    --output (Join-Path $out 'ixtli-android.jar') (Join-Path $classes 'ixtli/android/CameraNotice.class')
if ($LASTEXITCODE -ne 0) { throw 'No se pudo generar ixtli-android.jar.' }
