@echo off
setlocal
if not defined PINFEATHER_EDITOR_OUT set "PINFEATHER_EDITOR_OUT=%~dp0..\target\native-editor"
if not exist "%PINFEATHER_EDITOR_OUT%" mkdir "%PINFEATHER_EDITOR_OUT%" || exit /b 1
if not defined PINFEATHER_VCVARS64 for %%e in (Community Professional Enterprise BuildTools) do if exist "%ProgramFiles%\Microsoft Visual Studio\2022\%%e\VC\Auxiliary\Build\vcvars64.bat" set "PINFEATHER_VCVARS64=%ProgramFiles%\Microsoft Visual Studio\2022\%%e\VC\Auxiliary\Build\vcvars64.bat"
if not defined PINFEATHER_VCVARS64 exit /b 1
call "%PINFEATHER_VCVARS64%" || exit /b 1
pushd "%PINFEATHER_EDITOR_OUT%" || exit /b 1
cl /nologo /std:c++17 /utf-8 /DUNICODE /D_UNICODE /EHsc /W4 /WX "%~dp0Main.cpp" /Fe:pinfeather-editor.exe ole32.lib user32.lib gdi32.lib advapi32.lib bcrypt.lib /link /SUBSYSTEM:WINDOWS /ENTRY:wmainCRTStartup
set "build_status=%errorlevel%"
popd
exit /b %build_status%
