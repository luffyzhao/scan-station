[CmdletBinding()]
param()

$ErrorActionPreference = "Stop"

function Update-ProcessPath {
    # Winget installs update the registry PATH but not the current process.
    $machine = [Environment]::GetEnvironmentVariable("Path", "Machine")
    $user = [Environment]::GetEnvironmentVariable("Path", "User")
    $env:Path = "$machine;$user"
    $cargoBin = Join-Path $HOME ".cargo\bin"
    if ((Test-Path $cargoBin) -and ($env:Path -notlike "*$cargoBin*")) {
        $env:Path = "$cargoBin;$env:Path"
    }
}

function Get-CargoPath {
    $cargo = Get-Command cargo.exe -ErrorAction SilentlyContinue
    if ($cargo) {
        return $cargo.Source
    }
    $local = Join-Path $HOME ".cargo\bin\cargo.exe"
    if (Test-Path $local) {
        return $local
    }
    return $null
}

function Test-VcBuildTools {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) {
        return $false
    }
    $vsRoot = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    return [bool]$vsRoot
}

function Install-WithWinget([string] $id, [string] $overrideArgs) {
    $winget = Get-Command winget.exe -ErrorAction SilentlyContinue
    if (-not $winget) {
        throw "winget.exe was not found. Install $id manually, then retry."
    }
    $arguments = @("install", "--id", $id, "-e", "--accept-source-agreements", "--accept-package-agreements")
    if ($overrideArgs) {
        $arguments += @("--override", $overrideArgs)
    }
    Write-Host "winget $($arguments -join ' ')"
    & $winget.Source @arguments
    if ($LASTEXITCODE -ne 0) {
        throw "winget failed to install $id (exit code $LASTEXITCODE)."
    }
}

if (-not (Get-CargoPath)) {
    Write-Host "Installing Rustup..."
    Install-WithWinget "Rustlang.Rustup" $null
    Update-ProcessPath
}
$cargo = Get-CargoPath
if (-not $cargo) {
    throw "cargo.exe was not found after the Rustup installation."
}

$rustup = Join-Path (Split-Path -Parent $cargo) "rustup.exe"
if (-not (Test-Path $rustup)) {
    throw "rustup.exe was not found next to $cargo."
}
Write-Host "Ensuring the stable toolchain is installed..."
& $rustup default stable
if ($LASTEXITCODE -ne 0) {
    throw "rustup failed to install the stable toolchain."
}

if (-not (Test-VcBuildTools)) {
    Write-Host "Installing Visual Studio 2022 Build Tools with the C++ workload (several GB, this takes a while)..."
    Install-WithWinget "Microsoft.VisualStudio.2022.BuildTools" "--passive --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
}
if (-not (Test-VcBuildTools)) {
    throw "The MSVC C++ build tools validation failed. Install the 'Desktop development with C++' workload manually, then retry."
}

Update-ProcessPath
Write-Host "cargo: $(& $cargo --version)"
Write-Host "rustc: $(& $rustup run stable rustc --version)"
Write-Host "MSVC C++ build tools are ready."
Write-Host "Rust build environment is ready. Restart your terminal so PATH changes take effect."
