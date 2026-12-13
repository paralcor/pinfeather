@echo off
setlocal DisableDelayedExpansion
if not defined LOCALAPPDATA exit /b 2
if not exist "%~dp0pinfeather.exe" exit /b 3
start "" "%~dp0pinfeather.exe" --preview-data-dir "%LOCALAPPDATA%\Pinfeather-Preview"
