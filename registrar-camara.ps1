param([switch]$Quitar)

$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) {
    throw 'Abre PowerShell de 64 bits para registrar la cámara Ixtli.'
}
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Abre PowerShell como administrador para registrar o quitar la cámara Ixtli.'
}

$installDir = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Ixtli Camera'
$filter = Join-Path $installDir 'ixtli-camera.dll'
if ($Quitar) {
    if (-not (Test-Path -LiteralPath $filter -PathType Leaf)) {
        throw 'No encontré la DLL instalada de Ixtli.'
    }
} else {
    $source = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot 'ixtli-camera.dll')).Path
    New-Item -ItemType Directory -Path $installDir -Force | Out-Null
    Copy-Item -LiteralPath $source -Destination $filter
}
$arguments = @('/s')
if ($Quitar) { $arguments += '/u' }
$arguments += ('"{0}"' -f $filter)
$process = Start-Process -FilePath "$env:SystemRoot\System32\regsvr32.exe" -ArgumentList $arguments `
    -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0) {
    throw "Windows no pudo actualizar el registro de la cámara Ixtli (regsvr32: $($process.ExitCode))."
}
if ($Quitar) {
    Remove-Item -LiteralPath $filter
    'Se quitó la cámara Ixtli.'
} else {
    'Cámara Ixtli registrada.'
}
