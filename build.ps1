# WinFixy build helper (Windows).
#
#   build.ps1   -> release build (target\release\winfixy.exe)
#
# WinFixy is a single edition: every fix and every rescue tool is compiled in.
# (Windows 10/11; the manifest step in build.rs requires a Windows host.)

$ErrorActionPreference = "Stop"
cargo build --release
