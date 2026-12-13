# WinFixy build helper (Windows).
#
#   build.ps1          -> Free Edition  (cargo build --release)
#   build.ps1 -Pro     -> Pro Edition   (cargo build --release --features pro)
#
# The Pro build refuses to run unless the PRIVATE src/pro.rs is present and
# its embedded public key has been configured (no placeholder left behind).
param([switch]$Pro)

$ErrorActionPreference = "Stop"

if ($Pro) {
    if (-not (Test-Path "src/pro.rs")) {
        Write-Error "src/pro.rs is missing - copy the private Pro module into src/ first (see MAINTAINER.md in the private bundle)."
        exit 1
    }
    $content = Get-Content "src/pro.rs" -Raw
    if ($content -match "REPLACE_WITH_PUBLIC_KEY") {
        Write-Error "PUBLIC_KEY_HEX in src/pro.rs is still the placeholder. Run 'tools/key_admin init' and paste your public key into src/pro.rs."
        exit 1
    }
    cargo build --release --features pro
}
else {
    cargo build --release
}
