# End's close step on real Windows (CI): fake games in a fake Steam library
# and an Epic folder, then `gigaplay-pc.exe close-games <folder>` the way
# Sunshine runs it when an app quits.
#
# - a tool already open before the stream (like Wallpaper Engine): stays open
# - a Steam game started during the stream: closed
# - the Epic app's own game: closed
# - a windowed game: closed politely (WM_CLOSE), reported in the log
param([Parameter(Mandatory = $true)] [string] $Exe)
$ErrorActionPreference = 'Stop'

$root = Join-Path $env:RUNNER_TEMP 'gigaplay-close'
Remove-Item $root -Recurse -Force -ErrorAction SilentlyContinue
$steam = Join-Path $root 'Steam'
$library = Join-Path $root 'Library Two'
$tools = Join-Path $steam 'steamapps\common\Wallpaper'
$games = Join-Path $library 'steamapps\common\Some Game'
$epic = Join-Path $root 'Epic Games\Fort'
New-Item -ItemType Directory -Force $tools, $games, (Join-Path $epic '.egstore') | Out-Null

# libraryfolders.vdf the way Steam writes it (doubled backslashes), and Steam's
# own registry value (forward slashes).
$q = '"'
$vdf = "${q}libraryfolders${q}`n{`n`t${q}0${q}`n`t{`n`t`t${q}path${q}`t`t${q}$($steam.Replace('\', '\\'))${q}`n`t}`n" +
       "`t${q}1${q}`n`t{`n`t`t${q}path${q}`t`t${q}$($library.Replace('\', '\\'))${q}`n`t}`n}`n"
Set-Content -Path (Join-Path $steam 'steamapps\libraryfolders.vdf') -Value $vdf -Encoding ascii
New-Item -Path 'HKCU:\Software\Valve\Steam' -Force | Out-Null
Set-ItemProperty -Path 'HKCU:\Software\Valve\Steam' -Name SteamPath -Value $steam.Replace('\', '/')

$ping = Join-Path $env:SystemRoot 'System32\PING.EXE'
Copy-Item $ping (Join-Path $tools 'tool.exe')
Copy-Item $ping (Join-Path $games 'game.exe')
Copy-Item $ping (Join-Path $epic 'fort.exe')
function Start-Fake([string] $path) {
    Start-Process -FilePath $path -ArgumentList '-n', '600', '127.0.0.1' -WindowStyle Hidden -PassThru
}

$tool = Start-Fake (Join-Path $tools 'tool.exe')
Start-Sleep -Seconds 3

# What the service writes when the car starts an app.
$program = Join-Path $env:ProgramFiles 'Gigaplay'
$data = Join-Path $program 'data'
New-Item -ItemType Directory -Force $data | Out-Null
[string][DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds() | Set-Content (Join-Path $data 'games-since.txt') -NoNewline -Encoding ascii
Start-Sleep -Milliseconds 300

$game = Start-Fake (Join-Path $games 'game.exe')
$fort = Start-Fake (Join-Path $epic 'fort.exe')

# A windowed one (Notepad answers WM_CLOSE by closing). Best effort: the
# runner may not show windows.
$windowed = $null
$notepad = Join-Path $env:SystemRoot 'System32\notepad.exe'
if (Test-Path $notepad) {
    Copy-Item $notepad (Join-Path $games 'notepad.exe')
    $mui = Join-Path $env:SystemRoot 'System32\en-US\notepad.exe.mui'
    if (Test-Path $mui) {
        New-Item -ItemType Directory -Force (Join-Path $games 'en-US') | Out-Null
        Copy-Item $mui (Join-Path $games 'en-US\notepad.exe.mui')
    }
    try { $windowed = Start-Process -FilePath (Join-Path $games 'notepad.exe') -PassThru } catch { Write-Warning "notepad: $_" }
}
Start-Sleep -Seconds 2

$run = Start-Process -FilePath $Exe -ArgumentList 'close-games', ('"' + $epic + '"') -PassThru -Wait
Write-Host "close-games exited with $($run.ExitCode)"
Start-Sleep -Milliseconds 500

$log = Get-ChildItem (Join-Path $program 'logs') -Filter 'gigaplay-pc*' | Sort-Object LastWriteTime | Select-Object -Last 1
Get-Content $log.FullName | Select-String 'closer'

$failed = @()
if ($run.ExitCode -ne 0) { $failed += "close-games exited with $($run.ExitCode) (Sunshine would log a failed step)" }
if ($tool.HasExited) { $failed += 'the tool that was open before the stream got closed' }
if (-not $game.HasExited) { $failed += 'the Steam game started during the stream is still running' }
if (-not $fort.HasExited) { $failed += "the Epic app's own game is still running" }
if ($windowed) {
    if (-not $windowed.HasExited) { $failed += 'the windowed game is still running' }
    elseif (Select-String -Path $log.FullName -Pattern 'closed pid=\d+ name=notepad\.exe' -Quiet) { Write-Host 'notepad closed politely (WM_CLOSE)' }
    else { Write-Warning 'notepad had to be ended (no window found on this runner?)' }
}

Stop-Process -Id $tool.Id -Force -ErrorAction SilentlyContinue
Remove-Item 'HKCU:\Software\Valve\Steam' -Recurse -Force -ErrorAction SilentlyContinue
if ($failed.Count) {
    $failed | ForEach-Object { Write-Host "::error::$_" }
    exit 1
}
Write-Host 'close-games: closed exactly the right things'
