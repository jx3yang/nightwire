@echo off
setlocal
"%~dp0native\target\release\nightwire.exe" dashboard
if errorlevel 1 (
  echo Dashboard refresh failed. Check the release build and Nightwire profile.
  pause
  exit /b 1
)
start "" "%LOCALAPPDATA%\Nightwire\dashboard.html"
