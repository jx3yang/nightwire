@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0android\build.ps1" %*
exit /b %errorlevel%
