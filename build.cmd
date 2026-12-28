@echo off
setlocal
cd /d "%~dp0" || exit /b 1
if exist "..\.tools\cargo\bin\cargo.exe" (
  set "CARGO_HOME=%CD%\..\.tools\cargo"
  set "RUSTUP_HOME=%CD%\..\.tools\rustup"
  set "PATH=%CD%\..\.tools\cargo\bin;%PATH%"
)
set "CARGO_TARGET_DIR=%CD%\native\target"
echo Building release verifier...
cargo build --manifest-path native\Cargo.toml --locked --release -p nightwire-supervisor || exit /b 1
rem Run a copy so Cargo can replace both release executables on Windows.
copy /y native\target\release\nightwire-supervisor.exe native\target\verify.exe >nul || exit /b 1
echo Building and testing the isolated release...
native\target\verify.exe --verify "%CD%"
if errorlevel 1 (
  echo NOT READY. Check native\target\nightwire-ready\status.json for the last recorded result.
  if exist native\target\nightwire-ready\status.json type native\target\nightwire-ready\status.json
  exit /b 1
)
echo READY
type native\target\nightwire-ready\status.json
