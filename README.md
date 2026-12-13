# WinFixy (1-Click PC Rescue)

A small, free Windows GUI utility (Rust + egui) that fixes common PC problems with
one click. Runs elevated (requireAdministrator manifest) and shells out to
PowerShell / built-in Windows tools — nothing is installed, no background service.

## Free fixes

| Button | What it does |
| --- | --- |
| Fix Wi-Fi & Internet | Restarts the active network adapter, flushes DNS, renews the IP (scoped to that adapter), then pings 1.1.1.1 to verify |
| Free Up Disk Space | Cleans `%TEMP%` and `C:\Windows\Temp`, reports how much was freed |
| Fix Windows Security (0x87E10BC6) | Re-registers the Security Health UI, starts + verifies the 4 core security services, checks Defender quarantine |
| Fix System Errors | Runs DISM `/RestoreHealth` and SFC `/scannow`, reports the result |
| Unstick Frozen Taskbar / Slow PC | Restarts `explorer.exe` |
| Restore Defender Quarantine | Lists quarantined items first, then restores **all** of them only after you confirm |

## Editions: Free (this repo) vs Pro Rescue Pack

WinFixy uses an **Open-Core** split: this repository contains the **Free
Edition** only. The **Pro Rescue Pack** ($10 one-time) is a separate, private
build of the same codebase, compiled with the `pro` Cargo feature.

| Feature | Free | Pro |
| --- | --- | --- |
| All 6 free fixes | ✔ | ✔ |
| 1-Click Full Rescue — System Restore point first, then network + junk + security + shell | — | ✔ |
| PC Health Report (.txt export to Desktop) | — | ✔ |
| Custom DNS Profiles — save / apply / reset per adapter | — | ✔ |
| Offline Ed25519-signed license key (activate once, remembered on the PC) | — | ✔ |

The Free Edition binary contains **no Pro code at all**: every Pro feature
lives in the private `src/pro.rs` module, which is gitignored and excluded from
this repository, and is compiled only when the `pro` feature is enabled
(`pro = ["dep:ed25519-dalek"]` keeps even the crypto dependency out of the free
binary). The Free edition's *Get Pro Rescue Pack* tab is a plain info screen.

## Build

```
cargo build --release
```

Maintainers holding the private bundle (`src/pro.rs` + `tools/key_admin`):

```powershell
powershell -File build.ps1 -Pro
# = cargo build --release --features pro, with guards: refuses to build while
# src/pro.rs is missing or PUBLIC_KEY_HEX still holds its placeholder.
```

(Windows 10/11; the manifest step requires a Windows host for the resource
compilation. Cross-checking from other OSes works with `cargo check`.)

### Release hardening

`[profile.release]` uses `strip = true`, `lto = true`, `codegen-units = 1`,
`panic = "abort"` and `opt-level = "z"`. No EXE packers (UPX etc.) are used —
packed binaries are a common trigger for Windows Defender false positives.

## How the Pro licensing works (maintainer overview)

- `tools/key_admin` (private, gitignored) generates an Ed25519 keypair and
  signs per-buyer payloads `RESCUE-PRO-<BUYER_ID>`.
- Only the 32-byte **public** key is embedded in `src/pro.rs`
  (`PUBLIC_KEY_HEX`). The private key never appears in any source file.
- The Pro build verifies the signature **inline inside every Pro action**
  (Full Rescue, Health Report export, DNS apply/reset/refresh) — not just via
  a single boolean flag — and persists the activated key to
  `%APPDATA%\pc_rescue\license.key`, so buyers enter their key once.
- `src/pro.rs` and `tools/` are in `.gitignore`; never force-add them.

## Notes

- All fixes report success/failure honestly (exit codes and service status, not
  wishful thinking). Windows Tamper Protection (0x80070005) is detected and called out.
- In debug builds a worker-task crash is caught and the UI re-enables its
  buttons; release builds use `panic = "abort"` (release hardening).
- License: MIT (see `LICENSE`).
