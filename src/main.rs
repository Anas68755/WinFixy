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
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

mod applog;
mod donations;
mod extras;
mod fixes;
mod i18n;
mod i18n_ar;
mod rescue;
mod terminal;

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
    let shown = format!("> {} {}", program, args.join(" "));
    run_cmd_opts(program, args, &shown, false)
}

/// Like `run_cmd`, but the Cancel button can stop it: the whole process tree
/// is killed. Only used for long, self-contained tools (DISM, SFC, chkdsk)
/// that are safe to interrupt. Scripts that stop and restart services are
/// never killed mid-way, so a cancel cannot leave Windows half-changed.
fn run_cmd_cancellable(program: &str, args: &[&str]) -> CmdResult {
    let shown = format!("> {} {}", program, args.join(" "));
    run_cmd_opts(program, args, &shown, true)
}

// --- Cancel support --------------------------------------------------------

static CANCEL: AtomicBool = AtomicBool::new(false);

fn cancel_requested() -> bool {
    CANCEL.load(Ordering::SeqCst)
}

fn request_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

fn reset_cancel() {
    CANCEL.store(false, Ordering::SeqCst);
}

/// Kills a process and everything it started (`taskkill /T`).
fn kill_tree(child: &mut std::process::Child) {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/PID", &child.id().to_string(), "/T", "/F"]);
    apply_no_window(&mut cmd);
    let _ = cmd.output();
    let _ = child.kill();
}

/// Runs a program, mirroring the command line and its output (live, line by
/// line) into the terminal preview panel. The returned output is the same
/// stdout + stderr text as before.
fn run_cmd_opts(program: &str, args: &[&str], shown: &str, cancellable: bool) -> CmdResult {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    if cancellable && cancel_requested() {
        terminal::push(terminal::Kind::Info, "[skipped: cancelled]");
        return CmdResult {
            ok: false,
            output: "Cancelled by user.".to_owned(),
        };
    }
    terminal::push(terminal::Kind::Cmd, shown);
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            terminal::push(terminal::Kind::Err, &format!("Error: {}", e));
            return CmdResult {
                ok: false,
                output: format!("Error: {}", e),
            };
        }
    };
    fn pump<R: std::io::Read + Send + 'static>(
        r: R,
        kind: terminal::Kind,
    ) -> thread::JoinHandle<String> {
        thread::spawn(move || {
            let mut reader = BufReader::new(r);
            let (mut all, mut chunk) = (String::new(), Vec::new());
            while let Ok(n) = reader.read_until(b'\n', &mut chunk) {
                if n == 0 {
                    break;
                }
                let line = String::from_utf8_lossy(&chunk).into_owned();
                terminal::push(kind, &line);
                all.push_str(&line);
                chunk.clear();
            }
            all
        })
    }
    let out_h = child.stdout.take().map(|r| pump(r, terminal::Kind::Out));
    let err_h = child.stderr.take().map(|r| pump(r, terminal::Kind::Err));
    let mut cancelled = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if cancellable && cancel_requested() {
                    cancelled = true;
                    kill_tree(&mut child);
                    break child.wait();
                }
                thread::sleep(Duration::from_millis(150));
            }
            Err(e) => break Err(e),
        }
    };
    let stdout = out_h.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = err_h.and_then(|h| h.join().ok()).unwrap_or_default();
    if cancelled {
        terminal::push(terminal::Kind::Info, "[cancelled by user]");
        return CmdResult {
            ok: false,
            output: "Cancelled by user.".to_owned(),
        };
    }
    match status {
        Ok(st) => {
            terminal::push(
                terminal::Kind::Info,
                &match st.code() {
                    Some(c) => format!("[exit code {}]", c),
                    None => "[terminated]".to_owned(),
                },
            );
            CmdResult {
                ok: st.success(),
                output: format!("{}{}", stdout, stderr).trim().to_owned(),
            }
        }
        Err(e) => {
            terminal::push(terminal::Kind::Err, &format!("Error: {}", e));
            CmdResult {
                ok: false,
                output: format!("Error: {}", e),
            }
        }
    }
}

// --- Administrator rights ----------------------------------------------------

/// True when this process runs with an elevated administrator token.
#[cfg(windows)]
fn is_admin() -> bool {
    #[link(name = "shell32")]
    extern "system" {
        fn IsUserAnAdmin() -> i32;
    }
    // SAFETY: takes no arguments and touches no memory; a plain Win32 query.
    unsafe { IsUserAnAdmin() != 0 }
}

#[cfg(not(windows))]
fn is_admin() -> bool {
    true
}

/// 0 = idle, 1 = waiting for the Windows (UAC) prompt, 2 = elevated copy
/// started (this one should exit), 3 = declined or failed.
static ELEVATE_STATE: AtomicU8 = AtomicU8::new(0);

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Starts a second, elevated copy of WinFixy through the normal Windows UAC
/// prompt (`Start-Process -Verb RunAs`). Runs on a helper thread because the
/// call waits for the user to answer the prompt.
fn begin_restart_as_admin() {
    if ELEVATE_STATE.swap(1, Ordering::SeqCst) == 1 {
        return;
    }
    thread::spawn(|| {
        let ok = match std::env::current_exe() {
            Ok(exe) => {
                let script = format!(
                    "Start-Process -FilePath {} -Verb RunAs -ErrorAction Stop",
                    ps_quote(&exe.to_string_lossy())
                );
                let mut cmd = Command::new("powershell");
                cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
                apply_no_window(&mut cmd);
                cmd.status().map(|s| s.success()).unwrap_or(false)
            }
            Err(_) => false,
        };
        ELEVATE_STATE.store(if ok { 2 } else { 3 }, Ordering::SeqCst);
    });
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
    let shown = format!("PS> {}", script.trim());
    run_cmd_opts(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            wrapped.as_str(),
        ],
        &shown,
        false,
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
    /// Before/after comparison shown under the report.
    Summary(String),
    /// Health report saved (path enables "Show in Explorer").
    SavedFile(String),
    /// Refreshed adapter list for the DNS profile UI.
    AdapterList(Vec<AdapterInfo>),
    Done(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Fixes,
    Startup,
    Disk,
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
    /// Before/after comparison of the last task.
    summary: String,
    /// Fixes tab: search text, preview toggle, pending confirmation dialog.
    search: String,
    preview_mode: bool,
    pending: Option<fixes::Pending>,
    /// Startup manager + disk usage finder state.
    extras: extras::ExtrasState,
    /// Rescue-tool UI state (adapters, DNS profiles, last report path).
    rescue: rescue::RescueState,
    /// Donation tab state (lazily-built QR textures).
    donate_qr: Option<egui::TextureHandle>,
    /// Terminal preview side panel.
    show_terminal: bool,
    /// Running with an elevated administrator token?
    is_admin: bool,
    /// Show the "restart as administrator" dialog.
    elevate_prompt: bool,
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
    let dism = run_cmd_cancellable("dism", &["/Online", "/Cleanup-Image", "/RestoreHealth"]);
    if cancel_requested() && !dism.ok {
        notes.push("⚠ Cancelled — DISM was stopped before it finished.".into());
        let _ = tx.send(TaskMessage::Report(notes.join("\n")));
        return "Cancelled — nothing was left half-changed by WinFixy.".to_owned();
    }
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
    let sfc = run_cmd_cancellable("sfc", &["/scannow"]);
    if cancel_requested() && !sfc.ok {
        notes.push("⚠ Cancelled — SFC was stopped before it finished.".into());
        let _ = tx.send(TaskMessage::Report(notes.join("\n")));
        return "Cancelled — nothing was left half-changed by WinFixy.".to_owned();
    }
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
    // Windows restarts the shell by itself within a second or two. Only start
    // it manually if that does not happen (a second copy started from an
    // elevated WinFixy would open a stray folder window and run elevated).
    let mut waited = 0;
    while waited < 12 && !run_cmd("tasklist", &["/FI", "IMAGENAME eq explorer.exe", "/NH"])
        .output
        .to_lowercase()
        .contains("explorer.exe")
    {
        thread::sleep(Duration::from_millis(500));
        waited += 1;
    }
    if waited >= 12 {
        let _ = Command::new("explorer.exe").spawn();
        thread::sleep(Duration::from_secs(1));
    }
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
            notes.push("⚠ Quarantined items detected — open 'Review Defender Quarantine' to check them if a legitimate file got blocked.".into());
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
Wait-Process -Name explorer -Timeout 5 -ErrorAction SilentlyContinue
Remove-Item "$env:LOCALAPPDATA\IconCache.db" -Force -ErrorAction SilentlyContinue
Remove-Item "$env:LOCALAPPDATA\Microsoft\Windows\Explorer\iconcache*" -Force -ErrorAction SilentlyContinue
Remove-Item "$env:LOCALAPPDATA\Microsoft\Windows\Explorer\thumbcache*" -Force -ErrorAction SilentlyContinue
# Windows restarts the shell by itself; only start it if that does not happen.
$t = 0
while (-not (Get-Process -Name explorer -ErrorAction SilentlyContinue) -and $t -lt 12) { Start-Sleep -Milliseconds 500; $t++ }
if (-not (Get-Process -Name explorer -ErrorAction SilentlyContinue)) { Start-Process explorer.exe }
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
    let r = run_cmd_cancellable("chkdsk", &["C:", "/scan"]);
    if cancel_requested() && !r.ok {
        let _ = tx.send(TaskMessage::Report("⚠ Cancelled — the scan was stopped.".into()));
        return "Cancelled — the disk scan was stopped.".to_owned();
    }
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
            summary: String::new(),
            search: String::new(),
            preview_mode: true,
            pending: None,
            extras: extras::ExtrasState::new(),
            rescue: rescue::RescueState::load(),
            donate_qr: None,
            show_terminal: false,
            is_admin: is_admin(),
            elevate_prompt: false,
        }
    }
}

/// Opens a Windows URI (e.g. `windowsdefender://history`) without a console flash.
fn open_uri(uri: &str) {
    let mut cmd = Command::new("cmd");
    cmd.args(["/C", "start", "", uri]);
    apply_no_window(&mut cmd);
    let _ = cmd.spawn();
}

/// Opens a folder in Explorer.
fn open_path(path: &std::path::Path) {
    let _ = Command::new("explorer.exe").arg(path).spawn();
}

// --------------------------------------------------------------------------
// Before / after snapshots
// --------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Snapshot {
    free_disk: Option<u64>,
    free_ram: Option<u64>,
    online: bool,
}

fn internet_reachable() -> bool {
    use std::net::{SocketAddr, TcpStream};
    let addr: SocketAddr = ([1, 1, 1, 1], 443).into();
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()
}

fn snapshot() -> Snapshot {
    let res = run_ps(
        "$d = [System.IO.DriveInfo]::new($env:SystemDrive)\n$os = Get-CimInstance Win32_OperatingSystem\nWrite-Output ('SNAP|' + $d.AvailableFreeSpace + '|' + ([int64]$os.FreePhysicalMemory * 1024))",
    );
    let mut snap = Snapshot::default();
    for line in res.output.lines() {
        if let Some(rest) = line.strip_prefix("SNAP|") {
            let mut it = rest.split('|');
            snap.free_disk = it.next().and_then(|v| v.trim().parse().ok());
            snap.free_ram = it.next().and_then(|v| v.trim().parse().ok());
        }
    }
    snap.online = internet_reachable();
    snap
}

fn signed_bytes(delta: i128) -> String {
    match delta {
        0 => "no change".to_owned(),
        d if d > 0 => format!("+{}", format_bytes(d as u64)),
        d => format!("−{}", format_bytes(d.unsigned_abs() as u64)),
    }
}

fn describe_change(before: &Snapshot, after: &Snapshot) -> String {
    let mut lines = Vec::new();
    if let (Some(b), Some(a)) = (before.free_disk, after.free_disk) {
        lines.push(format!(
            "Free disk space: {} → {} ({})",
            format_bytes(b),
            format_bytes(a),
            signed_bytes(a as i128 - b as i128)
        ));
    }
    if let (Some(b), Some(a)) = (before.free_ram, after.free_ram) {
        lines.push(format!(
            "Free memory: {} → {} ({})",
            format_bytes(b),
            format_bytes(a),
            signed_bytes(a as i128 - b as i128)
        ));
    }
    let state = |on: bool| if on { "online" } else { "offline" };
    lines.push(format!(
        "Internet: {} → {}",
        state(before.online),
        state(after.online)
    ));
    lines.join("\n")
}

/// Runs `job` on its own thread, forwarding its messages, and adds a
/// before/after summary just ahead of the final `Done`. Also guarantees
/// exactly one `Done`, even if the job crashes (debug builds).
const PS_CHECKPOINT: &str = r#"$before = @(Get-ComputerRestorePoint -ErrorAction SilentlyContinue).Count
$k = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore'
$old = (Get-ItemProperty -Path $k -Name SystemRestorePointCreationFrequency -ErrorAction SilentlyContinue).SystemRestorePointCreationFrequency
# Windows normally allows one restore point per 24 hours; lift that limit just for this call.
Set-ItemProperty -Path $k -Name SystemRestorePointCreationFrequency -Value 0 -Type DWord -Force
try { Checkpoint-Computer -Description __DESC__ -RestorePointType MODIFY_SETTINGS -ErrorAction SilentlyContinue }
finally {
  if ($null -ne $old) { Set-ItemProperty -Path $k -Name SystemRestorePointCreationFrequency -Value $old -Type DWord -Force }
  else { Remove-ItemProperty -Path $k -Name SystemRestorePointCreationFrequency -ErrorAction SilentlyContinue }
}
$after = @(Get-ComputerRestorePoint -ErrorAction SilentlyContinue).Count
Write-Output ('POINTS|' + $before + '|' + $after)"#;

/// Creates a System Restore point named "WinFixy: <what>" before a risky fix.
/// A failure only produces a warning — the fix itself still runs.
fn checkpoint_before(tx: &Sender<TaskMessage>, what: &str) {
    let _ = tx.send(TaskMessage::Status(
        "Creating a System Restore point first (up to a minute)...".into(),
    ));
    let script = PS_CHECKPOINT.replace("__DESC__", &ps_quote(&format!("WinFixy: {}", what)));
    let res = run_ps(&script);
    let (mut before, mut after) = (-1i64, -1i64);
    for line in res.output.lines() {
        if let Some(rest) = line.strip_prefix("POINTS|") {
            let mut it = rest.split('|');
            before = it.next().unwrap_or("").trim().parse().unwrap_or(-1);
            after = it.next().unwrap_or("").trim().parse().unwrap_or(-1);
        }
    }
    let note = if after > before && before >= 0 {
        format!("✔ Restore point created: WinFixy: {}", what)
    } else {
        "⚠ Could not create a restore point (System Restore may be turned off) — continuing without it."
            .to_owned()
    };
    let _ = tx.send(TaskMessage::Report(note));
}

fn tracked_run<F>(job: F, tx: Sender<TaskMessage>)
where
    F: FnOnce(Sender<TaskMessage>) + Send + 'static,
{
    let before = snapshot();
    let (itx, irx) = mpsc::channel();
    let worker = thread::spawn(move || job(itx));
    let mut done = false;
    for msg in irx {
        match msg {
            TaskMessage::Done(s) => {
                let after = snapshot();
                let _ = tx.send(TaskMessage::Summary(describe_change(&before, &after)));
                let _ = tx.send(TaskMessage::Done(s));
                done = true;
            }
            other => {
                let _ = tx.send(other);
            }
        }
    }
    let crashed = worker.join().is_err();
    if !done {
        let msg = if crashed {
            "The task hit an unexpected error and stopped early. You can try again."
        } else {
            "The task ended without a result."
        };
        let _ = tx.send(TaskMessage::Done(msg.to_owned()));
    }
}

impl PcRescueApp {
    /// "Restart as administrator" dialog and the follow-up once the user has
    /// answered the Windows permission (UAC) prompt.
    fn show_elevate_dialog(&mut self, ctx: &egui::Context) {
        match ELEVATE_STATE.load(Ordering::SeqCst) {
            2 => {
                applog::log("Restarting as administrator");
                std::process::exit(0);
            }
            3 => {
                ELEVATE_STATE.store(0, Ordering::SeqCst);
                self.elevate_prompt = false;
                self.status_text =
                    "Administrator restart was cancelled or failed — WinFixy keeps running as it is."
                        .to_owned();
            }
            1 => ctx.request_repaint_after(Duration::from_millis(200)),
            _ => {}
        }
        if !self.elevate_prompt {
            return;
        }
        let waiting = ELEVATE_STATE.load(Ordering::SeqCst) == 1;
        let mut close = false;
        let max_w = (ctx.screen_rect().width() - 40.0).clamp(260.0, 460.0);
        let rtl = i18n::is_rtl();
        egui::Window::new(
            egui::RichText::new(i18n::show("Administrator rights needed"))
                .strong()
                .color(NEON_CYAN),
        )
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .collapsible(false)
        .resizable(false)
        .title_bar(!rtl)
        .max_width(max_w)
        .show(ctx, |ui| {
          ui.with_layout(i18n::main_layout(), |ui| {
            ui.set_max_width(max_w);
            if rtl {
                i18n::strong(ui, "Administrator rights needed", NEON_CYAN);
            }
            i18n::label(
                ui,
                "This fix changes system settings, so Windows must give WinFixy permission first. WinFixy will close and reopen with the standard Windows permission (UAC) prompt.",
            );
            ui.add_space(8.0);
            if waiting {
                ui.horizontal(|ui| {
                    ui.spinner();
                    i18n::label(ui, "Waiting for the Windows permission prompt...");
                });
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !waiting,
                        egui::Button::new(i18n::show("Restart as administrator")),
                    )
                    .clicked()
                {
                    begin_restart_as_admin();
                }
                if ui
                    .add_enabled(!waiting, egui::Button::new(i18n::show("Not now")))
                    .clicked()
                {
                    close = true;
                }
            });
          });
        });
        if close {
            self.elevate_prompt = false;
        }
    }

    /// Spawns a task started from the Rescue Tools tab.
    fn start_task<F>(&mut self, needs_admin: bool, job: F)
    where
        F: FnOnce(Sender<TaskMessage>) + Send + 'static,
    {
        self.start_task_named("Rescue Tools task", needs_admin, job);
    }

    /// Spawns a fix on a worker thread (see `tracked_run`). Release builds use
    /// `panic = "abort"`, so a crash there ends the app instead.
    fn start_task_named<F>(&mut self, name: &str, needs_admin: bool, job: F)
    where
        F: FnOnce(Sender<TaskMessage>) + Send + 'static,
    {
        if self.is_busy {
            return;
        }
        if needs_admin && !self.is_admin {
            self.elevate_prompt = true;
            return;
        }
        reset_cancel();
        applog::log(&format!("START: {}", name));
        self.show_terminal = true;
        terminal::push(terminal::Kind::Info, &format!("── {} ──", name));
        self.detail_report.clear();
        self.summary.clear();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);
        self.is_busy = true;
        thread::spawn(move || tracked_run(job, tx));
    }
}

// --------------------------------------------------------------------------
// UI
// --------------------------------------------------------------------------

impl eframe::App for PcRescueApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.run_ui(ctx);
    }
}

impl PcRescueApp {
    /// One frame of the whole UI (kept separate from `update` so tests can
    /// drive it without a window).
    fn run_ui(&mut self, ctx: &egui::Context) {
        if i18n::apply_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(i18n::tr(
                "WinFixy – 1-Click PC Rescue",
            )));
        }
        // Drain worker messages; drop the receiver once Done arrives so the
        // 100 ms repaint loop stops when idle.
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    TaskMessage::Status(s) => self.status_text = s,
                    TaskMessage::Report(r) => {
                        applog::log(&format!("REPORT:\n{}", r));
                        self.detail_report = r;
                    }
                    TaskMessage::Summary(text) => {
                        applog::log(&format!("BEFORE/AFTER:\n{}", text));
                        self.summary = text;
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
                        applog::log(&format!("DONE: {}", s));
                        self.status_text = if cancel_requested() && !s.starts_with("Cancelled") {
                            "Cancelled — the task was stopped before it finished.".to_owned()
                        } else {
                            s
                        };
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
        self.poll_extras();
        if self.extras.is_active() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.show_pending(ctx);
        self.show_elevate_dialog(ctx);

        if self.show_terminal {
            let screen_w = ctx.screen_rect().width();
            let mut close = false;
            // The terminal sits at the END side: right in English, left in Arabic.
            let panel = if i18n::is_rtl() {
                egui::SidePanel::left("terminal_panel")
            } else {
                egui::SidePanel::right("terminal_panel")
            };
            panel
                .resizable(true)
                .default_width((screen_w * 0.42).clamp(220.0, 420.0))
                .width_range(160.0..=(screen_w * 0.6).max(200.0))
                .frame(
                    egui::Frame::none()
                        .fill(VOID_PANEL)
                        .inner_margin(egui::Margin::same(8.0)),
                )
                .show(ctx, |ui| {
                    ui.with_layout(i18n::main_layout(), |ui| {
                        close = terminal::show(ui, self.is_busy);
                    });
                });
            if close {
                self.show_terminal = false;
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            // In Arabic the whole page is anchored right and every row mirrors.
            ui.with_layout(i18n::main_layout(), |ui| {
            if ui.available_width() < 520.0 {
                // Narrow window: the title and the language buttons get a row each.
                i18n::colored(ui, "1-Click PC Rescue", i18n::Kind::Heading, NEON_CYAN);
                ui.horizontal(|ui| {
                    language_switcher(ui, ctx, [i18n::Lang::En, i18n::Lang::Ar]);
                });
            } else {
                ui.horizontal(|ui| {
                    i18n::colored(ui, "1-Click PC Rescue", i18n::Kind::Heading, NEON_CYAN);
                    ui.with_layout(i18n::end_layout(), |ui| {
                        // The first widget added sits nearest the end of the row.
                        let order = if i18n::is_rtl() {
                            [i18n::Lang::En, i18n::Lang::Ar]
                        } else {
                            [i18n::Lang::Ar, i18n::Lang::En]
                        };
                        language_switcher(ui, ctx, order);
                    });
                });
            }
            if !self.is_admin {
                egui::Frame::none()
                    .fill(VOID_BTN)
                    .stroke(egui::Stroke::new(1.0_f32, NEON_MAGENTA))
                    .rounding(6.0)
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        i18n::colored(
                            ui,
                            "Not running as administrator — most fixes need it. Look-only features still work.",
                            i18n::Kind::Small,
                            NEON_MAGENTA,
                        );
                        if ui.small_button(i18n::show("Restart as administrator")).clicked() {
                            self.elevate_prompt = true;
                        }
                    });
            }
            ui.horizontal_wrapped(|ui| {
                for (tab, name) in [
                    (Tab::Fixes, "Fixes"),
                    (Tab::Startup, "Startup"),
                    (Tab::Disk, "Disk"),
                    (Tab::RescueTools, "Rescue Tools"),
                    (Tab::Donate, "Donate"),
                ] {
                    if ui.selectable_label(self.active_tab == tab, i18n::show(name)).clicked() {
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
                    Tab::Startup => self.show_startup_tab(ui),
                    Tab::Disk => self.show_disk_tab(ui),
                    Tab::RescueTools => {
                        #[cfg(windows)]
                        self.show_rescue_tab(ui);
                        #[cfg(not(windows))]
                        {
                            i18n::label(
                                ui,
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
                    let asked = cancel_requested();
                    if ui
                        .add_enabled(!asked, egui::Button::new(i18n::show("■ Cancel")))
                        .on_hover_text(i18n::show(
                            "Stops DISM, SFC and disk scans right away. Other steps finish their current safe step first.",
                        ))
                        .clicked()
                    {
                        request_cancel();
                        self.status_text =
                            "Cancelling — finishing the current safe step...".to_owned();
                    }
                }
                i18n::label(ui, &self.status_text);
            });

            ui.with_layout(
                egui::Layout::bottom_up(if i18n::is_rtl() {
                    egui::Align::RIGHT
                } else {
                    egui::Align::LEFT
                }),
                |ui| {
                ui.horizontal(|ui| {
                    let z = ctx.zoom_factor();
                    if ui.small_button("A−").clicked() {
                        ctx.set_zoom_factor((z - 0.1).max(0.6));
                    }
                    i18n::small(ui, &format!("UI {:.0}%", z * 100.0));
                    if ui.small_button("A+").clicked() {
                        ctx.set_zoom_factor((z + 0.1).min(2.5));
                    }
                    if ui.small_button(i18n::show("Reset")).clicked() {
                        ctx.set_zoom_factor(1.0);
                    }
                    i18n::small(ui, "(Ctrl + / Ctrl − also work)");
                    if ui.small_button(i18n::show("Open log")).clicked() {
                        open_path(&applog::log_dir());
                    }
                    if ui.small_button(i18n::show("Terminal")).clicked() {
                        self.show_terminal = !self.show_terminal;
                    }
                });
                i18n::small(
                    ui,
                    "Free & open source (MIT) • If WinFixy helped you, consider a donation — see the Donate tab",
                );
            });
            });
        });
    }
}

#[cfg(test)]
static FLIP_MID_FRAME: AtomicBool = AtomicBool::new(false);

/// The English / العربية buttons. Fixed single-line buttons: they must never
/// wrap, however narrow the window gets.
fn language_switcher(ui: &mut egui::Ui, ctx: &egui::Context, order: [i18n::Lang; 2]) -> egui::Rect {
    let mut used = egui::Rect::NOTHING;
    for lang in order {
        let label = match lang {
            i18n::Lang::Ar => i18n::visual("العربية"),
            i18n::Lang::En => "English".to_owned(),
        };
        let selected = i18n::lang() == lang;
        let text = egui::RichText::new(label)
            .strong()
            .color(if selected { NEON_CYAN } else { egui::Color32::GRAY });
        let button = egui::Button::new(text)
            .selected(selected)
            .wrap_mode(egui::TextWrapMode::Extend);
        let response = ui.add(button);
        used = used.union(response.rect);
        #[cfg(test)]
        if FLIP_MID_FRAME.swap(false, Ordering::SeqCst) {
            // Test hook: behave as if the other language button was clicked.
            i18n::request_lang(if i18n::is_rtl() { i18n::Lang::En } else { i18n::Lang::Ar });
        }
        if response.clicked() && !selected {
            // Takes effect at the start of the next frame (see i18n::request_lang).
            i18n::request_lang(lang);
            ctx.request_repaint();
        }
    }
    used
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
            NEON_CYAN.lerp_to_gamma(NEON_MAGENTA, if i18n::is_rtl() { 1.0 - t0 } else { t0 }),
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
    applog::init();
    i18n::load_saved();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([680.0, 560.0])
        .with_min_inner_size([380.0, 420.0])
        .with_title(i18n::tr("WinFixy – 1-Click PC Rescue"));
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
            i18n::install_fonts(&cc.egui_ctx);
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
    fn switching_language_in_the_middle_of_a_frame_never_panics() {
        let _g = i18n::test_lock();
        let ctx = egui::Context::default();
        let mut app = PcRescueApp::default();
        app.show_terminal = true;
        app.elevate_prompt = true;
        for width in [360.0, 900.0] {
            for tab in [Tab::Fixes, Tab::Startup, Tab::Disk, Tab::RescueTools, Tab::Donate] {
                app.active_tab = tab;
                for start in [i18n::Lang::Ar, i18n::Lang::En] {
                    i18n::set_lang(start);
                    run_frames(&mut app, &ctx, width, 2);
                    FLIP_MID_FRAME.store(true, Ordering::SeqCst);
                    run_frames(&mut app, &ctx, width, 3);
                }
            }
        }
        i18n::set_lang(i18n::Lang::En);
    }

    fn run_frames(app: &mut PcRescueApp, ctx: &egui::Context, width: f32, n: usize) {
        for _ in 0..n {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.run_ui(ctx));
        }
    }

    #[test]
    fn switching_language_back_and_forth_never_panics() {
        let _g = i18n::test_lock();
        let ctx = egui::Context::default();
        let mut app = PcRescueApp::default();
        app.show_terminal = true;
        terminal::push(terminal::Kind::Out, "hello");
        for width in [360.0, 700.0, 1200.0] {
            for tab in [Tab::Fixes, Tab::Startup, Tab::Disk, Tab::RescueTools, Tab::Donate] {
                app.active_tab = tab;
                for lang in [i18n::Lang::Ar, i18n::Lang::En, i18n::Lang::Ar, i18n::Lang::En] {
                    i18n::set_lang(lang);
                    run_frames(&mut app, &ctx, width, 3);
                }
            }
        }
        i18n::set_lang(i18n::Lang::En);
    }

    /// Runs one egui frame at the given window width and returns whatever
    /// `build` collected, so layout can be checked without a real window.
    fn layout_frame<R: Default>(width: f32, build: impl FnOnce(&egui::Context, &mut egui::Ui) -> R) -> R {
        let ctx = egui::Context::default();
        let mut out = R::default();
        let mut build = Some(build);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(b) = build.take() {
                    out = b(ctx, ui);
                }
            });
        });
        out
    }

    #[test]
    fn language_buttons_stay_on_one_line_in_a_narrow_window() {
        let _g = i18n::test_lock();
        for lang in [i18n::Lang::En, i18n::Lang::Ar] {
            i18n::set_lang(lang);
            let (w, h) = layout_frame(300.0, |ctx, ui| {
                ui.with_layout(i18n::main_layout(), |ui| {
                    let r = ui
                        .horizontal(|ui| language_switcher(ui, ctx, [i18n::Lang::En, i18n::Lang::Ar]))
                        .inner;
                    (r.width(), r.height())
                })
                .inner
            });
            assert!(h < 60.0, "{lang:?}: buttons wrapped, height {h}");
            assert!(w < 290.0, "{lang:?}: width {w}");
        }
        i18n::set_lang(i18n::Lang::En);
    }

    #[test]
    fn rows_mirror_in_arabic_and_not_in_english() {
        let _g = i18n::test_lock();
        let first_is_right = |lang| {
            i18n::set_lang(lang);
            layout_frame(600.0, |_, ui| {
                ui.with_layout(i18n::main_layout(), |ui| {
                    ui.horizontal(|ui| {
                        let a = ui.button("one").rect;
                        let b = ui.button("two").rect;
                        a.center().x > b.center().x
                    })
                    .inner
                })
                .inner
            })
        };
        assert!(first_is_right(i18n::Lang::Ar), "Arabic rows must put the first item rightmost");
        assert!(!first_is_right(i18n::Lang::En), "English rows keep the first item leftmost");
        i18n::set_lang(i18n::Lang::En);
    }

    #[test]
    fn inline_arabic_text_does_not_swallow_the_row() {
        let _g = i18n::test_lock();
        i18n::set_lang(i18n::Lang::Ar);
        let (text_w, button_x) = layout_frame(700.0, |_, ui| {
            ui.with_layout(i18n::main_layout(), |ui| {
                ui.horizontal(|ui| {
                    let before = ui.available_width();
                    i18n::small(ui, "UI {1}%");
                    let after = ui.available_width();
                    let b = ui.button("x").rect;
                    (before - after, b.center().x)
                })
                .inner
            })
            .inner
        });
        i18n::set_lang(i18n::Lang::En);
        assert!(text_w < 300.0, "short label took {text_w}px");
        assert!(button_x > 0.0 && button_x < 700.0);
    }

    #[cfg(unix)]
    #[test]
    fn cancel_stops_a_long_command_quickly() {
        reset_cancel();
        let t = thread::spawn(|| {
            thread::sleep(Duration::from_millis(400));
            request_cancel();
        });
        let started = Instant::now();
        let r = run_cmd_cancellable("sleep", &["30"]);
        t.join().unwrap();
        let took = started.elapsed();
        reset_cancel();
        assert!(!r.ok);
        assert!(r.output.contains("Cancelled"));
        assert!(took < Duration::from_secs(5), "took {took:?}");
    }

    #[test]
    fn ps_quote_doubles_single_quotes() {
        assert_eq!(ps_quote("C:\\Users\\O'Neil\\winfixy.exe"), "'C:\\Users\\O''Neil\\winfixy.exe'");
    }

    #[test]
    fn checkpoint_script_has_one_description_slot() {
        assert_eq!(PS_CHECKPOINT.matches("__DESC__").count(), 1);
        assert!(PS_CHECKPOINT.contains("SystemRestorePointCreationFrequency"));
    }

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
    fn before_after_summary_reads_well() {
        let before = Snapshot {
            free_disk: Some(40 * 1024 * 1024 * 1024),
            free_ram: Some(2 * 1024 * 1024 * 1024),
            online: false,
        };
        let after = Snapshot {
            free_disk: Some(42 * 1024 * 1024 * 1024),
            free_ram: Some(2 * 1024 * 1024 * 1024),
            online: true,
        };
        let text = describe_change(&before, &after);
        assert!(text.contains("40.0 GB → 42.0 GB (+2.0 GB)"));
        assert!(text.contains("(no change)"));
        assert!(text.contains("Internet: offline → online"));
        assert_eq!(signed_bytes(-1024), "−1.0 KB");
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
