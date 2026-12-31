# Installs, updates and uninstalls the built installer and checks what is left. It changes this
# Windows account (programs, registry, %LOCALAPPDATA%\ToDo-Hub), so it runs on a throwaway CI
# runner only.
param(
    [Parameter(Mandatory)] [string] $Older,
    [Parameter(Mandatory)] [string] $Newer,
    [Parameter(Mandatory)] [string] $Version
)
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'This test runs in CI only: it installs and removes the app.' }

$id = 'io.github.allornothinghq.todo-hub'
$data = Join-Path $env:LOCALAPPDATA 'ToDo-Hub'
$folder = Join-Path $env:RUNNER_TEMP 'My Apps\ToDo-Hub'
$program = Join-Path $folder 'todo-hub-app.exe'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'ToDo-Hub.lnk'
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$uninstall = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\${id}_is1"
$written = @(
    "HKCU:\Software\Classes\AppUserModelId\$id",
    "HKCU:\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\$id"
)

function Assert($condition, $message) {
    if (-not $condition) { throw "failed: $message" }
    Write-Host "ok: $message"
}

function Install-App($setup, $target) {
    $arguments = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=`"$target`""
    (Start-Process $setup -ArgumentList $arguments -Wait -PassThru).ExitCode
}

function Uninstall-App([switch] $DeleteData) {
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
    if ($DeleteData) { $arguments += '/DELETEDATA' }
    Start-Process (Join-Path $folder 'unins000.exe') -ArgumentList $arguments -Wait
    # The uninstaller finishes in a copy of itself.
    for ($i = 0; $i -lt 60 -and (Test-Path (Join-Path $folder 'unins000.exe')); $i++) {
        Start-Sleep -Seconds 1
    }
    Start-Sleep -Seconds 5
}

# What the app writes while it runs, when a person has switched these on.
function Add-AppEntries {
    Set-ItemProperty $run -Name 'ToDo-Hub' -Value "`"$program`" --autostart"
    foreach ($key in $written) { New-Item $key -Force | Out-Null }
}

function Test-Autostart { $null -ne (Get-ItemProperty $run).'ToDo-Hub' }

# Neither a test server nor a development switch is in a released program.
$text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes((Resolve-Path 'target\release\todo-hub-app.exe')))
Assert ($text.Contains('TODOHUB_DATA_DIR')) 'the search of the program works'
Assert (-not $text.Contains('TODOHUB_TEST_')) 'no test server in the program'
Assert (-not $text.Contains('TODOHUB_DEBUG_')) 'no development switch in the program'

Assert ((Install-App $Older $folder) -eq 0) 'the older version installs into a folder with a space'
Assert (Test-Path $program) 'the program is there'
Assert (Test-Path (Join-Path $folder 'THIRD-PARTY-NOTICES.txt')) 'the licence notices are there'
$item = (New-Object -ComObject Shell.Application).Namespace((Split-Path $shortcut)).ParseName('ToDo-Hub.lnk')
Assert ($item.ExtendedProperty('System.AppUserModel.ID') -eq $id) 'the shortcut carries the app ID'

# The app runs, as it does when a person updates.
Start-Process $program
for ($i = 0; $i -lt 60 -and -not (Test-Path (Join-Path $data 'todo-hub.db')); $i++) { Start-Sleep -Seconds 1 }
Start-Sleep -Seconds 5
Assert (Test-Path (Join-Path $data 'todo-hub.db')) 'the app made its database'
Assert (Get-Process todo-hub-app -ErrorAction SilentlyContinue) 'the app is running'
Set-Content (Join-Path $data 'kept.txt') 'kept'
Add-AppEntries

Assert ((Install-App $Newer $folder) -eq 0) 'the newer version installs over the running app'
Assert (-not (Get-Process todo-hub-app -ErrorAction SilentlyContinue)) 'the old program was ended'
Assert ((Get-ItemProperty $uninstall).DisplayVersion -eq $Version) "Windows shows version $Version"
Assert (Test-Path (Join-Path $data 'todo-hub.db')) 'the database is kept by an update'
Assert (Test-Path (Join-Path $data 'kept.txt')) 'the data is kept by an update'
Assert (Test-Autostart) 'the autostart entry is kept by an update'

Start-Process $program
Start-Sleep -Seconds 10
Uninstall-App
Assert (-not (Test-Path $program)) 'uninstall removes the program, also while it runs'
Assert (-not (Test-Path $shortcut)) 'the shortcut is gone'
Assert (-not (Test-Autostart)) 'the autostart entry is gone'
foreach ($key in $written) { Assert (-not (Test-Path $key)) "$key is gone" }
Assert (Test-Path (Join-Path $data 'todo-hub.db')) 'uninstall keeps the database'
Assert (Test-Path (Join-Path $data 'kept.txt')) 'uninstall keeps the data'

Assert ((Install-App $Newer $folder) -eq 0) 'it installs again'
Uninstall-App -DeleteData
Assert (-not (Test-Path $data)) 'uninstall removes the data when asked to'

New-Item -ItemType Directory $data | Out-Null
Set-Content (Join-Path $data 'kept.txt') 'kept'
foreach ($bad in $data, (Join-Path $data 'program'), $env:LOCALAPPDATA) {
    Assert ((Install-App $Newer $bad) -ne 0) "it refuses the folder $bad"
}
Assert (Test-Path (Join-Path $data 'kept.txt')) 'the data is untouched'
