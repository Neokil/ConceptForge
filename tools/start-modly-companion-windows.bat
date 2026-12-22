@echo off
setlocal EnableExtensions DisableDelayedExpansion
rem Updates ConceptForge, stops a companion that is already running, and starts the new one.
rem Arguments (UniRig folder, Modly workspace, Python) are passed on to run-modly-companion-windows.bat.
rem Everything after the update is one block so that Windows has read it before git changes this file.

if not defined CONCEPTFORGE_CHARACTER_PORT set "CONCEPTFORGE_CHARACTER_PORT=8767"
set "COMPANION_REPO=%~dp0.."

(
  where git >nul 2>nul && (
    echo Updating ConceptForge...
    git -C "%COMPANION_REPO%" pull --ff-only || echo Could not update; starting the version that is already here.
  ) || echo Git was not found; starting the version that is already here.
  for /f "tokens=5" %%p in ('netstat -ano ^| findstr /r /c:":%CONCEPTFORGE_CHARACTER_PORT% .*LISTENING"') do (
    echo Stopping the companion that is already running ^(process %%p^)...
    taskkill /f /pid %%p >nul
  )
  call "%~dp0run-modly-companion-windows.bat" %*
  exit /b
)
