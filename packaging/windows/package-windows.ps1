# Perigee Windows Release Packaging Script (.zip and .msi)
# Usage: pwsh packaging/windows/package-windows.ps1 -Version <ver> -Target <triple> [-OutDir <dir>]
param(
    [string]$Version = "0.1.0",
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"

function Assert-StaticCrtImports {
    param(
        [Parameter(Mandatory = $true)]
        [string]$BinaryPath
    )

    if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
        throw "PE32+ import verification failed: binary not found at '$BinaryPath'"
    }

    [byte[]]$Bytes = [System.IO.File]::ReadAllBytes($BinaryPath)
    if ($Bytes.Length -lt 0x40) {
        throw "PE32+ import verification failed for '$BinaryPath': file too small ($($Bytes.Length) bytes)"
    }

    $DosMagic = [System.BitConverter]::ToUInt16($Bytes, 0)
    if ($DosMagic -ne 0x5A4D) {
        throw "PE32+ import verification failed for '$BinaryPath': invalid MZ header (0x$($DosMagic.ToString('X4')))"
    }

    $PeOffsetU32 = [System.BitConverter]::ToUInt32($Bytes, 0x3C)
    if ($PeOffsetU32 -gt [uint32]([int]::MaxValue - 24)) {
        throw "PE32+ import verification failed for '$BinaryPath': invalid PE header offset ($PeOffsetU32)"
    }
    [int]$PeOffset = [int]$PeOffsetU32
    if (($PeOffset + 24) -gt $Bytes.Length) {
        throw "PE32+ import verification failed for '$BinaryPath': truncated PE header at offset $PeOffset"
    }

    $PeSignature = [System.BitConverter]::ToUInt32($Bytes, $PeOffset)
    if ($PeSignature -ne 0x00004550) {
        throw "PE32+ import verification failed for '$BinaryPath': invalid PE signature (0x$($PeSignature.ToString('X8')))"
    }

    [int]$CoffOffset = $PeOffset + 4
    [int]$NumberOfSections = [int][System.BitConverter]::ToUInt16($Bytes, $CoffOffset + 2)
    [int]$SizeOfOptionalHeader = [int][System.BitConverter]::ToUInt16($Bytes, $CoffOffset + 16)

    [int]$OptOffset = $CoffOffset + 20
    if (($SizeOfOptionalHeader -lt 128) -or (($OptOffset + $SizeOfOptionalHeader) -gt $Bytes.Length)) {
        throw "PE32+ import verification failed for '$BinaryPath': invalid optional header size ($SizeOfOptionalHeader)"
    }

    $OptMagic = [System.BitConverter]::ToUInt16($Bytes, $OptOffset)
    if ($OptMagic -ne 0x020B) {
        throw "PE32+ import verification failed for '$BinaryPath': expected PE32+ optional header magic 0x020B, got 0x$($OptMagic.ToString('X4'))"
    }

    $NumberOfRvaAndSizes = [System.BitConverter]::ToUInt32($Bytes, $OptOffset + 108)
    if ($NumberOfRvaAndSizes -lt 2) {
        throw "PE32+ import verification failed for '$BinaryPath': PE32+ optional header lacks Import Table DataDirectory[1]"
    }

    $ImportTableRva = [System.BitConverter]::ToUInt32($Bytes, $OptOffset + 120)
    if ($ImportTableRva -eq 0) {
        throw "PE32+ import verification failed for '$BinaryPath': Import Table RVA is zero"
    }

    [int]$SectionTableOffset = $OptOffset + $SizeOfOptionalHeader
    if (($NumberOfSections -le 0) -or (($SectionTableOffset + ($NumberOfSections * 40)) -gt $Bytes.Length)) {
        throw "PE32+ import verification failed for '$BinaryPath': invalid section table ($NumberOfSections sections)"
    }

    $Sections = New-Object 'System.Collections.Generic.List[hashtable]'
    for ($i = 0; $i -lt $NumberOfSections; $i++) {
        [int]$SecOffset = $SectionTableOffset + ($i * 40)
        $Sections.Add(@{
            VirtualSize      = [uint64][System.BitConverter]::ToUInt32($Bytes, $SecOffset + 8)
            VirtualAddress   = [uint64][System.BitConverter]::ToUInt32($Bytes, $SecOffset + 12)
            SizeOfRawData    = [uint64][System.BitConverter]::ToUInt32($Bytes, $SecOffset + 16)
            PointerToRawData = [uint64][System.BitConverter]::ToUInt32($Bytes, $SecOffset + 20)
        })
    }

    $ResolveRva = {
        param([uint64]$Rva)
        foreach ($Sec in $Sections) {
            if (($Sec.SizeOfRawData -gt 0) -and ($Rva -ge $Sec.VirtualAddress) -and ($Rva -lt ($Sec.VirtualAddress + $Sec.SizeOfRawData))) {
                [uint64]$FileOffset = $Sec.PointerToRawData + ($Rva - $Sec.VirtualAddress)
                if ($FileOffset -lt [uint64]$Bytes.Length) {
                    return [int]$FileOffset
                }
            }
        }
        return -1
    }

    [int]$ImportOffset = & $ResolveRva ([uint64]$ImportTableRva)
    if ($ImportOffset -lt 0) {
        throw "PE32+ import verification failed for '$BinaryPath': unable to resolve Import Table RVA 0x$($ImportTableRva.ToString('X8'))"
    }

    $ImportedDlls = New-Object 'System.Collections.Generic.List[string]'
    [int]$DescOffset = $ImportOffset
    while ($true) {
        if (($DescOffset + 20) -gt $Bytes.Length) {
            throw "PE32+ import verification failed for '$BinaryPath': truncated IMAGE_IMPORT_DESCRIPTOR at offset $DescOffset"
        }

        $OrigFirstThunk = [System.BitConverter]::ToUInt32($Bytes, $DescOffset)
        $TimeDateStamp  = [System.BitConverter]::ToUInt32($Bytes, $DescOffset + 4)
        $ForwarderChain = [System.BitConverter]::ToUInt32($Bytes, $DescOffset + 8)
        $NameRva        = [System.BitConverter]::ToUInt32($Bytes, $DescOffset + 12)
        $FirstThunk     = [System.BitConverter]::ToUInt32($Bytes, $DescOffset + 16)

        if (($OrigFirstThunk -eq 0) -and ($TimeDateStamp -eq 0) -and ($ForwarderChain -eq 0) -and ($NameRva -eq 0) -and ($FirstThunk -eq 0)) {
            break
        }

        if ($NameRva -eq 0) {
            throw "PE32+ import verification failed for '$BinaryPath': import descriptor at offset $DescOffset has zero Name RVA"
        }

        [int]$NameOffset = & $ResolveRva ([uint64]$NameRva)
        if ($NameOffset -lt 0) {
            throw "PE32+ import verification failed for '$BinaryPath': unable to resolve import DLL Name RVA 0x$($NameRva.ToString('X8'))"
        }

        [int]$EndOffset = $NameOffset
        while (($EndOffset -lt $Bytes.Length) -and ($Bytes[$EndOffset] -ne 0)) {
            $EndOffset++
        }
        if (($EndOffset -ge $Bytes.Length) -or ($EndOffset -eq $NameOffset)) {
            throw "PE32+ import verification failed for '$BinaryPath': invalid or unterminated DLL name at offset $NameOffset"
        }

        $DllName = [System.Text.Encoding]::ASCII.GetString($Bytes, $NameOffset, $EndOffset - $NameOffset)
        $ImportedDlls.Add($DllName)
        $DescOffset += 20
    }

    if ($ImportedDlls.Count -eq 0) {
        throw "PE32+ import verification failed for '$BinaryPath': zero imported DLLs parsed"
    }

    $ForbiddenPatterns = @(
        '^vcruntime140.*\.dll$',
        '^msvcp140.*\.dll$',
        '^concrt140.*\.dll$',
        '^vccorlib140.*\.dll$',
        '^api-ms-win-crt-.*\.dll$'
    )

    $ForbiddenFound = New-Object 'System.Collections.Generic.List[string]'
    foreach ($Dll in $ImportedDlls) {
        foreach ($Pattern in $ForbiddenPatterns) {
            if ($Dll -imatch $Pattern) {
                $ForbiddenFound.Add($Dll)
                break
            }
        }
    }

    if ($ForbiddenFound.Count -gt 0) {
        $Offending = ($ForbiddenFound | Sort-Object -Unique) -join ', '
        throw "Dynamic MSVC CRT import(s) detected in '$BinaryPath': $Offending. Ensure Windows release builds set -C target-feature=+crt-static."
    }

    Write-Host "==> Verified static MSVC CRT imports for $(Split-Path -Leaf $BinaryPath) ($($ImportedDlls.Count) imported DLLs, 0 forbidden CRT DLLs)"
}

$CleanVersion = $Version -replace '^v', ''
$MsiVersion = $CleanVersion -replace '-.*$', ''
if ($MsiVersion -notmatch '^\d+\.\d+\.\d+(\.\d+)?$') {
    $MsiVersion = "0.1.0"
}

$WorkspaceRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Set-Location $WorkspaceRoot

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDirPath = (Resolve-Path $OutDir).Path

$TargetBinDir = Join-Path $WorkspaceRoot "target\$Target\release"
$DefaultBinDir = Join-Path $WorkspaceRoot "target\release"

$TargetCliExe = Join-Path $TargetBinDir "perigee.exe"
$TargetHostExe = Join-Path $TargetBinDir "perigee-host.exe"
$DefaultCliExe = Join-Path $DefaultBinDir "perigee.exe"
$DefaultHostExe = Join-Path $DefaultBinDir "perigee-host.exe"

if ((Test-Path $TargetCliExe) -and (Test-Path $TargetHostExe) -and ((-not (Test-Path $DefaultCliExe)) -or ((Get-Item $TargetCliExe).LastWriteTimeUtc -ge (Get-Item $DefaultCliExe).LastWriteTimeUtc))) {
    $BinDir = $TargetBinDir
} elseif ((Test-Path $DefaultCliExe) -and (Test-Path $DefaultHostExe)) {
    $BinDir = $DefaultBinDir
} else {
    throw "Compiled binaries (perigee.exe / perigee-host.exe) not found in $TargetBinDir or $DefaultBinDir"
}
Write-Host "==> Packaging release binaries from: $BinDir"

Assert-StaticCrtImports -BinaryPath (Join-Path $BinDir "perigee-host.exe")
Assert-StaticCrtImports -BinaryPath (Join-Path $BinDir "perigee.exe")

if ($Target -like "aarch64-*") {
    $WixArch = "arm64"
} else {
    $WixArch = "x64"
}

# ---------------------------------------------------------------------------
# 1. Portable Archive (.zip)
# ---------------------------------------------------------------------------
$StageDir = Join-Path ([System.IO.Path]::GetTempPath()) "perigee-$CleanVersion-$Target"
if (Test-Path $StageDir) {
    Remove-Item -Recurse -Force $StageDir
}
New-Item -ItemType Directory -Force -Path $StageDir | Out-Null

Copy-Item (Join-Path $BinDir "perigee-host.exe") -Destination $StageDir
Copy-Item (Join-Path $BinDir "perigee.exe") -Destination $StageDir
Copy-Item (Join-Path $WorkspaceRoot "packaging\icons\perigee.ico") -Destination $StageDir
Copy-Item (Join-Path $WorkspaceRoot "README.md") -Destination $StageDir
Copy-Item (Join-Path $WorkspaceRoot "LICENSE") -Destination $StageDir

$ZipFile = Join-Path $OutDirPath "perigee-$CleanVersion-$Target.zip"
if (Test-Path $ZipFile) {
    Remove-Item -Force $ZipFile
}
Compress-Archive -Path "$StageDir\*" -DestinationPath $ZipFile
Write-Host "==> Created portable archive: $ZipFile"

Remove-Item -Recurse -Force $StageDir

# ---------------------------------------------------------------------------
# 2. Windows Installer Package (.msi via WiX v5)
# ---------------------------------------------------------------------------
if (-not (Get-Command wix -ErrorAction SilentlyContinue)) {
    Write-Host "==> Installing WiX Toolset CLI via dotnet tool..."
    dotnet tool install --global wix --version 5.0.2
    $DotnetTools = Join-Path $env:USERPROFILE ".dotnet\tools"
    if ($env:PATH -notlike "*$DotnetTools*") {
        $env:PATH = "$DotnetTools;$env:PATH"
    }
}

$MsiFile = Join-Path $OutDirPath "perigee-$CleanVersion-$Target.msi"
$WxsFile = Join-Path $WorkspaceRoot "packaging\windows\perigee.wxs"

wix build $WxsFile `
    -arch $WixArch `
    -d "Version=$MsiVersion" `
    -d "BinDir=$BinDir" `
    -d "RootDir=$WorkspaceRoot" `
    -o $MsiFile

if ($LASTEXITCODE -ne 0) {
    throw "wix build failed with exit code $LASTEXITCODE"
}
Write-Host "==> Created Windows MSI installer: $MsiFile"
