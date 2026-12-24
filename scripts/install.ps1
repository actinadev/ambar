# Installs Ambar for the current user. No administrator rights needed.
#   irm https://raw.githubusercontent.com/actinadev/ambar/main/scripts/install.ps1 | iex
# From a downloaded or self-built exe:  .\install.ps1 -From .\ambar.exe
param([string]$From, [string]$Version = 'latest', [string]$Repo = 'actinadev/ambar')

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'   # Invoke-WebRequest is many times slower with the bar
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072

$exe = Join-Path $HOME '.ambar\bin\ambar.exe'
$bin = Split-Path $exe
$work = Join-Path ([IO.Path]::GetTempPath()) ("ambar-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $work | Out-Null
try {
    if ($From) {
        $new = (Resolve-Path $From).Path
    } else {
        $asset = 'ambar-x86_64-pc-windows-msvc.zip'
        $base = if ($Version -eq 'latest') { "https://github.com/$Repo/releases/latest/download" }
                else { "https://github.com/$Repo/releases/download/$Version" }
        Write-Host "Downloading Ambar ($Version)..."
        Invoke-WebRequest "$base/$asset" -OutFile "$work\$asset" -UseBasicParsing
        Invoke-WebRequest "$base/$asset.sha256" -OutFile "$work\sum" -UseBasicParsing
        $want = ((Get-Content "$work\sum" -Raw) -split '\s+')[0]
        $have = (Get-FileHash "$work\$asset" -Algorithm SHA256).Hash
        if ($want -ne $have) { throw "The download is damaged (checksum mismatch). Nothing was installed; try again." }
        Expand-Archive "$work\$asset" -DestinationPath "$work\x" -Force
        $new = "$work\x\ambar.exe"
    }
    $found = & $new --version
    if ($LASTEXITCODE -ne 0) { throw "The program does not start on this computer. Nothing was installed." }
    # The program installs itself: ~\.ambar\bin, PATH, Start menu, ambar:// links (crates/ambar/src/setup.rs).
    # `ambar setup --remove` undoes it.
    & $new setup | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "The installation failed; see the message above." }
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}

# This terminal; new ones find the command by themselves.
if (($env:Path -split ';') -notcontains $bin) { $env:Path += ";$bin" }

Write-Host ""
Write-Host "$found is installed." -ForegroundColor Green
Write-Host "Open 'Ambar' from the Start menu, or type:  ambar"
Write-Host "Terminals and editors that are already open need a restart to find the command."
