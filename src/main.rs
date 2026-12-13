#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! WinFixy — 1-Click PC Rescue (Free Edition)
//!
//! Open-Core layout: this file contains ONLY the free fixes and shared
//! plumbing. Every Pro feature (1-Click Full Rescue with Restore Point, the
//! .txt PC Health Report, Custom DNS Profiles and the Ed25519 license
//! verification) lives in the PRIVATE `src/pro.rs` module, which is
//! gitignored and only compiled when the `pro` Cargo feature is enabled:
//!
//!   cargo build --release                 -> Free Edition (no Pro code at all)
//!   cargo build --release --features pro  -> Pro Edition (requires src/pro.rs)

use eframe::egui;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

/// The entire Pro edition. The module only exists (and is only required on
/// disk) when the `pro` feature is enabled; the Free build never loads it.
#[cfg(feature = "pro")]
mod pro;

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
/// (Used only by the Pro DNS profile editor in `pro.rs`.)
#[cfg(all(feature = "pro", windows))]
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
    /// Pro: health report saved (path enables "Show in Explorer").
    #[cfg(all(feature = "pro", windows))]
    SavedFile(String),
    /// Pro: refreshed adapter list for the DNS profile UI.
    #[cfg(all(feature = "pro", windows))]
    AdapterList(Vec<AdapterInfo>),
    /// Pro: the stored license failed an inline re-verification during a
    /// Pro action (removed, corrupted, or rotated key) — revoke Pro state.
    #[cfg(all(feature = "pro", windows))]
    LicenseRevoked(String),
    Done(String),
}

#[derive(PartialEq)]
enum Tab {
    FreeFixes,
    /// Free build: "Get Pro Rescue Pack" info/upgrade tab (no Pro logic).
    /// Pro build: the actual Pro Rescue tools.
    ProRescue,
}

#[derive(Clone)]
struct AdapterInfo {
    if_index: u32,
    /// Read by the Pro adapter list / DNS UI. Silenced in builds that never
    /// read it (free edition, non-Windows checks) to keep `cargo check` clean.
    #[cfg_attr(not(all(feature = "pro", windows)), allow(dead_code))]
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
    /// Pro-only UI state (license, adapters, DNS profiles). Exists only in
    /// Pro builds; the Free binary carries no Pro state, no license logic,
    /// and no Pro actions whatsoever.
    #[cfg(feature = "pro")]
    pro: pro::ProState,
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
            active_tab: Tab::FreeFixes,
            is_busy: false,
            status_text: "Ready. Click any button to fix common Windows issues.".to_owned(),
            detail_report: String::new(),
            rx: None,
            quarantine_listed: None,
            #[cfg(feature = "pro")]
            pro: pro::ProState::load(),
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
                    #[cfg(all(feature = "pro", windows))]
                    TaskMessage::SavedFile(p) => self.pro.last_report_path = Some(p),
                    #[cfg(all(feature = "pro", windows))]
                    TaskMessage::AdapterList(list) => {
                        if self
                            .pro
                            .selected_adapter
                            .map(|i| i >= list.len())
                            .unwrap_or(true)
                        {
                            self.pro.selected_adapter = list.iter().position(|a| a.status == "Up");
                        }
                        self.pro.adapters = list;
                    }
                    #[cfg(all(feature = "pro", windows))]
                    TaskMessage::LicenseRevoked(msg) => {
                        self.pro.licensed_buyer = None;
                        self.status_text = msg;
                        self.is_busy = false;
                        finished = true;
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
            ui.horizontal(|ui| {
                ui.heading("1-Click PC Rescue");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let pro_label = if cfg!(feature = "pro") {
                        "Pro Rescue"
                    } else {
                        "Get Pro Rescue Pack"
                    };
                    if ui
                        .selectable_label(self.active_tab == Tab::ProRescue, pro_label)
                        .clicked()
                    {
                        self.active_tab = Tab::ProRescue;
                    }
                    if ui
                        .selectable_label(self.active_tab == Tab::FreeFixes, "Free Fixes")
                        .clicked()
                    {
                        self.active_tab = Tab::FreeFixes;
                    }
                });
            });

            ui.separator();
            ui.add_space(6.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| match self.active_tab {
                    Tab::FreeFixes => self.show_free_fixes(ui),
                    Tab::ProRescue => {
                        // Exactly one of these arms is compiled per build:
                        //  * Windows + `pro` feature -> the private Pro UI (src/pro.rs)
                        //  * Windows, free build    -> clean "Get Pro Rescue Pack" tab
                        //  * Other platforms        -> informational note
                        #[cfg(all(feature = "pro", windows))]
                        self.show_pro_tab(ui);
                        #[cfg(all(not(feature = "pro"), windows))]
                        self.show_upgrade_tab(ui);
                        #[cfg(not(windows))]
                        {
                            ui.label(
                                "WinFixy is a Windows utility. Build it on/for Windows to use \
                                 the Pro Rescue Pack.",
                            );
                        }
                    }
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
                ui.small(
                    "Free & Open Source (MIT) • Support dev with BTC / USDT (see GitHub README)",
                );
            });
        });
    }
}

impl PcRescueApp {
    fn show_free_fixes(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.is_busy, |ui| {
            egui::Grid::new("fixes_grid")
                .num_columns(2)
                .spacing([12.0, 12.0])
                .show(ui, |ui| {
                    let btn_size = egui::vec2(260.0, 72.0);

                    if ui
                        .add_sized(
                            btn_size,
                            egui::Button::new(
                                "Fix Wi-Fi & Internet\n\nRestarts adapter, flushes DNS & renews IP",
                            ),
                        )
                        .clicked()
                    {
                        self.start_task(task_wifi);
                    }

                    if ui
                        .add_sized(
                            btn_size,
                            egui::Button::new(
                                "Free Up Disk Space\n\nClears safe temp & cache files",
                            ),
                        )
                        .clicked()
                    {
                        self.start_task(task_junk);
                    }

                    ui.end_row();

                    if ui
                        .add_sized(
                            btn_size,
                            egui::Button::new(
                                "Fix Windows Security (0x87E10BC6)\n\nRe-registers UI, checks services & quarantine",
                            ),
                        )
                        .clicked()
                    {
                        self.start_task(task_security);
                    }

                    if ui
                        .add_sized(
                            btn_size,
                            egui::Button::new(
                                "Fix System Errors\n\nRuns DISM & SFC system file repair",
                            ),
                        )
                        .clicked()
                    {
                        self.start_task(task_system_errors);
                    }

                    ui.end_row();
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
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
                ui.small("Defender quarantine contents:");
                egui::ScrollArea::vertical()
                    .max_height(120.0)
                    .show(ui, |ui| {
                        ui.monospace(list);
                    });
            });
        }

        if !self.detail_report.is_empty() {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.small(&self.detail_report);
            });
        }
    }
}

/// Free build only: clean info/upgrade tab.
///
/// Deliberately contains NO activation UI and NO Pro logic — the Free binary
/// has none to run. Buyers receive a separate Pro build plus a signed
/// `RESCUE-PRO-…` license key.
#[cfg(all(not(feature = "pro"), windows))]
impl PcRescueApp {
    fn show_upgrade_tab(&mut self, ui: &mut egui::Ui) {
        ui.heading("WinFixy Pro Rescue Pack");
        ui.add_space(6.0);
        ui.label("The Pro Rescue Pack is a one-time $10 upgrade (BTC / Lightning / USDT — see the GitHub README).");
        ui.add_space(8.0);

        for (title, desc) in [
            (
                "1-Click Full Rescue",
                "Creates a System Restore point first, then runs network repair, junk cleanup, Windows Security check and shell refresh — with one summary report.",
            ),
            (
                "PC Health Report (.txt)",
                "Exports OS, CPU, RAM, disk, uptime, Defender and network info to a timestamped .txt file on your Desktop.",
            ),
            (
                "Custom DNS Profiles",
                "Save DNS server pairs (e.g. Cloudflare, Quad9) and apply or reset them per network adapter.",
            ),
        ] {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.strong(title);
                ui.small(desc);
            });
            ui.add_space(4.0);
        }

        ui.add_space(4.0);
        ui.label("After purchase you receive a license key (RESCUE-PRO-…) together with the Pro build of WinFixy. You paste the key once — it is verified and remembered on this PC.");

        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.small(
                "This is the Free Edition binary — it contains no Pro code, no license logic \
                 and no activation form. Everything Pro ships in the separate Pro build.",
            );
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([680.0, 560.0])
            .with_min_inner_size([560.0, 460.0])
            .with_title("WinFixy – 1-Click PC Rescue"),
        ..Default::default()
    };
    eframe::run_native(
        "WinFixy – 1-Click PC Rescue",
        options,
        Box::new(|_cc| Ok(Box::new(PcRescueApp::default()))),
    )
}
