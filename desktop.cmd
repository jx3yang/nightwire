@echo off
if /i "%~1"=="build" (
    call "%~dp0build.cmd"
    if errorlevel 1 exit /b 1
    powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0desktop.ps1" Update
) else (
    powershell.exe -NoProfile -ExecutionPolicy RemoteSigned -File "%~dp0desktop.ps1" %*
)
exit /b %errorlevel%
