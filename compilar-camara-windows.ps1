param(
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'target/windows-camera'),
    [string]$MinGWBin,
    [string]$SoftcamRepository = 'https://github.com/tshino/softcam.git'
)

$ErrorActionPreference = 'Stop'
$native = Join-Path $PSScriptRoot 'native/windows'
$target = (New-Item -ItemType Directory -Path $OutputDirectory -Force).FullName
$source = Join-Path $PSScriptRoot "target/softcam-$([guid]::NewGuid())"
$revision = 'afb424c2415b04da627fa1a7b4706575c2ba3010'

git clone --quiet --config core.autocrlf=false --branch v1.8.1 --depth 1 --single-branch $SoftcamRepository $source
if ($LASTEXITCODE -ne 0) { throw 'No se pudo obtener Softcam.' }
$actualRevision = git -C $source rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $actualRevision -ne $revision) {
    throw 'La revisión de Softcam no coincide con la versión fijada.'
}
git -C $source apply (Join-Path $native 'softcam-ixtli.patch')
if ($LASTEXITCODE -ne 0) { throw 'No se pudo aplicar la identidad del filtro Ixtli.' }
git -C $source apply (Join-Path $native 'softcam-lectores.patch')
if ($LASTEXITCODE -ne 0) { throw 'No se pudo aplicar la detección de lectores del filtro Ixtli.' }

if ($MinGWBin) {
    $bin = (Resolve-Path -LiteralPath $MinGWBin).Path
    $compat = Join-Path $native 'mingw-compat.h'
    $base = Join-Path $source 'src/baseclasses'
    $src = Join-Path $source 'src'
    $sources = (Get-ChildItem -LiteralPath $base, "$src/softcamcore", "$src/softcam" -Filter '*.cpp').FullName
    $oldPath = $env:PATH
    try {
        $env:PATH = "$bin;$oldPath"
        & "$bin/g++.exe" -std=c++17 -shared -O2 -DNDEBUG -DUNICODE -D_UNICODE -DWIN32 '-D_WIN32_WINNT=0x0A00' `
            -fms-extensions -fpermissive -fstack-protector-strong "-I$base" "-I$src" -include $compat -static -static-libgcc -static-libstdc++ `
            -Wno-write-strings -Wno-conversion-null -o "$target/ixtli-camera.dll" $sources "$src/softcam/softcam.def" `
            -lstrmiids -lole32 -loleaut32 -luuid -lwinmm -lgdi32 -luser32 -ladvapi32
        if ($LASTEXITCODE -ne 0) { throw 'MinGW no pudo compilar la cámara virtual.' }
    } finally {
        $env:PATH = $oldPath
    }
} else {
    & msbuild "$source/src/softcam/softcam.vcxproj" /m /v:minimal /p:Configuration=Release /p:Platform=x64 `
        "/p:SolutionDir=$source/" "/p:OutDir=$source/out/" /p:PostBuildEventUseInBuild=false
    if ($LASTEXITCODE -ne 0) { throw 'MSBuild no pudo compilar la cámara virtual.' }
    Copy-Item -LiteralPath "$source/out/softcam.dll" -Destination "$target/ixtli-camera.dll"
}

Copy-Item -LiteralPath "$source/LICENSE" -Destination "$target/LICENSE-Softcam.txt"
