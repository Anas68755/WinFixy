# WinFixy (1-Click PC Rescue)

A small, free Windows GUI utility (Rust + egui) that fixes common PC problems with
one click. Runs elevated (requireAdministrator manifest) and shells out to
PowerShell / built-in Windows tools — nothing is installed, no background service.

**One edition, almost everything fixed.**;
all rescue tools ship in this single binary, the project is supported by donations (see the Donate tab in the app and the section below)

## Fixes (Fixes tab)

| Button | What it does |
| --- | --- |
| Fix Wi-Fi & Internet | Restarts the active network adapter, flushes DNS, renews the IP (scoped to that adapter), then pings 1.1.1.1 to verify |
| Free Up Disk Space | Cleans `%TEMP%` and `C:\Windows\Temp`, reports how much was freed |
| Fix Windows Security (0x87E10BC6) | Re-registers the Security Health UI, starts + verifies the 4 core security services, checks Defender quarantine |
| Fix System Errors | Runs DISM `/RestoreHealth` and SFC `/scannow`, reports the result |
| Unstick Frozen Taskbar / Slow PC | Restarts `explorer.exe` |
| Restore Defender Quarantine | Lists quarantined items first, then restores **all** of them only after you confirm |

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

### Release hardening

`[profile.release]` uses `strip = true`, `lto = true`, `codegen-units = 1`,
`panic = "abort"` and `opt-level = "z"`. No EXE packers (UPX etc.) are used —
packed binaries are a common trigger for Windows Defender false positives.

## Notes

- Windows defender might flag the program as suspicious because it's using powershell
  commands for running the fixes.
- The source is built completely by claude.ai and z.ai while i just added
  the donation links and tested te program.
- All fixes report success/failure honestly (exit codes and service status, not
  wishful thinking). Windows Tamper Protection (0x80070005) is detected and called out.
- In debug builds a worker-task crash is caught and the UI re-enables its
  buttons; release builds use `panic = "abort"` (release hardening).
- No telemetry, no license checks, no key system — the app works fully offline
  (donation links and pages obviously need a browser).
- License: MIT (see `LICENSE`).
