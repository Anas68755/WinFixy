#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! WinFixy — 1-Click PC Rescue
//!
//! Single edition, donation-supported: every fix and every rescue tool is
//! compiled into one binary. There is no license check, no key system and no
//! feature gating anywhere in this codebase — if you find WinFixy useful,
//! the Donate tab offers ways to support the developer.

use eframe::egui;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

mod donations;
mod rescue;

// --------------------------------------------------------------------------
// Process / PowerShell plumbing
// --------------------------------------------------------------------------

#[cfg(windows)]
const CREATE_NO_WINDOW_RAW: u32 = 0x0800_0000;

#[cfg(windows)]
fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW_RAW);
}

#[cfg(not(windows))]
fn apply_no_window(_cmd: &mut Command) {}

struct CmdResult {
    ok: bool,
    output: String,
}

fn run_cmd(program: &str, args: &[&str]) -> CmdResult {
    let mut cmd = Command::new(program);
    cmd.args(args);
    apply_no_window(&mut cmd);
    match cmd.output() {
        Ok(out) => CmdResult {
            ok: out.status.success(),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
            .trim()
            .to_owned(),
        },
        Err(e) => CmdResult {
            ok: false,
            output: format!("Error: {}", e),
        },
    }
}

/// Runs a PowerShell snippet inside try/catch so cmdlet errors become
/// exit code 1 plus a `ERROR|<hresult>|<message>` line on stdout. The HResult
/// is locale-independent, so Tamper Protection (0x80070005) is detectable on
/// non-English Windows too.
fn run_ps(script: &str) -> CmdResult {
    let wrapped = format!(
        "$ErrorActionPreference = 'Stop'\ntry {{\n{}\nexit 0\n}} catch {{\n$hr = '0x{{0:X8}}' -f ($_.Exception.HResult -band 0xFFFFFFFF)\nWrite-Output ('ERROR|' + $hr + '|' + $_.Exception.Message)\nexit 1\n}}",
        script
    );
    run_cmd(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            wrapped.as_str(),
        ],
    )
}

/// First `ERROR|...` line of a failed PS result, human-readable tail.
fn first_err(res: &CmdResult) -> String {
    res.output
        .lines()
        .find(|l| l.starts_with("ERROR|"))
        .map(|l| l.splitn(2, '|').nth(1).unwrap_or(l).trim().to_owned())
        .unwrap_or_else(|| truncate(&res.output, 140))
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_owned()
    } else {
        let t: String = s.chars().take(max_chars).collect();
        format!("{}…", t)
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

/// Last non-empty, non-progress lines of tool output (DISM/SFC print progress
/// bars full of '%' noise that we strip for the report).
fn tail_lines(text: &str, max: usize) -> String {
    let normalized = text.replace('\r', "\n");
    let cleaned: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.contains('%'))
        .collect();
    let start = cleaned.len().saturating_sub(max);
    cleaned[start..].join(" | ")
}

/// Loose IP validation: enough for PS quoting safety and obvious typos.
/// (Used by the DNS profile editor in `rescue.rs`.)
#[cfg(windows)]
fn is_valid_dns(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 45
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == ':')
}

// --------------------------------------------------------------------------
// PowerShell snippets (constants keep the Rust-side call sites readable)
// --------------------------------------------------------------------------

const PS_JUNK_CLEANUP: &str = r#"$before = 0
foreach ($p in @($env:TEMP, 'C:\Windows\Temp')) {
  if (Test-Path -LiteralPath $p) { $before += [int64](Get-ChildItem -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum }
}
Remove-Item -Path @("$env:TEMP\*", 'C:\Windows\Temp\*') -Recurse -Force -ErrorAction SilentlyContinue
$after = 0
foreach ($p in @($env:TEMP, 'C:\Windows\Temp')) {
  if (Test-Path -LiteralPath $p) { $after += [int64](Get-ChildItem -LiteralPath $p -Recurse -Force -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum }
}
Write-Output ('FREED|' + ($before - $after))"#;

const PS_SECUI: &str = r#"$pkgs = @(Get-AppxPackage *Microsoft.SecHealthUI* -AllUsers -ErrorAction SilentlyContinue)
if ($pkgs.Count -eq 0) { Write-Output 'SECUI|NOTFOUND'; exit 0 }
try { $pkgs | Reset-AppxPackage -ErrorAction Stop } catch { }
$failed = 0
foreach ($p in $pkgs) {
  try { Add-AppxPackage -DisableDevelopmentMode -Register ($p.InstallLocation + '\AppXManifest.xml') -ErrorAction Stop }
  catch { $failed++; Write-Output ('REGERR|' + $_.Exception.Message) }
}
if ($failed -eq 0) { Write-Output 'SECUI|OK' } else { exit 1 }"#;

// --------------------------------------------------------------------------
// App state
// --------------------------------------------------------------------------

enum TaskMessage {
    Status(String),
    Report(String),
    QuarantineListed(String),
    /// Health report saved (path enables "Show in Explorer").
    SavedFile(String),
    /// Refreshed adapter list for the DNS profile UI.
    AdapterList(Vec<AdapterInfo>),
    Done(String),
}

#[derive(PartialEq)]
enum Tab {
    Fixes,
    RescueTools,
    Donate,
}

#[derive(Clone)]
struct AdapterInfo {
    if_index: u32,
    /// Read by the adapter list / DNS UI. Silenced in builds that never
    /// read it (non-Windows checks) to keep `cargo check` clean.
    #[cfg_attr(not(windows), allow(dead_code))]
    status: String,
    name: String,
}

struct PcRescueApp {
    active_tab: Tab,
    is_busy: bool,
    status_text: String,
    detail_report: String,
    rx: Option<Receiver<TaskMessage>>,
    quarantine_listed: Option<String>,
    /// Rescue-tool UI state (adapters, DNS profiles, last report path).
    rescue: rescue::RescueState,
    /// Donation tab state (lazily-built QR textures).
    donate_qr: Option<egui::TextureHandle>,
}

// --------------------------------------------------------------------------
// Fix cores — each takes the channel, streams Status updates, sends a Report
// (except the tiny ones) and RETURNS its summary line. Only the task wrappers
// send Done, so any sequence produces exactly one Done.
// --------------------------------------------------------------------------

fn wifi_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status("Finding network adapter...".into()));
    let adapter = find_active_adapter();
    let mut notes: Vec<String> = Vec::new();

    if let Some(ad) = &adapter {
        let _ = tx.send(TaskMessage::Status(format!(
            "Restarting adapter '{}' (brief disconnect)...",
            ad.name
        )));
        // Toggle by InterfaceIndex — the adapter name is never interpolated
        // into a command string, so names with quotes/apostrophes are safe.
        let dis = run_ps(&format!(
            "Disable-NetAdapter -InterfaceIndex {} -Confirm:$false",
            ad.if_index
        ));
        if !dis.ok {
            notes.push(format!(
                "⚠ Could not disable adapter '{}' ({}).",
                ad.name,
                first_err(&dis)
            ));
        } else {
            // Poll until the adapter is actually disabled (no blind sleeps).
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if adapter_status(ad.if_index).as_deref() == Some("Disabled") {
                    break;
                }
                thread::sleep(Duration::from_millis(1000));
            }
            let en = run_ps(&format!(
                "Enable-NetAdapter -InterfaceIndex {} -Confirm:$false",
                ad.if_index
            ));
            if !en.ok {
                notes.push(format!(
                    "⚠ Could not re-enable adapter '{}' — enable it manually in ncpa.cpl!",
                    ad.name
                ));
            } else {
                let deadline = Instant::now() + Duration::from_secs(25);
                let mut up = false;
                while Instant::now() < deadline {
                    if adapter_status(ad.if_index).as_deref() == Some("Up") {
                        up = true;
                        break;
                    }
                    thread::sleep(Duration::from_millis(1000));
                }
                if up {
                    notes.push(format!("✔ Adapter '{}' restarted and back Up.", ad.name));
                } else {
                    notes.push(format!(
                        "⚠ Adapter '{}' re-enabled but not Up yet (may reconnect shortly).",
                        ad.name
                    ));
                }
            }
        }
    } else {
        notes.push("ℹ No active network adapter found — skipped adapter restart.".into());
    }

    let _ = tx.send(TaskMessage::Status("Flushing DNS cache...".into()));
    let flush = run_cmd("ipconfig", &["/flushdns"]);
    if flush.ok {
        notes.push("✔ DNS cache flushed.".into());
    } else {
        notes.push(format!(
            "⚠ Could not flush DNS: {}",
            truncate(&flush.output, 100)
        ));
    }

    // Release/renew scoped to the adapter we toggled (never ALL adapters,
    // so VPN tunnels and other interfaces are left alone).
    if let Some(ad) = &adapter {
        if ad.name.contains('*') || ad.name.contains('?') || ad.name.contains('"') {
            notes.push("ℹ Skipped IP release/renew (unusual adapter name).".into());
        } else {
            let _ = tx.send(TaskMessage::Status(format!(
                "Renewing IP for '{}'...",
                ad.name
            )));
            let rel = run_cmd("ipconfig", &["/release", ad.name.as_str()]);
            let ren = run_cmd("ipconfig", &["/renew", ad.name.as_str()]);
            if rel.ok && ren.ok {
                notes.push(format!("✔ IP released & renewed for '{}'.", ad.name));
            } else if ren.ok {
                notes.push(format!(
                    "✔ IP renewed for '{}' (release step skipped).",
                    ad.name
                ));
            } else {
                notes.push(format!(
                    "ℹ IP renew had an issue on '{}' (static IP adapters skip DHCP — that's fine).",
                    ad.name
                ));
            }
        }
    }

    let _ = tx.send(TaskMessage::Status("Testing internet connection...".into()));
    thread::sleep(Duration::from_secs(2));
    // ping exits 0 on any reply — locale-independent, unlike parsing "TTL=".
    let ping = run_cmd("ping", &["-n", "2", "1.1.1.1"]);
    let summary = if ping.ok {
        notes.push("✔ Internet is online (ping to 1.1.1.1 OK).".into());
        "Done! Network repair finished — internet is online.".to_owned()
    } else {
        notes.push("⚠ Ping to 1.1.1.1 failed — check router/ISP if you're still offline.".into());
        "Done with warnings — internet test failed, see report.".to_owned()
    };
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    summary
}

fn system_errors_core(tx: &Sender<TaskMessage>) -> String {
    let mut notes: Vec<String> = Vec::new();

    let _ = tx.send(TaskMessage::Status(
        "Running DISM health restore (this can take 10-20 mins)...".into(),
    ));
    let dism = run_cmd("dism", &["/Online", "/Cleanup-Image", "/RestoreHealth"]);
    if dism.ok {
        notes.push("✔ DISM component store repaired (exit code 0).".into());
    } else {
        notes.push(format!(
            "⚠ DISM ended with an error ({}).",
            tail_lines(&dism.output, 2)
        ));
    }

    let _ = tx.send(TaskMessage::Status(
        "Running System File Checker (sfc /scannow)...".into(),
    ));
    let sfc = run_cmd("sfc", &["/scannow"]);
    let sfc_lower = sfc.output.to_lowercase();
    if sfc.ok && sfc_lower.contains("did not find any integrity violations") {
        notes.push("✔ SFC: no integrity violations found.".into());
    } else if sfc.ok {
        notes.push(format!(
            "ℹ SFC finished — check details: {}",
            tail_lines(&sfc.output, 2)
        ));
    } else {
        notes.push(format!(
            "⚠ SFC ended with an error ({}).",
            tail_lines(&sfc.output, 2)
        ));
    }

    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    "Done! Windows system image and file scan complete — details in report.".to_owned()
}

fn junk_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Measuring & cleaning Windows + user temp folders...".into(),
    ));
    let res = run_ps(PS_JUNK_CLEANUP);
    let mut freed_bytes: i64 = -1;
    for line in res.output.lines() {
        if let Some(v) = line.strip_prefix("FREED|") {
            freed_bytes = v.trim().parse().unwrap_or(-1);
        }
    }
    let summary = if freed_bytes > 0 {
        format!(
            "Done! Temp junk cleaned — freed {}.",
            format_bytes(freed_bytes.max(0) as u64)
        )
    } else if freed_bytes == 0 {
        "Done! Temp folders cleaned — they were already empty.".to_owned()
    } else {
        "Done! Temp folders cleaned (size could not be measured).".to_owned()
    };
    let _ = tx.send(TaskMessage::Report(summary[6..].to_owned()));
    summary
}

fn unstick_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Restarting Windows Explorer & refreshing desktop...".into(),
    ));
    let mut notes: Vec<String> = Vec::new();
    let kill = run_cmd("taskkill", &["/F", "/IM", "explorer.exe"]);
    if kill.ok {
        notes.push("✔ explorer.exe stopped.".into());
    } else {
        notes.push("ℹ explorer.exe was not running — starting it.".into());
    }
    thread::sleep(Duration::from_millis(800));
    let _ = Command::new("explorer.exe").spawn();
    thread::sleep(Duration::from_secs(1));
    let check = run_ps(
        "if (Get-Process -Name explorer -ErrorAction SilentlyContinue) { Write-Output 'RUNNING' } else { exit 1 }",
    );
    if check.output.contains("RUNNING") {
        notes.push("✔ Shell (explorer.exe) is running again.".into());
    } else {
        notes.push(
            "⚠ Could not confirm explorer.exe is back — log off/on if the taskbar is missing."
                .into(),
        );
    }
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    "Done! Desktop shell refreshed.".to_owned()
}

fn security_core(tx: &Sender<TaskMessage>) -> String {
    let mut notes: Vec<String> = Vec::new();
    let mut problems = 0usize;

    let _ = tx.send(TaskMessage::Status(
        "Step 1/3: Re-registering Windows Security UI...".into(),
    ));
    let res = run_ps(PS_SECUI);
    if res.output.contains("SECUI|OK") {
        notes.push("✔ Security Health UI re-registered.".into());
    } else if res.output.contains("SECUI|NOTFOUND") {
        notes.push("ℹ Security Health UI package not found (it registers on demand when Windows Security opens).".into());
    } else {
        problems += 1;
        let msg = res
            .output
            .lines()
            .find(|l| l.starts_with("REGERR|") || l.starts_with("ERROR|"))
            .map(|l| l.splitn(2, '|').nth(1).unwrap_or(l))
            .unwrap_or("unknown error");
        notes.push(format!(
            "⚠ Could not re-register Security UI: {}",
            truncate(msg, 140)
        ));
    }

    let _ = tx.send(TaskMessage::Status(
        "Step 2/3: Checking core security services...".into(),
    ));
    let services: [(&str, &str); 4] = [
        ("wscsvc", "Security Center"),
        ("WinDefend", "Microsoft Defender Antivirus"),
        ("SecurityHealthService", "Windows Security Health Service"),
        ("mpssvc", "Windows Defender Firewall"),
    ];
    let mut tamper_blocked = false;
    for (svc, display) in services {
        // Only re-enable a service that is explicitly Disabled; default
        // startup types (Manual/Automatic) are left untouched. Start it if
        // stopped, then verify the real status.
        let script = format!(
            "$svc = Get-Service -Name '{0}' -ErrorAction Stop\nif ($svc.StartType -eq 'Disabled') {{ Set-Service -Name '{0}' -StartupType Automatic -ErrorAction Stop }}\nif ($svc.Status -ne 'Running') {{ Start-Service -Name '{0}' -ErrorAction Stop }}\n$check = Get-Service -Name '{0}' -ErrorAction Stop\nif ($check.Status -eq 'Running') {{ Write-Output 'SVC|Running' }} else {{ Write-Output ('SVC|' + $check.Status); exit 1 }}",
            svc
        );
        let res = run_ps(&script);
        let status_line = res.output.lines().find(|l| l.starts_with("SVC|"));
        if let Some(sl) = status_line {
            let st = &sl[4..];
            if st == "Running" {
                notes.push(format!("✔ {} ('{}') is running.", display, svc));
            } else {
                problems += 1;
                notes.push(format!(
                    "⚠ '{}' state: {} (restart the PC and re-run if it stays stopped).",
                    display, st
                ));
            }
        } else if res.output.contains("0x80070005") {
            tamper_blocked = true;
            problems += 1;
            notes.push(format!(
                "⚠ '{}' is protected by Tamper Protection — Windows blocked the change.",
                display
            ));
        } else {
            problems += 1;
            notes.push(format!(
                "⚠ '{}' could not be verified: {}",
                display,
                first_err(&res)
            ));
        }
    }

    let _ = tx.send(TaskMessage::Status(
        "Step 3/3: Checking Defender quarantine...".into(),
    ));
    if let Some(mp) = mpcmdrun_path() {
        let res = run_cmd(mp.to_str().unwrap_or_default(), &["-Restore", "-ListAll"]);
        let lower = res.output.to_lowercase();
        if res.output.is_empty()
            || lower.contains("no item")
            || lower.contains("no quarantined")
            || lower.contains("no threatened")
            || lower.contains("0 items")
        {
            notes.push("✔ Defender quarantine is clean.".into());
        } else {
            problems += 1;
            notes.push("⚠ Quarantined items detected — use 'Restore Defender Quarantine' if a legit ISO/tool got blocked.".into());
        }
    } else {
        notes.push("ℹ Defender's MpCmdRun.exe not found — skipped quarantine check.".into());
    }

    if tamper_blocked {
        notes.push("Tip: Tamper Protection blocks service changes. Temporarily turn it off (Windows Security → Virus & threat protection → Manage settings) and re-run.".into());
    }

    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    if problems == 0 {
        "Done! Windows Security checks all passed.".to_owned()
    } else {
        format!(
            "Done with {} warning(s) — see report. Restart the PC if the panel still won't open.",
            problems
        )
    }
}

fn quarantine_list_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Listing Defender quarantine items...".into(),
    ));
    let Some(mp) = mpcmdrun_path() else {
        let _ = tx.send(TaskMessage::Report(
            "ℹ Could not locate Defender MpCmdRun.exe on this PC.".into(),
        ));
        return "Could not locate Defender MpCmdRun.exe on this PC.".to_owned();
    };
    let res = run_cmd(mp.to_str().unwrap_or_default(), &["-Restore", "-ListAll"]);
    let out = res.output;
    let lower = out.to_lowercase();
    let clean = out.is_empty()
        || lower.contains("no item")
        || lower.contains("no quarantined")
        || lower.contains("no threatened")
        || lower.contains("0 items");
    if clean {
        let _ = tx.send(TaskMessage::QuarantineListed(String::new()));
        let _ = tx.send(TaskMessage::Report(
            "✔ Quarantine is clean — nothing to restore.".into(),
        ));
        return "Done! Defender quarantine is clean.".to_owned();
    }
    if lower.contains("0x80070005") || lower.contains("access is denied") {
        let _ = tx.send(TaskMessage::Report(
            "⚠ Quarantine list is blocked (0x80070005). Temporarily turn Tamper Protection off and retry.".into(),
        ));
        return "Quarantine list blocked by Tamper Protection.".to_owned();
    }
    let _ = tx.send(TaskMessage::QuarantineListed(out.clone()));
    let _ = tx.send(TaskMessage::Report(format!(
        "⚠ Quarantined items found:\n{}\n\nReview the list. Click 'Restore ALL listed items' ONLY if you recognize them (e.g. your own ISO/tool).",
        out
    )));
    "Found quarantined items — review the list above before restoring.".to_owned()
}

fn quarantine_restore_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status("Restoring quarantined items...".into()));
    let Some(mp) = mpcmdrun_path() else {
        return "Could not locate Defender MpCmdRun.exe on this PC.".to_owned();
    };
    let res = run_cmd(mp.to_str().unwrap_or_default(), &["-Restore", "-All"]);
    let lower = res.output.to_lowercase();
    if lower.contains("0x80070005") || lower.contains("access is denied") {
        let _ = tx.send(TaskMessage::Report(
            "⚠ Restore blocked by Tamper Protection (0x80070005). Temporarily turn it off (Windows Security → Virus & threat protection settings), then retry.".into(),
        ));
        return "Restore blocked by Tamper Protection.".to_owned();
    }
    if res.ok {
        let _ = tx.send(TaskMessage::Report(
            "✔ Restore command completed — fresh quarantine state below.".into(),
        ));
        // Re-list so the confirm button reflects reality (and disappears when clean).
        quarantine_list_core(tx);
        "Restore finished — final quarantine state shown above.".to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ MpCmdRun restore failed: {}",
            truncate(&res.output, 200)
        )));
        "Restore failed — see report.".to_owned()
    }
}

// --------------------------------------------------------------------------
// Extra fixes (v0.5)
// --------------------------------------------------------------------------

const PS_WU_RESET: &str = r#"Stop-Service -Name wuauserv,bits,cryptsvc -Force -ErrorAction SilentlyContinue
$ts = Get-Date -Format 'yyyyMMddHHmmss'
if (Test-Path 'C:\Windows\SoftwareDistribution') { Rename-Item 'C:\Windows\SoftwareDistribution' ("SoftwareDistribution.old." + $ts) -ErrorAction Stop }
if (Test-Path 'C:\Windows\System32\catroot2') { Rename-Item 'C:\Windows\System32\catroot2' ("catroot2.old." + $ts) -ErrorAction SilentlyContinue }
Start-Service -Name cryptsvc,bits,wuauserv -ErrorAction Stop
Write-Output 'WU|OK'"#;

const PS_SPOOLER: &str = r#"Stop-Service -Name Spooler -Force -ErrorAction Stop
Remove-Item -Path 'C:\Windows\System32\spool\PRINTERS\*' -Force -ErrorAction SilentlyContinue
Start-Service -Name Spooler -ErrorAction Stop
Write-Output ('SPOOL|' + (Get-Service -Name Spooler).Status)"#;

const PS_ICON_CACHE: &str = r#"Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 600
Remove-Item "$env:LOCALAPPDATA\IconCache.db" -Force -ErrorAction SilentlyContinue
Remove-Item "$env:LOCALAPPDATA\Microsoft\Windows\Explorer\iconcache*" -Force -ErrorAction SilentlyContinue
Remove-Item "$env:LOCALAPPDATA\Microsoft\Windows\Explorer\thumbcache*" -Force -ErrorAction SilentlyContinue
Start-Process explorer.exe
Write-Output 'ICON|OK'"#;

/// Shared shape for single-script fixes: run it, report one line, return the summary.
fn ps_fix_core(
    tx: &Sender<TaskMessage>,
    status: &str,
    script: &str,
    ok_note: &str,
    ok_summary: &str,
    fail_summary: &str,
) -> String {
    let _ = tx.send(TaskMessage::Status(status.into()));
    let res = run_ps(script);
    if res.ok {
        let _ = tx.send(TaskMessage::Report(format!("✔ {}", ok_note)));
        ok_summary.to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!("⚠ {}", first_err(&res))));
        fail_summary.to_owned()
    }
}

fn net_reset_core(tx: &Sender<TaskMessage>) -> String {
    let steps: [(&str, &str, &[&str]); 4] = [
        ("Resetting Winsock catalog...", "netsh", &["winsock", "reset"]),
        ("Resetting TCP/IP stack...", "netsh", &["int", "ip", "reset"]),
        ("Releasing stale DNS entries...", "ipconfig", &["/flushdns"]),
        ("Clearing ARP cache...", "netsh", &["interface", "ip", "delete", "arpcache"]),
    ];
    let mut notes: Vec<String> = Vec::new();
    for (status, prog, args) in steps {
        let _ = tx.send(TaskMessage::Status(status.into()));
        let r = run_cmd(prog, args);
        let name = format!("{} {}", prog, args.join(" "));
        if r.ok {
            notes.push(format!("✔ {}", name));
        } else {
            notes.push(format!("⚠ {} failed: {}", name, truncate(&r.output, 100)));
        }
    }
    notes.push("ℹ Restart your PC to finish the network reset.".into());
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    "Done! Network stack reset — restart your PC to finish.".to_owned()
}

fn task_net_reset(tx: Sender<TaskMessage>) {
    let s = net_reset_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_wu_reset(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Resetting Windows Update components...",
        PS_WU_RESET,
        "Windows Update cache reset (old folders kept as *.old.<timestamp>). Check for updates again.",
        "Done! Windows Update reset — try checking for updates now.",
        "Windows Update reset failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_spooler(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Clearing the print queue & restarting the spooler...",
        PS_SPOOLER,
        "Print queue cleared and Print Spooler restarted.",
        "Done! Stuck print jobs cleared.",
        "Could not restart the Print Spooler — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_icon_cache(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Rebuilding icon & thumbnail cache...",
        PS_ICON_CACHE,
        "Icon and thumbnail caches deleted; Explorer restarted (they rebuild automatically).",
        "Done! Icons and thumbnails will rebuild in a moment.",
        "Icon cache rebuild failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

// --------------------------------------------------------------------------
// Task wrappers — exactly one Done per button press
// --------------------------------------------------------------------------

fn task_wifi(tx: Sender<TaskMessage>) {
    let s = wifi_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_junk(tx: Sender<TaskMessage>) {
    let s = junk_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_security(tx: Sender<TaskMessage>) {
    let s = security_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_system_errors(tx: Sender<TaskMessage>) {
    let s = system_errors_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_unstick(tx: Sender<TaskMessage>) {
    let s = unstick_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_quarantine_list(tx: Sender<TaskMessage>) {
    let s = quarantine_list_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_quarantine_restore(tx: Sender<TaskMessage>) {
    let s = quarantine_restore_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

// --------------------------------------------------------------------------
// More fixes (v0.6) + the data-driven fix table
// --------------------------------------------------------------------------

macro_rules! ps_task {
    ($name:ident, $status:expr, $script:expr, $note:expr, $ok:expr, $fail:expr) => {
        fn $name(tx: Sender<TaskMessage>) {
            let s = ps_fix_core(&tx, $status, $script, $note, $ok, $fail);
            let _ = tx.send(TaskMessage::Done(s));
        }
    };
}

const PS_AUDIO: &str = r#"Restart-Service -Name AudioEndpointBuilder -Force -ErrorAction Stop
Start-Service -Name Audiosrv -ErrorAction SilentlyContinue
Write-Output ('AUDIO|' + (Get-Service -Name Audiosrv).Status)"#;

const PS_BLUETOOTH: &str = r#"Restart-Service -Name bthserv -Force -ErrorAction Stop
Write-Output ('BT|' + (Get-Service -Name bthserv).Status)"#;

const PS_CLOCK: &str = r#"Set-Service -Name w32time -StartupType Automatic -ErrorAction SilentlyContinue
Start-Service -Name w32time -ErrorAction SilentlyContinue
$o = w32tm /resync /force 2>&1 | Out-String
if ($LASTEXITCODE -ne 0) { throw ('w32tm: ' + $o.Trim()) }
Write-Output 'TIME|OK'"#;

const PS_STORE: &str = r#"Start-Process -FilePath wsreset.exe -Wait -WindowStyle Hidden -ErrorAction Stop
Write-Output 'STORE|OK'"#;

const PS_RECYCLE: &str = r#"Clear-RecycleBin -Force -ErrorAction SilentlyContinue
Write-Output 'BIN|OK'"#;

ps_task!(
    task_audio,
    "Restarting Windows audio services...",
    PS_AUDIO,
    "Audio services restarted. Replug headphones or reselect the output device if needed.",
    "Done! Audio services restarted.",
    "Could not restart audio services — see report."
);
ps_task!(
    task_bluetooth,
    "Restarting the Bluetooth service...",
    PS_BLUETOOTH,
    "Bluetooth Support Service restarted. Toggle Bluetooth off/on in Settings if it still fails.",
    "Done! Bluetooth service restarted.",
    "Could not restart Bluetooth (no Bluetooth adapter?) — see report."
);
ps_task!(
    task_clock,
    "Syncing the system clock...",
    PS_CLOCK,
    "Clock synchronized with the Windows time server.",
    "Done! Clock synced.",
    "Clock sync failed — check your internet connection."
);
ps_task!(
    task_store,
    "Resetting the Microsoft Store cache...",
    PS_STORE,
    "Microsoft Store cache reset (the Store may open by itself).",
    "Done! Microsoft Store cache reset.",
    "Store reset failed — see report."
);
ps_task!(
    task_recycle,
    "Emptying the Recycle Bin...",
    PS_RECYCLE,
    "Recycle Bin emptied.",
    "Done! Recycle Bin emptied.",
    "Could not empty the Recycle Bin — see report."
);

fn disk_scan_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Scanning drive C: for errors (read-only, can take a few minutes)...".into(),
    ));
    let r = run_cmd("chkdsk", &["C:", "/scan"]);
    let tail = tail_lines(&r.output, 4);
    if r.ok {
        let _ = tx.send(TaskMessage::Report(format!("✔ No disk errors found. {}", tail)));
        "Done! Drive C: scan finished — no errors found.".to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ chkdsk reported a problem: {}\nRun `chkdsk C: /f` from an admin prompt (needs a restart) to repair.",
            tail
        )));
        "Drive scan found issues — see report.".to_owned()
    }
}

fn task_disk_scan(tx: Sender<TaskMessage>) {
    let s = disk_scan_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

type TaskFn = fn(Sender<TaskMessage>);

struct FixDef {
    title: &'static str,
    desc: &'static str,
    run: TaskFn,
}

const ESSENTIAL_FIXES: &[FixDef] = &[
    FixDef { title: "Fix Wi-Fi & Internet", desc: "Restarts adapter, flushes DNS & renews IP", run: task_wifi },
    FixDef { title: "Free Up Disk Space", desc: "Clears safe temp & cache files", run: task_junk },
    FixDef { title: "Fix Windows Security (0x87E10BC6)", desc: "Re-registers UI, checks services & quarantine", run: task_security },
    FixDef { title: "Fix System Errors", desc: "Runs DISM & SFC system file repair", run: task_system_errors },
];

const EXTRA_FIXES: &[FixDef] = &[
    FixDef { title: "Reset Network Stack", desc: "Winsock + TCP/IP reset (restart needed)", run: task_net_reset },
    FixDef { title: "Fix Windows Update", desc: "Resets update cache & services", run: task_wu_reset },
    FixDef { title: "Fix Stuck Printer", desc: "Clears print queue, restarts spooler", run: task_spooler },
    FixDef { title: "Fix Icons & Thumbnails", desc: "Rebuilds the icon cache", run: task_icon_cache },
    FixDef { title: "Fix No Sound", desc: "Restarts Windows audio services", run: task_audio },
    FixDef { title: "Fix Bluetooth", desc: "Restarts the Bluetooth service", run: task_bluetooth },
    FixDef { title: "Fix Wrong Date & Time", desc: "Re-syncs the clock with Windows time", run: task_clock },
    FixDef { title: "Reset Microsoft Store", desc: "Clears the Store cache (wsreset)", run: task_store },
    FixDef { title: "Scan Disk for Errors", desc: "Read-only chkdsk of drive C:", run: task_disk_scan },
    FixDef { title: "Empty Recycle Bin", desc: "Permanently deletes recycled files", run: task_recycle },
];

/// Scale-friendly button grid: the column count and button size derive from
/// the available width and the current font height, so it works at any DPI
/// scale, zoom level or window size (1 column when narrow, up to 3 when wide).
fn fix_grid(ui: &mut egui::Ui, id: &str, fixes: &[FixDef], tall: bool) -> Option<TaskFn> {
    let gap = 14.0;
    let line = ui.text_style_height(&egui::TextStyle::Body);
    let avail = ui.available_width();
    let cols = (((avail + gap) / (line * 14.0 + gap)).floor() as usize).clamp(1, 3);
    let w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
    let h = line * if tall { 5.6 } else { 4.6 };
    let mut picked = None;
    egui::Grid::new(id)
        .num_columns(cols)
        .spacing([gap, gap])
        .show(ui, |ui| {
            for (i, f) in fixes.iter().enumerate() {
                let label = format!("{}\n\n{}", f.title, f.desc);
                if ui.add_sized([w, h], egui::Button::new(label)).clicked() {
                    picked = Some(f.run);
                }
                if (i + 1) % cols == 0 {
                    ui.end_row();
                }
            }
        });
    picked
}

// --------------------------------------------------------------------------
// Windows helpers
// --------------------------------------------------------------------------

/// Defender's MpCmdRun.exe lives in a versioned Platform folder; pick the
/// newest. Lexical sort is fine while all versions share the `4.18.` prefix.
fn mpcmdrun_path() -> Option<PathBuf> {
    let base = PathBuf::from(r"C:\ProgramData\Microsoft\Windows Defender\Platform");
    let mut entries: Vec<PathBuf> = fs::read_dir(base)
        .ok()?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();
    entries
        .pop()
        .map(|dir| dir.join("MpCmdRun.exe"))
        .filter(|p| p.exists())
}

fn find_active_adapter() -> Option<AdapterInfo> {
    let res = run_ps(
        "Get-NetAdapter | Where-Object { $_.PhysicalMediaType -ne 'Unspecified' -and $_.Status -ne 'Disabled' } | Sort-Object Status -Descending | Select-Object -First 1 | ForEach-Object { Write-Output ('ADAPTER|' + $_.ifIndex + '|' + $_.Status + '|' + $_.Name) }",
    );
    parse_adapter_output(&res.output).pop()
}

/// Parses `ADAPTER|<ifIndex>|<status>|<name>` lines into adapter structs.
fn parse_adapter_output(output: &str) -> Vec<AdapterInfo> {
    let mut out = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("ADAPTER|") {
            // splitn(3): the adapter name itself may contain '|'
            let mut it = rest.splitn(3, '|');
            let idx = it.next().unwrap_or("");
            let status = it.next().unwrap_or("").to_string();
            let name = it.next().unwrap_or("").to_string();
            if let Ok(if_index) = idx.trim().parse::<u32>() {
                if !name.is_empty() {
                    out.push(AdapterInfo {
                        if_index,
                        status,
                        name,
                    });
                }
            }
        }
    }
    out
}

fn adapter_status(if_index: u32) -> Option<String> {
    let script = format!(
        "$a = Get-NetAdapter -InterfaceIndex {} -ErrorAction SilentlyContinue; if ($a) {{ Write-Output ('STATUS|' + $a.Status) }}",
        if_index
    );
    let res = run_ps(&script);
    res.output
        .lines()
        .find_map(|l| l.strip_prefix("STATUS|").map(str::to_owned))
}

// --------------------------------------------------------------------------
// App plumbing
// --------------------------------------------------------------------------

impl Default for PcRescueApp {
    fn default() -> Self {
        Self {
            active_tab: Tab::Fixes,
            is_busy: false,
            status_text: "Ready. Click any button to fix common Windows issues.".to_owned(),
            detail_report: String::new(),
            rx: None,
            quarantine_listed: None,
            rescue: rescue::RescueState::load(),
            donate_qr: None,
        }
    }
}

impl PcRescueApp {
    /// Spawns a fix task on a worker thread. A panic guard guarantees a `Done`
    /// message even if the job crashes (debug builds), so the UI never locks
    /// up. Release builds use `panic = "abort"` (release hardening).
    fn start_task<F>(&mut self, job: F)
    where
        F: FnOnce(Sender<TaskMessage>) + Send + 'static,
    {
        if self.is_busy {
            return;
        }
        self.detail_report.clear();
        self.quarantine_listed = None;
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.is_busy = true;
        let tx_panic = tx.clone();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || job(tx)));
            if result.is_err() {
                let _ = tx_panic.send(TaskMessage::Done(
                    "The task hit an unexpected error and stopped early. You can try again."
                        .to_owned(),
                ));
            }
        });
    }
}

// --------------------------------------------------------------------------
// UI
// --------------------------------------------------------------------------

impl eframe::App for PcRescueApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain worker messages; drop the receiver once Done arrives so the
        // 100 ms repaint loop stops when idle.
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    TaskMessage::Status(s) => self.status_text = s,
                    TaskMessage::Report(r) => self.detail_report = r,
                    TaskMessage::QuarantineListed(list) => {
                        self.quarantine_listed = if list.is_empty() { None } else { Some(list) };
                    }
                    TaskMessage::SavedFile(p) => self.rescue.last_report_path = Some(p),
                    TaskMessage::AdapterList(list) => {
                        if self
                            .rescue
                            .selected_adapter
                            .map(|i| i >= list.len())
                            .unwrap_or(true)
                        {
                            self.rescue.selected_adapter =
                                list.iter().position(|a| a.status == "Up");
                        }
                        self.rescue.adapters = list;
                    }
                    TaskMessage::Done(s) => {
                        self.status_text = s;
                        self.is_busy = false;
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.rx = None;
        }
        if self.rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(egui::RichText::new("1-Click PC Rescue").color(NEON_CYAN));
            ui.horizontal_wrapped(|ui| {
                for (tab, name) in [
                    (Tab::Fixes, "Fixes"),
                    (Tab::RescueTools, "Rescue Tools"),
                    (Tab::Donate, "Donate"),
                ] {
                    if ui.selectable_label(self.active_tab == tab, name).clicked() {
                        self.active_tab = tab;
                    }
                }
            });

            neon_bar(ui);
            ui.add_space(8.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.active_tab {
                    Tab::Fixes => self.show_free_fixes(ui),
                    Tab::RescueTools => {
                        #[cfg(windows)]
                        self.show_rescue_tab(ui);
                        #[cfg(not(windows))]
                        {
                            ui.label(
                                "WinFixy is a Windows utility. Build it on/for Windows to use \
                                 the rescue tools.",
                            );
                        }
                    }
                    Tab::Donate => self.show_donate_tab(ui),
                });

            ui.add_space(10.0);
            ui.separator();

            ui.horizontal(|ui| {
                if self.is_busy {
                    ui.spinner();
                }
                ui.label(&self.status_text);
            });

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.horizontal(|ui| {
                    let z = ctx.zoom_factor();
                    if ui.small_button("A−").clicked() {
                        ctx.set_zoom_factor((z - 0.1).max(0.6));
                    }
                    ui.small(format!("UI {:.0}%", z * 100.0));
                    if ui.small_button("A+").clicked() {
                        ctx.set_zoom_factor((z + 0.1).min(2.5));
                    }
                    if ui.small_button("Reset").clicked() {
                        ctx.set_zoom_factor(1.0);
                    }
                    ui.small("(Ctrl + / Ctrl − also work)");
                });
                ui.small(
                    "Free & open source (MIT) • If WinFixy helped you, consider a donation — see the Donate tab",
                );
            });
        });
    }
}

impl PcRescueApp {
    fn show_free_fixes(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.is_busy, |ui| {
            if let Some(job) = fix_grid(ui, "fixes_grid", ESSENTIAL_FIXES, true) {
                self.start_task(job);
            }
            ui.add_space(14.0);
            ui.label(egui::RichText::new("MORE FIXES").small().color(NEON_VIOLET));
            ui.add_space(2.0);
            if let Some(job) = fix_grid(ui, "fixes_grid_extra", EXTRA_FIXES, false) {
                self.start_task(job);
            }

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Unstick Frozen Taskbar / Slow PC").clicked() {
                    self.start_task(task_unstick);
                }
                if ui.button("Restore Defender Quarantine").clicked() {
                    self.start_task(task_quarantine_list);
                }
                if self.quarantine_listed.is_some()
                    && ui.button("Restore ALL listed items").clicked()
                {
                    self.start_task(task_quarantine_restore);
                }
            });
        });

        if let Some(list) = &self.quarantine_listed {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label("Defender quarantine contents:");
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .show(ui, |ui| {
                        ui.monospace(list);
                    });
            });
        }

        if !self.detail_report.is_empty() {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(&self.detail_report);
            });
        }
    }
}

// --------------------------------------------------------------------------
// Theme — "Neon Void": deep-space violet with cyan / magenta glow accents
// --------------------------------------------------------------------------

const NEON_CYAN: egui::Color32 = egui::Color32::from_rgb(0, 229, 255);
const NEON_MAGENTA: egui::Color32 = egui::Color32::from_rgb(255, 46, 196);
const NEON_VIOLET: egui::Color32 = egui::Color32::from_rgb(150, 120, 255);
const VOID_BG: egui::Color32 = egui::Color32::from_rgb(10, 7, 30);
const VOID_PANEL: egui::Color32 = egui::Color32::from_rgb(20, 14, 52);
const VOID_BTN: egui::Color32 = egui::Color32::from_rgb(30, 21, 76);

/// Thin cyan→magenta gradient rule under the header.
fn neon_bar(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 4.0),
        egui::Sense::hover(),
    );
    let n = 64;
    for i in 0..n {
        let t0 = i as f32 / n as f32;
        let t1 = (i + 1) as f32 / n as f32;
        let x0 = rect.left() + rect.width() * t0;
        let x1 = rect.left() + rect.width() * t1 + 0.5;
        ui.painter().rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, rect.top()),
                egui::pos2(x1, rect.bottom()),
            ),
            0.0,
            NEON_CYAN.lerp_to_gamma(NEON_MAGENTA, t0),
        );
    }
}

/// Larger fonts, roomier spacing, bigger click targets and the neon palette.
fn apply_theme(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, Rounding, Stroke, TextStyle};
    ctx.style_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(32.0, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(20.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(20.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(16.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(18.0, FontFamily::Monospace)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(12.0, 10.0);
        style.spacing.button_padding = egui::vec2(16.0, 9.0);
        style.spacing.interact_size.y = 38.0;
        style.spacing.combo_width = 300.0;
        // Wrap text (buttons, labels) instead of growing wider than the window.
        style.wrap_mode = Some(egui::TextWrapMode::Wrap);

        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.override_text_color = Some(egui::Color32::from_rgb(232, 230, 255));
        v.panel_fill = VOID_BG;
        v.window_fill = VOID_PANEL;
        v.extreme_bg_color = egui::Color32::from_rgb(6, 4, 20);
        v.faint_bg_color = VOID_PANEL;
        v.hyperlink_color = NEON_CYAN;
        v.window_stroke = Stroke::new(1.5_f32, NEON_VIOLET);
        v.window_rounding = Rounding::same(14.0_f32);
        v.selection.bg_fill = egui::Color32::from_rgb(110, 40, 180);
        v.selection.stroke = Stroke::new(1.5_f32, NEON_CYAN);

        v.widgets.noninteractive.bg_fill = VOID_PANEL;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, egui::Color32::from_rgb(70, 45, 130));
        v.widgets.noninteractive.rounding = Rounding::same(12.0_f32);

        v.widgets.inactive.bg_fill = VOID_BTN;
        v.widgets.inactive.weak_bg_fill = VOID_BTN;
        v.widgets.inactive.bg_stroke = Stroke::new(1.5_f32, egui::Color32::from_rgb(80, 60, 170));
        v.widgets.inactive.fg_stroke = Stroke::new(1.5_f32, egui::Color32::from_rgb(232, 230, 255));
        v.widgets.inactive.rounding = Rounding::same(12.0_f32);

        v.widgets.hovered.bg_fill = egui::Color32::from_rgb(48, 24, 108);
        v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(48, 24, 108);
        v.widgets.hovered.bg_stroke = Stroke::new(2.0_f32, NEON_MAGENTA);
        v.widgets.hovered.fg_stroke = Stroke::new(2.0_f32, egui::Color32::WHITE);
        v.widgets.hovered.rounding = Rounding::same(12.0_f32);
        v.widgets.hovered.expansion = 2.0;

        v.widgets.active.bg_fill = NEON_CYAN;
        v.widgets.active.weak_bg_fill = NEON_CYAN;
        v.widgets.active.bg_stroke = Stroke::new(2.0_f32, egui::Color32::WHITE);
        v.widgets.active.fg_stroke = Stroke::new(2.0_f32, VOID_BG);
        v.widgets.active.rounding = Rounding::same(12.0_f32);

        v.widgets.open.bg_fill = VOID_BTN;
        v.widgets.open.bg_stroke = Stroke::new(1.5_f32, NEON_CYAN);
        v.widgets.open.rounding = Rounding::same(12.0_f32);
    });
}

fn load_window_icon() -> Option<egui::IconData> {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).ok()?;
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    Some(egui::IconData {
        rgba: rgba.into_raw(),
        width,
        height,
    })
}

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([680.0, 560.0])
        .with_min_inner_size([380.0, 420.0])
        .with_title("WinFixy – 1-Click PC Rescue");
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "WinFixy – 1-Click PC Rescue",
        options,
        Box::new(|cc| {
            apply_theme(&cc.egui_ctx);
            Ok(Box::new(PcRescueApp::default()))
        }),
    )
}

// --------------------------------------------------------------------------
// Tests — pure helpers only (no Windows required, no GUI opened)
// --------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_scales() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn truncate_shortens_with_ellipsis() {
        assert_eq!(truncate("hello", 10), "hello");
        let t = truncate("abcdefghij", 5);
        assert!(t.starts_with("abcde"));
        assert!(t.chars().count() == 6); // 5 chars + ellipsis
    }

    #[test]
    fn tail_lines_strips_progress_noise() {
        let input = "progress 45%\r\n\r\nline one\r\nline two";
        assert_eq!(tail_lines(input, 2), "line one | line two");
    }

    #[test]
    fn adapter_lines_parse_with_pipes_in_names() {
        let out = "ADAPTER|12|Up|Wi-Fi|extra\nADAPTER|bad|Up|X\nADAPTER|7|Down|Ethernet";
        let parsed = parse_adapter_output(out);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].if_index, 12);
        assert_eq!(parsed[0].name, "Wi-Fi|extra");
        assert_eq!(parsed[0].status, "Up");
        assert_eq!(parsed[1].if_index, 7);
        assert_eq!(parsed[1].status, "Down");
    }
}
