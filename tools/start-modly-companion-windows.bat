@echo off
setlocal EnableExtensions DisableDelayedExpansion

if not "%~1"=="" set "CONCEPTFORGE_UNIRIG_DIR=%~1"
if not "%~2"=="" set "CONCEPTFORGE_MODLY_WORKSPACE=%~2"
if not "%~3"=="" set "CONCEPTFORGE_UNIRIG_PYTHON=%~3"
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

"%CONCEPTFORGE_UNIRIG_PYTHON%" "%~dp0modly_character_companion.py" ^
  --workspace "%CONCEPTFORGE_MODLY_WORKSPACE%" ^
  --processor "%CONCEPTFORGE_UNIRIG_DIR%\processor.py" ^
  --python "%CONCEPTFORGE_UNIRIG_PYTHON%" ^
  --port "%CONCEPTFORGE_CHARACTER_PORT%"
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
