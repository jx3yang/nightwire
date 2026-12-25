# Build and validate the native binaries without starting Discord or installing a task.
param([string]$Config = (Join-Path $env:LOCALAPPDATA 'Nightwire\config.toml'))
$ErrorActionPreference = 'Stop'
$oldCargo = $env:CARGO_HOME
$oldRust = $env:RUSTUP_HOME
$oldPath = $env:Path
Push-Location $PSScriptRoot
try {
    if (-not (Get-Command cargo.exe -ErrorAction SilentlyContinue)) {
        $tools = Join-Path (Split-Path (Split-Path $PSScriptRoot)) '.tools'
        $env:CARGO_HOME = Join-Path $tools 'cargo'
        $env:RUSTUP_HOME = Join-Path $tools 'rustup'
        $env:Path = "$(Join-Path $env:CARGO_HOME 'bin');$oldPath"
    }
    cargo fmt --all -- --check
    if ($LASTEXITCODE) { throw 'Rust formatting failed' }
    cargo clippy --workspace --release --locked --all-targets -- -D warnings
    if ($LASTEXITCODE) { throw 'Clippy failed' }
    cargo build --release --workspace --locked
    if ($LASTEXITCODE) { throw 'Release build failed' }
    cargo test --workspace --release --locked
    if ($LASTEXITCODE) { throw 'Native tests failed' }
    if (Test-Path -LiteralPath $Config -PathType Leaf) {
        & '.\target\release\nightwire.exe' --check $Config
        if ($LASTEXITCODE) { throw 'Configuration or database check failed' }
    }
} finally {
    Pop-Location
    $env:CARGO_HOME = $oldCargo
    $env:RUSTUP_HOME = $oldRust
    $env:Path = $oldPath
}
