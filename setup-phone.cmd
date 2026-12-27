@echo off
setlocal
set "ts=%ProgramFiles%\Tailscale\tailscale.exe"
set "nw=%~dp0native\target\release\nightwire.exe"
if not exist "%nw%" (
  echo Build Nightwire in release mode first.
  goto failed
)
if not exist "%ts%" (
  winget install --id Tailscale.Tailscale --exact --source winget
  if not exist "%ts%" goto failed
)
"%ts%" status >nul 2>&1
if errorlevel 1 (
  "%ts%" up
  if errorlevel 1 goto failed
)
echo Connect your phone to Tailscale using the same account, then press any key.
pause >nul
"%nw%" phone
if errorlevel 1 goto failed
pause
exit /b 0
:failed
echo Setup incomplete. Check Tailscale on both devices and try again.
pause
exit /b 1
