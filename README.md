<div align="center">

# 🛠️ WinFixy

### Fix your Windows PC in one click — and see exactly what it does before it does it.

Free • Open source • No telemetry • No installer • No ads

[![Platform](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D4?logo=windows&logoColor=white)](#-quick-start)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-dea584?logo=rust&logoColor=white)](#-build-from-source)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![CI](https://github.com/Anas68755/WinFixy/actions/workflows/ci.yml/badge.svg)](https://github.com/Anas68755/WinFixy/actions/workflows/ci.yml)

🌐 **English** | [العربية](README.ar.md)

[**⬇ Download**](../../releases/latest) · [**What it fixes**](#-what-it-fixes) · [**Is it safe?**](#-is-it-safe) · [**Support the project**](#-support-winfixy)

</div>

<!-- Add a screenshot here:  ![WinFixy](docs/screenshot.png) -->

---

## ✨ Why WinFixy?

Windows problems have well-known fixes, but they're scattered across PowerShell
commands, registry tweaks and forum threads. WinFixy puts the proven ones behind
**one button each** — and is built so you never have to trust it blindly.

- **One click, not twenty commands.** Wi-Fi down? Sound gone? Updates stuck? Click, done.
- **Preview before you run.** Every fix shows the exact commands and side effects first. You confirm.
- **Run All** for a full tune-up, with a clear warning and a combined report.
- **Before → After.** See free disk space, free memory and internet status change after each task.
- **Search** across all fixes: type `sound`, `slow`, `printer`, `black screen`.
- **Honest results.** Success and failure come from real exit codes and service states, not wishful thinking.
- **Light and portable.** One small `.exe`. Nothing is installed, no background service.
- **Scales with your screen.** Responsive layout, Windows display scaling, and built-in UI zoom.
- **English and Arabic.** Switch the whole app (including right-to-left Arabic text) with the language button in the footer. Your choice is remembered.

## 🔧 What it fixes

| Problem | WinFixy does |
| --- | --- |
| No internet / Wi-Fi keeps dropping | Restarts the adapter, flushes DNS, renews the IP, tests the connection |
| Network adapter missing | Re-enables adapters, rescans hardware, restarts network services |
| Network completely broken | Winsock + TCP/IP reset |
| Windows Update stuck or failing | Resets the update cache and services (old folders are kept, not deleted) |
| Windows Security won't open (`0x87E10BC6`) | Re-registers the app, verifies the core security services |
| Corrupt system files | DISM `/RestoreHealth` + SFC `/scannow` |
| Programs won't open / broken `.exe` associations | Restores the Windows defaults for `.exe .com .bat .cmd .lnk .msi .reg` |
| Black screen or flickering display | Restarts the graphics adapter — plus an on-screen cheat sheet of the rescue keys (Win+Ctrl+Shift+B and friends) |
| No sound | Restarts the Windows audio services |
| Bluetooth won't connect | Restarts the Bluetooth service |
| Wrong date and time | Re-syncs with Windows time |
| Stuck print jobs | Clears the print queue, restarts the spooler |
| Blank icons / thumbnails | Rebuilds the icon cache |
| Frozen taskbar / slow desktop | Restarts Windows Explorer |
| Microsoft Store acting up | Resets the Store cache |
| Disk full | Cleans temp files, empties the Recycle Bin, and shows what's using the space |
| Disk errors | Read-only `chkdsk` scan |

### Beyond one-click fixes

- **🚀 Startup tab — fix slow boot.** See every app that launches at sign-in and the
  last boot time. Switch apps off or on with the same flags Task Manager uses —
  nothing is deleted, everything is reversible.
- **💽 Disk tab — find what's eating your space.** A **read-only** scan of any drive or
  folder showing the biggest folders and files, with *Scan inside* and *Show in Explorer*.
- **🧰 Rescue Tools tab.** Full 1-Click Rescue Sequence (creates a System Restore point
  first), System Restore point, PC Health Report export (.txt), and saved Custom DNS
  profiles (Cloudflare, Quad9, ...).

## 🛡️ Is it safe?

WinFixy changes real system settings, so it earns trust the hard way:

- **Open source (MIT).** Every command it runs is in this repository. Read it.
- **Preview mode.** The default. Nothing runs until you've seen what it will do.
- **Activity log.** Everything WinFixy does is written to
  `%LOCALAPPDATA%\WinFixy\logs\winfixy.log` (button in the app). It never leaves your PC.
- **No telemetry, no accounts, no license keys, no network calls of its own.**
- **Reversible by design.** Update folders are renamed, not deleted. Startup apps are toggled, not removed.
  Defender quarantine is *not* touched — WinFixy only opens Windows Security's own history page.
- **Built in public.** Releases are compiled by GitHub Actions, not on a personal PC, with a
  signed **build provenance attestation**, a **SHA-256** checksum and a **VirusTotal** scan.
- **No packers, no obfuscation.** A plain MSVC build with full version information.

### Verify your download

```powershell
# 1. Compare the checksum with the .sha256 file on the release page
certutil -hashfile winfixy.exe SHA256

# 2. Prove it was built by this repository's workflow (needs the GitHub CLI)
gh attestation verify winfixy.exe --repo Anas68755/WinFixy
```

🔍 **VirusTotal report for a compiled build:**
[view the scan](https://www.virustotal.com/gui/file/73758bc090740cda36985fbf45f9747c797db70785fe1e4297bc9d135f2820b8/detection)
(SHA-256 `73758bc090740cda36985fbf45f9747c797db70785fe1e4297bc9d135f2820b8`).
Each release links its own report in the release notes.

## 🚀 Quick start

1. Download `winfixy.exe` from the [latest release](../../releases/latest).
2. Double-click it and accept the Windows admin prompt (UAC).
3. Pick a fix — or press **Run All Fixes**.

**Requirements:** Windows 10 or 11. Nothing to install.

## ❓ FAQ

**Why does it ask for administrator rights?**
Restarting services, repairing system files and resetting the network stack all require
them. The app declares this in its manifest so Windows asks once, up front.

**Windows SmartScreen shows a warning.**
Builds aren't code-signed yet, and SmartScreen warns about any new, unsigned program.
Verify the checksum and attestation above, then choose *More info → Run anyway*.

**Why does my antivirus mention PowerShell?**
Several fixes run built-in Windows tools (PowerShell, DISM, SFC, netsh). They run hidden so no
console windows flash up. Preview mode shows the commands, and the log records them.

**Can it break something?**
Each fix lists its side effects before it runs. Create a restore point first with
*Rescue Tools → Create System Restore Point* if you want extra safety.

**Does it need internet?**
Not for most fixes. DISM may need it to download repair files.

## 💛 Support WinFixy

WinFixy is free and stays free. If it rescued your PC, a donation of any size keeps development going.
The **Donate** tab has buttons for CTC (with a scannable QR code), BTC, ETH and USDT (TRC-20).

## 🧑‍💻 Build from source

```powershell
git clone https://github.com/Anas68755/WinFixy.git
cd WinFixy
cargo build --release        # or: powershell -File build.ps1
```

The result is `target\release\winfixy.exe`. Resource compilation (icon, manifest, version
info) needs a Windows host; `cargo check` and `cargo test` work on any OS.

<details>
<summary><b>Project layout</b></summary>

| File | Purpose |
| --- | --- |
| `src/main.rs` | App shell, fix engines, theme, before/after snapshots |
| `src/fixes.rs` | The fix table, search, preview dialog, Run All |
| `src/extras.rs` | Startup manager and disk usage finder |
| `src/rescue.rs` | Rescue Tools tab |
| `src/donations.rs` | Donate tab — edit the table to change wallets/links |
| `src/applog.rs` | Activity log |
| `build.rs` | Icon, admin manifest, version information |

Release profile: `strip`, `lto`, `codegen-units = 1`, `panic = "abort"`, `opt-level = "z"`.
Releases are produced by `.github/workflows/release.yml` — push a `v*` tag.

</details>

## 📄 License

[MIT](LICENSE) — free to use, modify and share.

<div align="center">

**If WinFixy saved you an afternoon, ⭐ star the repo and tell a friend.**

</div>
