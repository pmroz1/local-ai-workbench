# Run from the extracted portable folder. No elevation or network required.
[CmdletBinding()]
param(
    [string]$InstallRoot = (Join-Path $env:LOCALAPPDATA 'Programs\LocalAIWorkbench'),
    [switch]$NoShortcut,
    [switch]$Uninstall
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$version = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'VERSION.txt') -Raw).Trim()
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
$root = [IO.Path]::GetFullPath($InstallRoot)
$dir = Join-Path $root $version
$exe = Join-Path $dir 'local-ai-workbench.exe'
if ([IO.Path]::GetFullPath($PSScriptRoot) -eq $dir) { throw 'Run this script from the extracted distribution folder.' }
$files = @('local-ai-workbench.exe','README.md','VERSION.txt','THIRD-PARTY-NOTICES.txt',
    'extensions/clean-notes.json','extensions/research-brief.json','assets/diagnostic-api.json',
    'assets/video-diagnostic-api.json','crates/knowledge/tests/field-notes.pdf','ARCHITECTURE.md','ROADMAP.md','TASKS.md')
$hashes = @{}
foreach ($line in Get-Content -LiteralPath (Join-Path $PSScriptRoot 'SHA256SUMS.txt')) {
    if ($line -notmatch '^([a-fA-F0-9]{64})  (.+)$') { throw 'Malformed checksum entry' }
    $hashes[$Matches[2]] = $Matches[1]
}
foreach ($name in $files) {
    $source = Join-Path $PSScriptRoot $name
    if ((Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash -ne $hashes[$name]) {
        throw "Failed integrity check for $name"
    }
}
if (!$NoShortcut) {
    $programs = [Environment]::GetFolderPath('Programs')
    $shortcut = Join-Path $programs "Local AI Workbench $version.lnk"
}
if ($Uninstall) {
    if (!(Test-Path -LiteralPath $dir -PathType Container)) { throw 'This version is not installed' }
    foreach ($sub in @('','extensions','assets','crates','crates/knowledge','crates/knowledge/tests')) {
        $folder = if ($sub) { Join-Path $dir $sub } else { $dir }
        if ((Test-Path -LiteralPath $folder) -and ((Get-Item -LiteralPath $folder).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Cannot uninstall through a reparse point'
        }
    }
    foreach ($name in $files) {
        $installed = Join-Path $dir $name
        if (Test-Path -LiteralPath $installed -PathType Leaf) {
            if ((Get-FileHash -LiteralPath $installed -Algorithm SHA256).Hash -eq $hashes[$name]) {
                Remove-Item -LiteralPath $installed
            } else { Write-Warning "Keeping modified file $installed" }
        }
    }
    if (!$NoShortcut -and (Test-Path -LiteralPath $shortcut)) {
        $shell = New-Object -ComObject WScript.Shell
        if ($shell.CreateShortcut($shortcut).TargetPath -eq $exe) { Remove-Item -LiteralPath $shortcut }
    }
    foreach ($sub in @('extensions','assets','crates/knowledge/tests','crates/knowledge','crates','')) {
        $folder = if ($sub) { Join-Path $dir $sub } else { $dir }
        if ((Test-Path -LiteralPath $folder -PathType Container) -and !(Get-ChildItem -LiteralPath $folder -Force)) {
            [IO.Directory]::Delete($folder,$false)
        }
    }
    Write-Output 'Uninstalled matching application files. The user profile was preserved.'
    return
}
if (Test-Path -LiteralPath $dir) { throw "Destination already exists. Choose a new root or uninstall the previous copy first: $dir" }
if (!$NoShortcut -and (Test-Path -LiteralPath $shortcut)) { throw 'Start menu shortcut already exists.' }
foreach ($name in $files) {
    $destination = Join-Path $dir $name
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($destination))
    [IO.File]::Copy((Join-Path $PSScriptRoot $name),$destination,$false)
    if ((Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash -ne $hashes[$name]) { throw "Copy failed: $name" }
}
if (!$NoShortcut) {
    $shell = New-Object -ComObject WScript.Shell
    $link = $shell.CreateShortcut($shortcut)
    $link.TargetPath = $exe
    $link.WorkingDirectory = $dir
    $link.Save()
}
Write-Output "Installed $exe"
