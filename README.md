# WinFixy (1-Click PC Rescue)

A small, free Windows GUI utility (Rust + egui) that fixes common PC problems with
one click. Runs elevated (requireAdministrator manifest) and shells out to
PowerShell / built-in Windows tools — nothing is installed, no background service.

**One edition, everything unlocked.** WinFixy used to have a paid Pro Rescue Pack;
the lock is gone — all rescue tools ship in this single binary, and the project is
supported by donations instead (see the Donate tab in the app and the section below).

## Fixes (Fixes tab)

Every fix is a button. **Preview before running** is on by default: clicking a
fix first shows the exact commands it will run and any side effects, and you
confirm. Type in the search box to filter (try `wifi`, `sound`, `slow`, `printer`).

| Fix | What it does |
| --- | --- |
| Fix Wi-Fi & Internet | Restarts the active network adapter, flushes DNS, renews the IP (scoped to that adapter), then pings 1.1.1.1 to verify |
| Free Up Disk Space | Cleans `%TEMP%` and `C:\Windows\Temp`, reports how much was freed |
| Fix Windows Security (0x87E10BC6) | Re-registers the Security Health UI, starts + verifies the 4 core security services, lists Defender quarantine (read-only) |
| Fix System Errors | Runs DISM `/RestoreHealth` and SFC `/scannow` |
| Reset Network Stack | Winsock + TCP/IP reset, DNS and ARP flush (restart needed) |
| Fix Windows Update | Renames the update cache folders (kept as `*.old.<timestamp>`) and restarts the update services |
| Fix Stuck Printer | Clears the print queue and restarts the spooler |
| Fix Icons & Thumbnails | Rebuilds the icon and thumbnail cache |
| Fix No Sound / Fix Bluetooth | Restarts the Windows audio / Bluetooth services |
| Fix Wrong Date & Time | Re-syncs the clock with Windows time |
| Reset Microsoft Store | Runs `wsreset` |
| Scan Disk for Errors | Read-only `chkdsk C: /scan` |
| Empty Recycle Bin | Permanently empties the Recycle Bin |
| Unstick Frozen Taskbar / Slow PC | Restarts `explorer.exe` |
| Fix Broken .exe & File Associations | Resets the system file types for `.exe .com .bat .cmd .lnk .msi .reg` and removes per-user overrides |
| Fix Black Screen / Flicker | Restarts the graphics adapter (disable/enable) and lists the driver. The tab also shows the shortcut keys (Win+Ctrl+Shift+B, Win+P, ...) |
| Fix Missing Network Adapter | Re-enables disabled adapters, rescans hardware, restarts the network services |
| Fix Slow Boot | Opens the **Startup** tab |
| Find What's Eating Disk Space | Opens the **Disk** tab |
| Review Defender Quarantine | Opens Windows Security's own *Protection history* page (WinFixy never restores quarantined files itself) |

**Run All Fixes** runs the routine, safe-to-repeat fixes one after another with
a combined report. It asks for confirmation first and lists what is *not*
included (Recycle Bin, graphics restart, network reset/adapter repair, update
reset, printer and Bluetooth) because those have side effects you should choose
deliberately.

After every task a **Before → After** card shows free disk space, free memory
and whether the internet is reachable.

## Startup tab (slow boot)

Lists the apps that launch at sign-in (the registry `Run` keys) with the last boot
time. Each switch uses the same `StartupApproved` flags as Task Manager, so
nothing is deleted and every change is reversible.

## Disk tab

A **read-only** scan of a drive or folder showing the biggest folders and
files, with *Scan inside* and *Show in Explorer* shortcuts. Nothing is deleted.

## Rescue tools (Rescue Tools tab)

| Tool | What it does |
| --- | --- |
| Run Full 1-Click Rescue Sequence | Creates a System Restore point first, then runs network repair, junk cleanup, Windows Security check and shell refresh — with one summary report |
| Create System Restore Point | `Checkpoint-Computer` with restore frequency temporarily relaxed |
| Export PC Health Report (.txt) | OS, CPU, RAM, disks, uptime, Defender and network info to a timestamped .txt on your Desktop |
| Custom DNS Profiles | Save DNS server pairs (e.g. Cloudflare, Quad9) and apply or reset them per network adapter; persisted to `%APPDATA%\\winfixy\\dns_profiles.txt` |

## Donate (Donate tab)

WinFixy is free — donations keep it that way. The Donate tab has one button per
currency:

* **Donate in CTC** — opens the CTC pay link (`https://nc-wallet.com/pay/donatee`)
  in your browser, with a scannable QR code shown right beside the button.
* Crypto address buttons (BTC, ETH, USDT TRC-20, LTC, DOGE, XMR, SOL, XRP, TRX,
  BNB BEP-20, BCH, DASH) — copy the wallet address to your clipboard in one click;
  the address is displayed too so you can verify it before sending.

### Adding your wallet addresses (developers)

Everything lives in one table: [`src/donations.rs`](src/donations.rs).

* `Kind::Url` entries open `value` in the browser (payment links).
* `Kind::Address` entries copy `value` to the clipboard.
* Replace each `PASTE-YOUR-...-HERE` placeholder with your real address — buttons
  with placeholders render disabled with a reminder.
* Optional QR: drop a PNG into `assets/` and add
  `qr: Some(include_bytes!("../assets/your_qr.png"))` to the entry (see the CTC
  entry for a working example; `assets/qr_ctc.png` is checked in).

## Build

```
cargo build --release        # or: powershell -File build.ps1
```

Result: `target\release\winfixy.exe` (Windows 10/11; the manifest step in
`build.rs` requires a Windows host for the resource compilation. Cross-checking
from other OSes works with `cargo check`.)

GitHub Actions also publishes the executable as a downloadable artifact on each
successful CI run. Open the run's **Summary** page and download the
`winfixy-<commit-sha>` artifact. For a versioned release, push a `v*` tag or run
the **Release** workflow manually; those builds include a SHA256 checksum.

### Verify your download

Every release and every build of `main` is built by GitHub Actions, never on a
personal PC, and ships with:

* a **SHA-256** checksum (`winfixy.exe.sha256`),
* a **build provenance attestation** — check it with
  `gh attestation verify winfixy.exe --repo <owner>/WinFixy`,
* a **VirusTotal** report linked from the release notes (add a free API key as the
  repository secret `VT_API_KEY` to enable the upload).

**VirusTotal report for the compiled build:** [view the scan](https://www.virustotal.com/gui/file/73758bc090740cda36985fbf45f9747c797db70785fe1e4297bc9d135f2820b8/detection) (SHA-256 `73758bc090740cda36985fbf45f9747c797db70785fe1e4297bc9d135f2820b8`). Compare that hash with your download: `certutil -hashfile winfixy.exe SHA256`. Each new release links its own report in the release notes.

The exe also carries full version information (File properties → Details).
If Windows SmartScreen shows a warning for an unsigned build, choose
*More info → Run anyway*; the checks above let you confirm the file first.

### Release hardening

`[profile.release]` uses `strip = true`, `lto = true`, `codegen-units = 1`,
`panic = "abort"` and `opt-level = "z"`. No EXE packers (UPX etc.) are used —
packed binaries are a common trigger for Windows Defender false positives.

## Notes

- **Activity log:** everything WinFixy does is appended to
  `%LOCALAPPDATA%\WinFixy\logs\winfixy.log` (use *Open log* in the footer). The log
  stays on your PC.
- **Display scaling:** the layout reflows to the window size and honours Windows
  display scaling; the footer has UI zoom buttons (also Ctrl + / Ctrl −).

- All fixes report success/failure honestly (exit codes and service status, not
  wishful thinking). Windows Tamper Protection (0x80070005) is detected and called out.
- In debug builds a worker-task crash is caught and the UI re-enables its
  buttons; release builds use `panic = "abort"` (release hardening).
- No telemetry, no license checks, no key system — the app works fully offline
  (donation links and pages obviously need a browser).
- License: MIT (see `LICENSE`).
