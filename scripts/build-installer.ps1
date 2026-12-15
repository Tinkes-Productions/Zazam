# Builds the Windows installer on this computer, the same way CI does:
# the app and CLI, both plugins, zazam-clr, then the NSIS installer.
# Result: target\release\bundle\nsis\Zazam_<version>_x64-setup.exe
# Needs Rust, the .NET SDK (6 or newer) and Node.js (for npx).
$ErrorActionPreference = "Stop"
Set-Location (Split-Path -Parent $PSScriptRoot)

function Run([string]$exe, [string[]]$arguments) {
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "$exe $($arguments -join ' ') failed ($LASTEXITCODE)" }
}

Run cargo @("build", "--release", "-p", "zazam-app", "-p", "zazam-cli")
Run dotnet @("build", "payload/MonoPayload", "-c", "Release")
Run dotnet @("build", "payload/Il2CppPayload", "-c", "Release")
Run dotnet @("build", "payload/ClrReader", "-c", "Release")

Push-Location crates/app
try { Run npx @("--yes", "@tauri-apps/cli@2", "build", "--config", "tauri.bundle.json") }
finally { Pop-Location }

Get-ChildItem target/release/bundle/nsis/*.exe | ForEach-Object { "Installer: $($_.FullName)" }
