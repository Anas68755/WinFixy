//! The Fixes tab: one data-driven table of fixes, a search box, the
//! "preview before running" dialog, Run All, and three newer fixes
//! (file associations, black screen / flicker, missing network adapter).
//!
//! Nothing runs without the user clicking a button, and with preview mode on
//! (the default) every fix first shows exactly which commands it will run.

use crate::{
    first_err, open_uri, ps_fix_core, run_ps, task_audio, task_bluetooth, task_clock,
    task_disk_scan, task_icon_cache, task_junk, task_net_reset, task_recycle, task_security,
    task_spooler, task_store, task_system_errors, task_unstick, task_wifi, task_wu_reset,
    PcRescueApp, Tab, TaskMessage, NEON_CYAN, NEON_MAGENTA, NEON_VIOLET, VOID_BTN,
};
use eframe::egui;
use std::sync::mpsc::{self, Sender};
use std::thread;

pub type TaskFn = fn(Sender<TaskMessage>);

#[derive(Clone, Copy)]
pub enum Act {
    /// Runs a background fix.
    Job(TaskFn),
    /// Switches to another tab (Startup manager, Disk finder).
    Goto(Tab),
    /// Opens a Windows URI such as `windowsdefender://history`.
    Uri(&'static str),
}

pub struct FixDef {
    pub title: &'static str,
    pub desc: &'static str,
    /// Plain-language list of what will run, shown in preview mode.
    pub preview: &'static str,
    /// Side effects the user should know about (empty = none).
    pub warn: &'static str,
    /// Extra lowercase search words.
    pub tags: &'static str,
    pub act: Act,
    /// Shown in the main grid (true) or under "MORE FIXES" (false).
    pub essential: bool,
    /// Included in "Run All Fixes".
    pub run_all: bool,
}

// --------------------------------------------------------------------------
// New fixes
// --------------------------------------------------------------------------

const PS_ASSOC: &str = r##"$map = [ordered]@{ '.exe'='exefile'; '.com'='comfile'; '.bat'='batfile'; '.cmd'='cmdfile'; '.lnk'='lnkfile'; '.msi'='Msi.Package'; '.reg'='regfile' }
foreach ($ext in $map.Keys) {
  $p = "HKLM:\SOFTWARE\Classes\$ext"
  if (-not (Test-Path -LiteralPath $p)) { New-Item -Path $p -Force | Out-Null }
  Set-ItemProperty -LiteralPath $p -Name '(default)' -Value $map[$ext] -Force
  Remove-Item -LiteralPath "HKCU:\Software\Classes\$ext" -Recurse -Force -ErrorAction SilentlyContinue
  Remove-Item -LiteralPath "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\$ext\UserChoice" -Recurse -Force -ErrorAction SilentlyContinue
}
$cmds = @{ 'exefile'='"%1" %*'; 'batfile'='"%1" %*'; 'cmdfile'='"%1" %*'; 'comfile'='"%1" %*' }
foreach ($cls in $cmds.Keys) {
  $c = "HKLM:\SOFTWARE\Classes\$cls\shell\open\command"
  if (-not (Test-Path -LiteralPath $c)) { New-Item -Path $c -Force | Out-Null }
  Set-ItemProperty -LiteralPath $c -Name '(default)' -Value $cmds[$cls] -Force
}
Write-Output 'ASSOC|OK'"##;

fn task_assoc(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Repairing .exe and file associations...",
        PS_ASSOC,
        "Associations for .exe .com .bat .cmd .lnk .msi .reg reset to the Windows defaults. \
         Sign out and back in if a program still refuses to open.",
        "Done! File associations repaired.",
        "Could not repair file associations — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

const PS_GPU: &str = r##"$devs = @(Get-PnpDevice -Class Display -PresentOnly -ErrorAction Stop | Where-Object { $_.Status -eq 'OK' })
if ($devs.Count -eq 0) { throw 'No active display adapter found.' }
foreach ($d in $devs) {
  try { Disable-PnpDevice -InstanceId $d.InstanceId -Confirm:$false -ErrorAction Stop; Start-Sleep -Seconds 3 }
  finally { Enable-PnpDevice -InstanceId $d.InstanceId -Confirm:$false -ErrorAction Stop; Start-Sleep -Seconds 3 }
}
Get-CimInstance Win32_VideoController | ForEach-Object {
  $dt = ''
  if ($_.DriverDate) { $dt = $_.DriverDate.ToString('yyyy-MM-dd') }
  Write-Output ('GPU|' + $_.Name + '|' + $_.DriverVersion + '|' + $dt)
}"##;

fn gpu_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Restarting the graphics adapter (the screen will blink)...".into(),
    ));
    let res = run_ps(PS_GPU);
    if !res.ok {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ Could not restart the graphics adapter: {}\nTry the shortcut keys instead: Win + Ctrl + Shift + B.",
            first_err(&res)
        )));
        return "Graphics restart failed — see report.".to_owned();
    }
    let mut notes = vec!["✔ Graphics adapter restarted.".to_owned()];
    for line in res.output.lines() {
        if let Some(rest) = line.strip_prefix("GPU|") {
            let mut it = rest.splitn(3, '|');
            let name = it.next().unwrap_or("").trim();
            let ver = it.next().unwrap_or("").trim();
            let date = it.next().unwrap_or("").trim();
            notes.push(format!("• {} — driver {} {}", name, ver, date));
        }
    }
    notes.push(
        "ℹ Still flickering? Update the graphics driver (NVIDIA / AMD / Intel or your PC maker), \
         set the refresh rate to 60 Hz (Settings → Display → Advanced display), turn off hardware \
         acceleration in your browser, and re-seat the monitor cable."
            .to_owned(),
    );
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    "Done! Graphics adapter restarted.".to_owned()
}

fn task_gpu(tx: Sender<TaskMessage>) {
    let s = gpu_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

const PS_NET_ADAPTERS: &str = r##"Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Disabled' } | ForEach-Object {
  try { Enable-NetAdapter -Name $_.Name -Confirm:$false -ErrorAction Stop; Write-Output ('ENABLED|' + $_.Name) }
  catch { Write-Output ('ENFAIL|' + $_.Name) }
}
Get-PnpDevice -Class Net -PresentOnly -ErrorAction SilentlyContinue | Where-Object { $_.Status -ne 'OK' } | ForEach-Object {
  try { Enable-PnpDevice -InstanceId $_.InstanceId -Confirm:$false -ErrorAction Stop; Write-Output ('ENABLED|' + $_.FriendlyName) }
  catch { Write-Output ('ENFAIL|' + $_.FriendlyName) }
}
pnputil /scan-devices | Out-Null
Start-Sleep -Seconds 4
foreach ($s in 'Dhcp','Dnscache','NlaSvc','netprofm','WlanSvc') { Start-Service -Name $s -ErrorAction SilentlyContinue }
Get-NetAdapter -ErrorAction SilentlyContinue | ForEach-Object { Write-Output ('NET|' + $_.Name + '|' + $_.Status + '|' + $_.InterfaceDescription) }"##;

fn net_adapter_core(tx: &Sender<TaskMessage>) -> String {
    let _ = tx.send(TaskMessage::Status(
        "Looking for missing or disabled network adapters...".into(),
    ));
    let res = run_ps(PS_NET_ADAPTERS);
    if !res.ok {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ Adapter repair failed: {}",
            first_err(&res)
        )));
        return "Network adapter repair failed — see report.".to_owned();
    }
    let mut notes: Vec<String> = Vec::new();
    let mut adapters = 0usize;
    for line in res.output.lines() {
        if let Some(n) = line.strip_prefix("ENABLED|") {
            notes.push(format!("✔ Re-enabled: {}", n.trim()));
        } else if let Some(n) = line.strip_prefix("ENFAIL|") {
            notes.push(format!("⚠ Could not enable: {}", n.trim()));
        } else if let Some(rest) = line.strip_prefix("NET|") {
            adapters += 1;
            let mut it = rest.splitn(3, '|');
            let name = it.next().unwrap_or("").trim();
            let status = it.next().unwrap_or("").trim();
            let desc = it.next().unwrap_or("").trim();
            notes.push(format!("• {} — {} ({})", name, status, desc));
        }
    }
    if adapters == 0 {
        notes.push(
            "ℹ Windows still sees no network adapter. Next steps:\n\
             1) Shut the PC down completely and power it on again (not Restart).\n\
             2) Device Manager → View → Show hidden devices → Network adapters: look for a warning icon.\n\
             3) Install the adapter driver from your PC maker's site (download it on another device).\n\
             4) Last resort: Settings → Network & internet → Advanced network settings → Network reset."
                .to_owned(),
        );
    }
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    if adapters > 0 {
        format!("Done! {} network adapter(s) detected — see report.", adapters)
    } else {
        "No network adapter found — see report for next steps.".to_owned()
    }
}

fn task_net_adapter(tx: Sender<TaskMessage>) {
    let s = net_adapter_core(&tx);
    let _ = tx.send(TaskMessage::Done(s));
}

// --------------------------------------------------------------------------
// The fix table (single source of truth for the grid, search, preview, Run All)
// --------------------------------------------------------------------------

pub static FIXES: &[FixDef] = &[
    FixDef {
        title: "Fix Wi-Fi & Internet",
        desc: "Restarts adapter, flushes DNS & renews IP",
        preview: "• Find the active network adapter\n• Disable and re-enable it (Disable-NetAdapter / Enable-NetAdapter)\n• ipconfig /flushdns\n• ipconfig /release and /renew for that adapter only\n• ping 1.1.1.1 to test the connection",
        warn: "Your internet disconnects for a few seconds.",
        tags: "wifi wi-fi wireless internet network dns offline connection",
        act: Act::Job(task_wifi),
        essential: true,
        run_all: true,
    },
    FixDef {
        title: "Free Up Disk Space",
        desc: "Clears safe temp & cache files",
        preview: "• Measure, then delete the contents of %TEMP% and C:\\Windows\\Temp (Remove-Item)\n• Files that are in use are skipped\n• Documents, downloads and other personal files are not touched",
        warn: "",
        tags: "disk space storage temp junk cleanup clean full",
        act: Act::Job(task_junk),
        essential: true,
        run_all: true,
    },
    FixDef {
        title: "Fix Windows Security (0x87E10BC6)",
        desc: "Re-registers UI, checks services & quarantine",
        preview: "• Re-register the Windows Security app (Get-AppxPackage / Add-AppxPackage -Register)\n• Check the services wscsvc, WinDefend, SecurityHealthService and mpssvc and start them (a Disabled service is set to Automatic first)\n• List Defender quarantine items — read-only, nothing is restored",
        warn: "Tamper Protection may block service changes; the report tells you if it does.",
        tags: "defender security antivirus 0x87e10bc6 firewall protection",
        act: Act::Job(task_security),
        essential: true,
        run_all: true,
    },
    FixDef {
        title: "Fix System Errors",
        desc: "Runs DISM & SFC system file repair",
        preview: "• dism /Online /Cleanup-Image /RestoreHealth\n• sfc /scannow",
        warn: "Can take 10–30 minutes and needs an internet connection for DISM.",
        tags: "system files corrupt dism sfc repair errors crash",
        act: Act::Job(task_system_errors),
        essential: true,
        run_all: true,
    },
    FixDef {
        title: "Reset Network Stack",
        desc: "Winsock + TCP/IP reset (restart needed)",
        preview: "• netsh winsock reset\n• netsh int ip reset\n• ipconfig /flushdns\n• netsh interface ip delete arpcache",
        warn: "Restart your PC afterwards. Static IP settings are reset to automatic (DHCP).",
        tags: "network winsock tcp ip internet reset dns",
        act: Act::Job(task_net_reset),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Windows Update",
        desc: "Resets update cache & services",
        preview: "• Stop the services wuauserv, bits and cryptsvc\n• Rename C:\\Windows\\SoftwareDistribution and catroot2 to *.old.<timestamp> (nothing is deleted)\n• Start the services again",
        warn: "Update history may look cleared and updates re-download their metadata.",
        tags: "windows update stuck updates wuauserv install failed",
        act: Act::Job(task_wu_reset),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Stuck Printer",
        desc: "Clears print queue, restarts spooler",
        preview: "• Stop-Service Spooler\n• Delete everything in C:\\Windows\\System32\\spool\\PRINTERS\n• Start-Service Spooler",
        warn: "Documents waiting in the print queue are cancelled.",
        tags: "printer print queue spooler stuck",
        act: Act::Job(task_spooler),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Icons & Thumbnails",
        desc: "Rebuilds the icon cache",
        preview: "• Stop explorer.exe\n• Delete %LOCALAPPDATA%\\IconCache.db and the Explorer iconcache* / thumbcache* files\n• Start explorer.exe (Windows rebuilds the caches automatically)",
        warn: "The taskbar and desktop disappear for a few seconds.",
        tags: "icons thumbnails blank white icon cache explorer",
        act: Act::Job(task_icon_cache),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Fix No Sound",
        desc: "Restarts Windows audio services",
        preview: "• Restart-Service AudioEndpointBuilder -Force (this also restarts the Windows Audio service)\n• Start-Service Audiosrv",
        warn: "Sound cuts out briefly.",
        tags: "sound audio speakers headphones mic microphone volume no sound",
        act: Act::Job(task_audio),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Fix Bluetooth",
        desc: "Restarts the Bluetooth service",
        preview: "• Restart-Service bthserv -Force",
        warn: "Bluetooth devices disconnect and reconnect.",
        tags: "bluetooth headphones mouse keyboard pairing wireless",
        act: Act::Job(task_bluetooth),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Wrong Date & Time",
        desc: "Re-syncs the clock with Windows time",
        preview: "• Set the Windows Time service (w32time) to Automatic and start it\n• w32tm /resync /force",
        warn: "",
        tags: "clock date time timezone wrong certificate",
        act: Act::Job(task_clock),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Reset Microsoft Store",
        desc: "Clears the Store cache (wsreset)",
        preview: "• wsreset.exe — clears the Microsoft Store cache (installed apps are not removed)",
        warn: "The Store may open by itself afterwards.",
        tags: "microsoft store apps download wsreset",
        act: Act::Job(task_store),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Scan Disk for Errors",
        desc: "Read-only chkdsk of drive C:",
        preview: "• chkdsk C: /scan — an online, read-only scan; nothing is repaired",
        warn: "Can take a few minutes on large drives.",
        tags: "disk drive errors chkdsk health bad sectors",
        act: Act::Job(task_disk_scan),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Empty Recycle Bin",
        desc: "Permanently deletes recycled files",
        preview: "• Clear-RecycleBin -Force",
        warn: "Permanently deletes everything in the Recycle Bin. This cannot be undone.",
        tags: "recycle bin trash delete space",
        act: Act::Job(task_recycle),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Unstick Frozen Taskbar / Slow PC",
        desc: "Restarts Windows Explorer",
        preview: "• taskkill /F /IM explorer.exe\n• Start explorer.exe again\n• Check that the shell is running",
        warn: "The taskbar and desktop disappear for a few seconds.",
        tags: "taskbar frozen slow explorer desktop start menu not responding",
        act: Act::Job(task_unstick),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Fix Broken .exe & File Associations",
        desc: "Repairs programs that won't open",
        preview: "• For .exe .com .bat .cmd .lnk .msi .reg: set the system file type back to its Windows default (HKLM\\SOFTWARE\\Classes)\n• Restore the default open command for exe, bat, cmd and com files\n• Remove per-user overrides for those types (HKCU\\Software\\Classes and FileExts\\...\\UserChoice)",
        warn: "Custom \"open with\" choices for those file types are reset.",
        tags: "exe files associations open with won't open programs not opening lnk shortcut registry",
        act: Act::Job(task_assoc),
        essential: false,
        run_all: true,
    },
    FixDef {
        title: "Fix Black Screen / Flicker",
        desc: "Restarts the graphics adapter",
        preview: "• Find the active display adapter(s) (Get-PnpDevice -Class Display)\n• Disable-PnpDevice, wait 3 s, Enable-PnpDevice (always re-enabled, even on error)\n• List the graphics driver name, version and date",
        warn: "The screen goes black for a few seconds and WinFixy's own window may close — just reopen it. Try Win + Ctrl + Shift + B first.",
        tags: "black screen flicker flickering display monitor graphics gpu driver blank",
        act: Act::Job(task_gpu),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Missing Network Adapter",
        desc: "Re-enables & rescans adapters",
        preview: "• Enable-NetAdapter on adapters that are Disabled\n• Enable-PnpDevice on network devices that report a problem\n• pnputil /scan-devices (rescan hardware)\n• Start the Dhcp, Dnscache, NlaSvc, netprofm and WlanSvc services\n• List the adapters Windows can see",
        warn: "Adapters you disabled on purpose are enabled again.",
        tags: "network adapter missing no wifi ethernet disappeared driver device manager",
        act: Act::Job(task_net_adapter),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Fix Slow Boot",
        desc: "Choose which apps start with Windows",
        preview: "",
        warn: "",
        tags: "slow boot startup apps programs login sign in takes long start",
        act: Act::Goto(Tab::Startup),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Find What's Eating Disk Space",
        desc: "Largest files and folders (read-only)",
        preview: "",
        warn: "",
        tags: "large big files folders space disk usage storage biggest",
        act: Act::Goto(Tab::Disk),
        essential: false,
        run_all: false,
    },
    FixDef {
        title: "Review Defender Quarantine",
        desc: "Opens Windows Security protection history",
        preview: "",
        warn: "",
        tags: "defender quarantine restore blocked false positive protection history",
        act: Act::Uri("windowsdefender://history"),
        essential: false,
        run_all: false,
    },
];

fn matches(f: &FixDef, query: &str) -> bool {
    let hay = format!(
        "{} {} {} {} {} {}",
        f.title.to_lowercase(),
        f.desc.to_lowercase(),
        f.tags,
        f.preview.to_lowercase(),
        crate::i18n::tr(f.title),
        crate::i18n::tr(f.desc)
    );
    query.split_whitespace().all(|w| hay.contains(w))
}

// --------------------------------------------------------------------------
// Preview / confirmation dialog and Run All
// --------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum PendingAction {
    Job(TaskFn),
    RunAll,
}

pub struct Pending {
    title: String,
    body: String,
    warn: String,
    action: PendingAction,
    needs_ack: bool,
    ack: bool,
}

impl Pending {
    fn for_fix(f: &FixDef, job: TaskFn) -> Self {
        Pending {
            title: f.title.to_owned(),
            body: f.preview.to_owned(),
            warn: f.warn.to_owned(),
            action: PendingAction::Job(job),
            needs_ack: false,
            ack: false,
        }
    }

    fn run_all() -> Self {
        let mut body = String::from("These fixes will run one after another:\n");
        for f in FIXES.iter().filter(|f| f.run_all) {
            body.push_str(&format!("• {} — {}\n", f.title, f.desc));
        }
        body.push_str("\nNot included (run them individually when you need them):\n");
        let skipped: Vec<&str> = FIXES
            .iter()
            .filter(|f| matches!(f.act, Act::Job(_)) && !f.run_all)
            .map(|f| f.title)
            .collect();
        for t in skipped {
            body.push_str(&format!("• {}\n", t));
        }
        Pending {
            title: "Run All Fixes".to_owned(),
            body,
            warn: "• This can take 20–40 minutes (DISM and SFC are slow).\n\
                   • Your internet disconnects briefly, sound cuts out, and the taskbar/desktop disappear a few times while Explorer restarts.\n\
                   • There is no cancel button once it starts — don't shut down or put the PC to sleep until it finishes.\n\
                   • Save your work and close other programs first."
                .to_owned(),
            action: PendingAction::RunAll,
            needs_ack: true,
            ack: false,
        }
    }
}

/// Runs every `run_all` fix in table order, forwarding live status and
/// collecting each fix's report into one combined report.
pub fn run_all(tx: Sender<TaskMessage>) {
    let jobs: Vec<(&'static str, TaskFn)> = FIXES
        .iter()
        .filter(|f| f.run_all)
        .filter_map(|f| match f.act {
            Act::Job(j) => Some((f.title, j)),
            _ => None,
        })
        .collect();
    let n = jobs.len();
    let mut sections: Vec<String> = Vec::new();
    let mut clean = 0usize;
    for (i, (title, job)) in jobs.into_iter().enumerate() {
        let _ = tx.send(TaskMessage::Status(format!("[{}/{}] {}...", i + 1, n, title)));
        let (itx, irx) = mpsc::channel();
        let worker = thread::spawn(move || job(itx));
        let (mut report, mut summary) = (String::new(), String::new());
        for msg in irx {
            match msg {
                TaskMessage::Status(s) => {
                    let _ = tx.send(TaskMessage::Status(format!("[{}/{}] {}", i + 1, n, s)));
                }
                TaskMessage::Report(r) => report = r,
                TaskMessage::Done(s) => summary = s,
                _ => {}
            }
        }
        let _ = worker.join();
        if looks_clean(&summary) {
            clean += 1;
        }
        sections.push(format!("■ {}\n{}\n{}", title, summary, report).trim().to_owned());
    }
    let _ = tx.send(TaskMessage::Report(sections.join("\n\n")));
    let _ = tx.send(TaskMessage::Done(format!(
        "Run All finished: {} of {} fixes completed without warnings — see the report below.",
        clean, n
    )));
}

/// Fix summaries are human sentences, so "clean" is a keyword heuristic.
fn looks_clean(summary: &str) -> bool {
    let s = summary.to_lowercase();
    !summary.is_empty()
        && !["warning", "could not", "failed", "error", "blocked", "found quarantined"]
            .iter()
            .any(|bad| s.contains(bad))
}

fn keycaps(ui: &mut egui::Ui, keys: &[&str]) {
    ui.horizontal_wrapped(|ui| {
        for (i, k) in keys.iter().enumerate() {
            if i > 0 {
                ui.label("+");
            }
            egui::Frame::none()
                .fill(VOID_BTN)
                .stroke(egui::Stroke::new(1.5_f32, NEON_CYAN))
                .rounding(6.0)
                .inner_margin(egui::Margin::symmetric(8.0, 3.0))
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(*k).monospace().strong().color(NEON_CYAN));
                });
        }
    });
}

/// Scale-friendly button grid: columns and button size derive from the
/// available width and the current font height (1 column when narrow, up
/// to 3 when wide). Returns the fix that was clicked, if any.
fn fix_grid(
    ui: &mut egui::Ui,
    id: &str,
    fixes: &[&'static FixDef],
    tall: bool,
) -> Option<&'static FixDef> {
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
                if crate::i18n::tile(ui, egui::vec2(w, h), f.title, f.desc).clicked() {
                    picked = Some(*f);
                }
                if (i + 1) % cols == 0 {
                    ui.end_row();
                }
            }
        });
    picked
}

impl PcRescueApp {
    pub fn show_free_fixes(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.search)
                .hint_text(crate::i18n::show(
                    "Search fixes — try: wifi, sound, slow, printer, black screen",
                ))
                .desired_width(ui.available_width()),
        );
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.preview_mode, crate::i18n::show("Preview before running"));
            let run_all_btn = egui::Button::new(
                egui::RichText::new(crate::i18n::show("Run All Fixes"))
                    .strong()
                    .color(NEON_MAGENTA),
            );
            if ui.add_enabled(!self.is_busy, run_all_btn).clicked() {
                self.pending = Some(Pending::run_all());
            }
        });
        ui.add_space(6.0);

        let query = self.search.trim().to_lowercase();
        let mut clicked: Option<&'static FixDef> = None;

        ui.add_enabled_ui(!self.is_busy, |ui| {
            let visible = |f: &&'static FixDef| query.is_empty() || matches(f, &query);
            let essentials: Vec<&'static FixDef> =
                FIXES.iter().filter(|f| f.essential).filter(visible).collect();
            let others: Vec<&'static FixDef> =
                FIXES.iter().filter(|f| !f.essential).filter(visible).collect();

            if essentials.is_empty() && others.is_empty() {
                crate::i18n::label(ui, "No fixes match that search.");
            }
            if let Some(f) = fix_grid(ui, "fixes_grid", &essentials, true) {
                clicked = Some(f);
            }
            if !others.is_empty() {
                ui.add_space(14.0);
                let heading = if query.is_empty() { "MORE FIXES" } else { "RESULTS" };
                crate::i18n::colored(ui, heading, crate::i18n::Kind::Small, NEON_VIOLET);
                ui.add_space(2.0);
                if let Some(f) = fix_grid(ui, "fixes_grid_extra", &others, false) {
                    clicked = Some(f);
                }
            }
        });
        if let Some(f) = clicked {
            self.activate(f);
        }

        // Shortcut keys for black screen / flicker problems.
        let show_keys = query.is_empty()
            || "black screen flicker flickering display monitor keys shortcut graphics"
                .contains(query.as_str());
        if show_keys {
            ui.add_space(12.0);
            egui::CollapsingHeader::new(
                egui::RichText::new(crate::i18n::show("Black screen or flickering? Try these keys first"))
                    .strong()
                    .color(NEON_CYAN),
            )
            .default_open(false)
            .show(ui, |ui| {
                keycaps(ui, &["Win", "Ctrl", "Shift", "B"]);
                crate::i18n::small(ui, "Restarts the graphics driver. The screen blinks and you may hear a beep. Fixes most black or frozen screens without losing your work.");
                ui.add_space(6.0);
                keycaps(ui, &["Win", "P"]);
                crate::i18n::small(ui, "Then press ↓ and Enter to cycle the display mode — fixes a black external monitor or projector.");
                ui.add_space(6.0);
                keycaps(ui, &["Ctrl", "Shift", "Esc"]);
                crate::i18n::small(ui, "Opens Task Manager. If the desktop is blank: Run new task → type explorer.exe → Enter.");
                ui.add_space(6.0);
                keycaps(ui, &["Ctrl", "Alt", "Del"]);
                crate::i18n::small(ui, "Opens the security screen even when the desktop is frozen. Use the power button at the bottom right to restart.");
            });
        }

        // Results: the report, then the before/after comparison.
        if !self.detail_report.is_empty() {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                crate::i18n::label(ui, &self.detail_report);
            });
        }
        if !self.summary.is_empty() {
            ui.add_space(8.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                crate::i18n::strong(ui, "Before → After", NEON_CYAN);
                crate::i18n::label(ui, &self.summary);
            });
        }
    }

    /// Handles a click on a fix tile.
    fn activate(&mut self, f: &'static FixDef) {
        match f.act {
            Act::Job(job) => {
                if self.preview_mode {
                    self.pending = Some(Pending::for_fix(f, job));
                } else {
                    self.start_task_named(f.title, job);
                }
            }
            Act::Goto(tab) => self.active_tab = tab,
            Act::Uri(uri) => {
                open_uri(uri);
                self.status_text = format!("Opened: {}", f.title);
            }
        }
    }

    /// The preview / confirmation window (modal-style, centered).
    pub fn show_pending(&mut self, ctx: &egui::Context) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        let (mut run, mut cancel) = (false, false);
        let max_w = (ctx.screen_rect().width() - 40.0).clamp(260.0, 640.0);
        let max_h = (ctx.screen_rect().height() * 0.45).max(120.0);
        egui::Window::new(egui::RichText::new(crate::i18n::show(&p.title)).strong().color(NEON_CYAN))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .max_width(max_w)
            .show(ctx, |ui| {
                ui.set_max_width(max_w);
                if p.needs_ack {
                    crate::i18n::strong(ui, "Please read before continuing", NEON_MAGENTA);
                } else {
                    crate::i18n::strong(ui, "This fix will run:", NEON_CYAN);
                }
                egui::ScrollArea::vertical()
                    .max_height(max_h)
                    .auto_shrink([true, true])
                    .show(ui, |ui| {
                        crate::i18n::label(ui, &p.body);
                        if !p.warn.is_empty() {
                            ui.add_space(8.0);
                            crate::i18n::strong(ui, &p.warn, NEON_MAGENTA);
                        }
                    });
                ui.add_space(8.0);
                if p.needs_ack {
                    ui.checkbox(&mut p.ack, crate::i18n::show("I understand and have saved my work"));
                }
                ui.horizontal_wrapped(|ui| {
                    let can_run = !p.needs_ack || p.ack;
                    if ui.add_enabled(can_run, egui::Button::new(crate::i18n::show("Run"))).clicked() {
                        run = true;
                    }
                    if ui.button(crate::i18n::show("Cancel")).clicked() {
                        cancel = true;
                    }
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if cancel {
            self.pending = None;
        } else if run {
            if let Some(p) = self.pending.take() {
                match p.action {
                    PendingAction::Job(job) => self.start_task_named(&p.title, job),
                    PendingAction::RunAll => self.start_task_named("Run All Fixes", run_all),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_fix_text_has_an_arabic_translation() {
        let _g = crate::i18n::test_lock();
        crate::i18n::set_lang(crate::i18n::Lang::Ar);
        let mut missing = Vec::new();
        for f in FIXES {
            let mut texts = vec![f.title, f.desc];
            texts.extend(f.preview.lines());
            texts.extend(f.warn.lines());
            const CMDS: [&str; 10] = [
                "ipconfig", "dism", "sfc", "netsh", "Stop-Service", "Start-Service",
                "Restart-Service", "w32tm", "Clear-RecycleBin", "taskkill",
            ];
            let is_cmd = |t: &str| {
                t.strip_prefix("• ")
                    .and_then(|r| r.split_whitespace().next())
                    .is_some_and(|w| CMDS.contains(&w))
            };
            for t in texts.into_iter().filter(|t| !t.trim().is_empty() && !is_cmd(t)) {
                if crate::i18n::tr(t) == t {
                    missing.push(t.to_owned());
                }
            }
        }
        crate::i18n::set_lang(crate::i18n::Lang::En);
        assert!(missing.is_empty(), "untranslated: {:#?}", missing);
    }

    #[test]
    fn every_job_has_preview_text_and_unique_title() {
        let mut seen = std::collections::HashSet::new();
        for f in FIXES {
            assert!(seen.insert(f.title), "duplicate title {}", f.title);
            if matches!(f.act, Act::Job(_)) {
                assert!(!f.preview.is_empty(), "{} has no preview", f.title);
            }
        }
    }

    #[test]
    fn search_matches_words_anywhere() {
        let sound = FIXES.iter().find(|f| f.title == "Fix No Sound").unwrap();
        assert!(matches(sound, "audio"));
        assert!(matches(sound, "headphones sound"));
        assert!(!matches(sound, "printer"));
        let gpu = FIXES
            .iter()
            .find(|f| f.title == "Fix Black Screen / Flicker")
            .unwrap();
        assert!(matches(gpu, "black screen"));
    }

    #[test]
    fn run_all_excludes_irreversible_fixes() {
        for f in FIXES.iter().filter(|f| f.run_all) {
            assert!(matches!(f.act, Act::Job(_)));
            assert_ne!(f.title, "Empty Recycle Bin");
            assert_ne!(f.title, "Fix Black Screen / Flicker");
        }
    }

    #[test]
    fn summary_heuristic() {
        assert!(looks_clean("Done! Temp junk cleaned — freed 1.0 GB."));
        assert!(!looks_clean("Done with 2 warning(s) — see report."));
        assert!(!looks_clean("Could not restart audio services — see report."));
        assert!(!looks_clean(""));
    }
}
