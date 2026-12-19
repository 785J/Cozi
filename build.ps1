[CmdletBinding()]
param(
    [ValidateSet('check', 'build', 'run', 'test')]
    [string]$Action = 'run',

    [string]$Package = 'cozi-app',

    [string[]]$CargoArgs = @()
)

$ErrorActionPreference = 'Stop'

function Find-FirstDirectory([string[]]$Candidates) {
    foreach ($Candidate in $Candidates) {
        if ($Candidate -and (Test-Path -LiteralPath $Candidate -PathType Container)) {
            return (Resolve-Path -LiteralPath $Candidate).Path
        }
    }
    return $null
}

$Vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$VsInstall = $null
if (Test-Path -LiteralPath $Vswhere) {
    $VsInstall = (& $Vswhere -latest -products '*' -property installationPath | Select-Object -First 1)
}
if (-not $VsInstall) {
    $VsInstall = Find-FirstDirectory @(
        'C:\Program Files\Microsoft Visual Studio\18\Community',
        'C:\Program Files\Microsoft Visual Studio\2022\Community',
        'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools'
    )
}
if (-not $VsInstall) { throw 'Visual Studio installation not found. Install Visual Studio C++ Build Tools.' }

$MsvcRoot = Find-FirstDirectory @(
    (Join-Path $VsInstall 'VC\Tools\MSVC\14.44.35207'),
    (Join-Path $VsInstall 'VC\Tools\MSVC\14.4*'),
    (Join-Path $VsInstall 'VC\Tools\MSVC\14.3*')
)
if (-not $MsvcRoot) {
    $MsvcRoot = Get-ChildItem (Join-Path $VsInstall 'VC\Tools\MSVC') -Directory -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $MsvcRoot) { throw "MSVC toolchain not found under $VsInstall" }

$Cl = Join-Path $MsvcRoot 'bin\HostX64\x64\cl.exe'
if (-not (Test-Path -LiteralPath $Cl)) { throw "MSVC compiler not found: $Cl" }

$KitRoot = Find-FirstDirectory @(
    (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10'),
    'C:\Program Files (x86)\Windows Kits\10'
)
if (-not $KitRoot) { throw 'Windows 10/11 SDK not found. Install the Windows SDK from Visual Studio Installer.' }
$SdkVersion = Get-ChildItem (Join-Path $KitRoot 'Include') -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path (Join-Path $_.FullName 'um\Windows.h') } |
    Sort-Object Name -Descending | Select-Object -First 1 -ExpandProperty Name
if (-not $SdkVersion) { throw "Windows SDK headers not found under $KitRoot\Include" }

$MsvcBin = Split-Path $Cl
$SdkBin = Join-Path $KitRoot "bin\$SdkVersion\x64"
$SdkUcrt = Join-Path $KitRoot "Lib\$SdkVersion\ucrt\x64"
$SdkUm = Join-Path $KitRoot "Lib\$SdkVersion\um\x64"
$SdkShared = Join-Path $KitRoot "Include\$SdkVersion\shared"
$SdkUcrtInclude = Join-Path $KitRoot "Include\$SdkVersion\ucrt"
$SdkUmInclude = Join-Path $KitRoot "Include\$SdkVersion\um"

$CargoBin = Split-Path -Parent (Get-Command cargo -ErrorAction Stop).Source
$PathCandidates = @($MsvcBin, $SdkBin, $CargoBin) + ($env:PATH -split ';')
$PathEntries = [System.Collections.Generic.List[string]]::new()
$SeenPathEntries = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::OrdinalIgnoreCase)
$PathLength = 0
$SkippedPathEntries = 0
foreach ($Entry in $PathCandidates) {
    if ([string]::IsNullOrWhiteSpace($Entry)) { continue }
    $NormalizedEntry = $Entry.Trim().Trim('"').TrimEnd('\', '/')
    if (-not $SeenPathEntries.Add($NormalizedEntry)) { continue }

    $SeparatorLength = if ($PathEntries.Count -eq 0) { 0 } else { 1 }
    if ($PathLength + $Entry.Length + $SeparatorLength -gt 32000) {
        $SkippedPathEntries++
        continue
    }
    $PathEntries.Add($Entry)
    $PathLength += $Entry.Length + $SeparatorLength
}
$env:PATH = [string]::Join(';', $PathEntries)
if ($SkippedPathEntries -gt 0) {
    Write-Warning "Skipped $SkippedPathEntries PATH entries to stay below the Windows environment-variable limit."
}
$env:INCLUDE = (@(
    (Join-Path $MsvcRoot 'include'),
    (Join-Path $MsvcRoot 'atlmfc\include'),
    $SdkShared,
    $SdkUcrtInclude,
    $SdkUmInclude,
    (Join-Path $KitRoot "Include\$SdkVersion\winrt"),
    (Join-Path $KitRoot "Include\$SdkVersion\cppwinrt")
) -join ';')
$env:LIB = (@(
    (Join-Path $MsvcRoot 'lib\x64'),
    (Join-Path $MsvcRoot 'atlmfc\lib\x64'),
    $SdkUcrt,
    $SdkUm
) -join ';')
$env:LIBPATH = (@(
    (Join-Path $MsvcRoot 'lib\x64'),
    (Join-Path $MsvcRoot 'atlmfc\lib\x64')
) -join ';')
$env:VCToolsInstallDir = "$MsvcRoot\"
$env:VCToolsVersion = Split-Path $MsvcRoot -Leaf
$env:WindowsSdkDir = "$KitRoot\"
$env:WindowsSDKVersion = "$SdkVersion\"
$env:Platform = 'x64'
$env:VisualStudioVersion = '18.0'

Write-Host "Using MSVC: $Cl"
Write-Host "Using Windows SDK: $SdkVersion"
& $Cl /nologo /? *> $null
if ($LASTEXITCODE -gt 1) { throw "MSVC compiler initialization failed (exit $LASTEXITCODE)" }

Push-Location $PSScriptRoot
try {
    switch ($Action) {
        'check' { & cargo check -p $Package @CargoArgs }
        'build' { & cargo build -p $Package @CargoArgs }
        'run'   { & cargo run -p $Package @CargoArgs }
        'test'  { & cargo test -p $Package @CargoArgs }
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo $Action failed (exit $LASTEXITCODE)" }
}
finally {
    Pop-Location
}
