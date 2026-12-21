@echo off
setlocal EnableExtensions DisableDelayedExpansion

if not "%~1"=="" set "CONCEPTFORGE_CHARACTER_HOST=%~1"
if not defined CONCEPTFORGE_CHARACTER_HOST set /p "CONCEPTFORGE_CHARACTER_HOST=Modly LAN IP to listen on [127.0.0.1]: "
if not defined CONCEPTFORGE_CHARACTER_HOST set "CONCEPTFORGE_CHARACTER_HOST=127.0.0.1"
if not defined CONCEPTFORGE_CHARACTER_PORT set "CONCEPTFORGE_CHARACTER_PORT=8767"

if not defined CONCEPTFORGE_MODLY_WORKSPACE if exist "F:\Modly-Models\workspace\." set "CONCEPTFORGE_MODLY_WORKSPACE=F:\Modly-Models\workspace"
if not defined CONCEPTFORGE_MODLY_WORKSPACE set /p "CONCEPTFORGE_MODLY_WORKSPACE=Modly workspace folder: "
if not defined CONCEPTFORGE_MODLY_WORKSPACE goto missing_workspace
set "CONCEPTFORGE_MODLY_WORKSPACE=%CONCEPTFORGE_MODLY_WORKSPACE:"=%"
if not exist "%CONCEPTFORGE_MODLY_WORKSPACE%\." goto missing_workspace

if not defined CONCEPTFORGE_UNIRIG_DIR set /p "CONCEPTFORGE_UNIRIG_DIR=Installed UniRig extension folder: "
if not defined CONCEPTFORGE_UNIRIG_DIR goto missing_unirig
set "CONCEPTFORGE_UNIRIG_DIR=%CONCEPTFORGE_UNIRIG_DIR:"=%"
if not exist "%CONCEPTFORGE_UNIRIG_DIR%\processor.py" goto missing_unirig

if not defined CONCEPTFORGE_UNIRIG_PYTHON if exist "%CONCEPTFORGE_UNIRIG_DIR%\venv\Scripts\python.exe" set "CONCEPTFORGE_UNIRIG_PYTHON=%CONCEPTFORGE_UNIRIG_DIR%\venv\Scripts\python.exe"
if not defined CONCEPTFORGE_UNIRIG_PYTHON set /p "CONCEPTFORGE_UNIRIG_PYTHON=Path to the Python executable Modly uses for UniRig: "
if not defined CONCEPTFORGE_UNIRIG_PYTHON goto missing_python
set "CONCEPTFORGE_UNIRIG_PYTHON=%CONCEPTFORGE_UNIRIG_PYTHON:"=%"
if not exist "%CONCEPTFORGE_UNIRIG_PYTHON%" goto missing_python

set "CONCEPTFORGE_COMPANION_SCRIPT=%~dp0modly_character_companion.py"
powershell.exe -NoLogo -NoProfile -Command "if (-not $env:CONCEPTFORGE_CHARACTER_TOKEN) { $secret = Read-Host 'Paste CONCEPTFORGE_CHARACTER_TOKEN from your ConceptForge .env' -AsSecureString; $env:CONCEPTFORGE_CHARACTER_TOKEN = [System.Net.NetworkCredential]::new('', $secret).Password }; & $env:CONCEPTFORGE_UNIRIG_PYTHON $env:CONCEPTFORGE_COMPANION_SCRIPT --workspace $env:CONCEPTFORGE_MODLY_WORKSPACE --processor (Join-Path $env:CONCEPTFORGE_UNIRIG_DIR 'processor.py') --python $env:CONCEPTFORGE_UNIRIG_PYTHON --host $env:CONCEPTFORGE_CHARACTER_HOST --port $env:CONCEPTFORGE_CHARACTER_PORT; exit $LASTEXITCODE"
set "COMPANION_EXIT_CODE=%ERRORLEVEL%"
pause
exit /b %COMPANION_EXIT_CODE%

:missing_workspace
echo Modly workspace folder not found. Check the workspace path in Modly Settings.
goto failed

:missing_unirig
echo UniRig processor.py not found. Enter the installed UniRig extension folder.
goto failed

:missing_python
echo UniRig Python executable not found. Enter the full path to python.exe used by Modly for UniRig.

:failed
pause
exit /b 1
