//! The Fixes tab: one data-driven table of fixes, a search box, the
//! "preview before running" dialog, Run All, and three newer fixes
//! (file associations, black screen / flicker, missing network adapter).
//!
//! Nothing runs without the user clicking a button, and with preview mode on
//! (the default) every fix first shows exactly which commands it will run.

use crate::{
    cancel_requested, checkpoint_before, first_err, open_uri, ps_fix_core, run_cmd,
    run_cmd_cancellable, run_ps, tail_lines, task_audio, task_bluetooth, task_clock,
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
    /// Offer to create a System Restore point first (system-level changes).
    pub restore: bool,
    /// Needs an elevated administrator token.
    pub admin: bool,
}

// --------------------------------------------------------------------------
// New fixes
// --------------------------------------------------------------------------

const PS_ASSOC: &str = r##"$map = [ordered]@{ '.exe'='exefile'; '.com'='comfile'; '.bat'='batfile'; '.cmd'='cmdfile'; '.lnk'='lnkfile'; '.msi'='Msi.Package'; '.reg'='regfile' }
# Back up the keys that are about to change; double-click a .reg file to restore it.
$bk = Join-Path $env:LOCALAPPDATA 'WinFixy\backups'
New-Item -ItemType Directory -Path $bk -Force | Out-Null
$ts = Get-Date -Format 'yyyyMMdd-HHmmss'
foreach ($ext in $map.Keys) {
  foreach ($hive in 'HKLM','HKCU') {
    if (Test-Path -LiteralPath ($hive + ':\Software\Classes\' + $ext)) {
      & reg.exe export ($hive + '\Software\Classes\' + $ext) (Join-Path $bk ('assoc-' + $hive + '-' + $ext.TrimStart('.') + '-' + $ts + '.reg')) /y | Out-Null
    }
  }
}
foreach ($cls in 'exefile','batfile','cmdfile','comfile') {
  if (Test-Path -LiteralPath ('HKLM:\SOFTWARE\Classes\' + $cls)) {
    & reg.exe export ('HKLM\SOFTWARE\Classes\' + $cls) (Join-Path $bk ('assoc-HKLM-class-' + $cls + '-' + $ts + '.reg')) /y | Out-Null
  }
}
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
         The old registry keys were saved to %LOCALAPPDATA%\\WinFixy\\backups (double-click a \
         .reg file there to restore it). Sign out and back in if a program still refuses to open.",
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
// More fixes
// --------------------------------------------------------------------------

const PS_SEARCH: &str = r##"$svc = 'WSearch'
Stop-Service -Name $svc -Force -ErrorAction Stop
try {
  $db = Join-Path $env:ProgramData 'Microsoft\Search\Data\Applications\Windows\Windows.edb'
  if (Test-Path -LiteralPath $db) { Remove-Item -LiteralPath $db -Force -ErrorAction Stop }
}
finally { Start-Service -Name $svc -ErrorAction SilentlyContinue }
Write-Output ('SEARCH|' + (Get-Service -Name $svc).Status)"##;

fn task_search(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Resetting the Windows Search index...",
        PS_SEARCH,
        "Windows Search was restarted with a fresh index. It rebuilds in the background, so results may be incomplete for a while.",
        "Done! Windows Search index reset.",
        "Windows Search reset failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

const PS_PROXY: &str = r##"netsh winhttp reset proxy | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'netsh winhttp reset proxy failed (run WinFixy as administrator).' }
$k = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
Set-ItemProperty -Path $k -Name ProxyEnable -Value 0 -Type DWord -Force
Remove-ItemProperty -Path $k -Name ProxyServer -ErrorAction SilentlyContinue
Remove-ItemProperty -Path $k -Name AutoConfigURL -ErrorAction SilentlyContinue
Write-Output 'PROXY|OK'"##;

fn task_proxy(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Resetting proxy settings...",
        PS_PROXY,
        "Proxy settings reset (WinHTTP and this user's Internet Settings). A work or school policy may apply its own proxy again.",
        "Done! Proxy settings reset.",
        "Proxy reset failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

/// Runs one program for a simple "reset" fix and turns its exit code into a
/// report line plus a summary.
fn simple_cmd_core(
    tx: &Sender<TaskMessage>,
    status: &str,
    program: &str,
    args: &[&str],
    ok_note: &str,
    ok_summary: &str,
    fail_summary: &str,
) -> String {
    let _ = tx.send(TaskMessage::Status(status.into()));
    let r = run_cmd(program, args);
    if r.ok {
        let _ = tx.send(TaskMessage::Report(format!("✔ {}", ok_note)));
        ok_summary.to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ {} {} failed: {}",
            program,
            args.join(" "),
            tail_lines(&r.output, 3)
        )));
        fail_summary.to_owned()
    }
}

fn task_firewall(tx: Sender<TaskMessage>) {
    let s = simple_cmd_core(
        &tx,
        "Resetting Windows Firewall to its defaults...",
        "netsh",
        &["advfirewall", "reset"],
        "Windows Firewall was reset to the Windows defaults. Apps will ask for permission again when they need network access.",
        "Done! Windows Firewall reset.",
        "Firewall reset failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_power(tx: Sender<TaskMessage>) {
    let s = simple_cmd_core(
        &tx,
        "Restoring the default power plans...",
        "powercfg",
        &["-restoredefaultschemes"],
        "The default power plans were restored.",
        "Done! Power plans reset.",
        "Power plan reset failed — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

const PS_START_MENU: &str = r##"$names = 'Microsoft.Windows.ShellExperienceHost','Microsoft.Windows.StartMenuExperienceHost','MicrosoftWindows.Client.CBS'
foreach ($name in $names) {
  foreach ($p in @(Get-AppxPackage -Name $name -AllUsers -ErrorAction SilentlyContinue)) {
    $m = Join-Path $p.InstallLocation 'AppxManifest.xml'
    if (-not (Test-Path -LiteralPath $m)) { continue }
    try {
      Add-AppxPackage -DisableDevelopmentMode -Register $m -ErrorAction Stop
      Write-Output ('REREG|' + $name)
    }
    catch { Write-Output ('REREGFAIL|' + $name + '|' + $_.Exception.Message) }
  }
}
Stop-Process -Name StartMenuExperienceHost -Force -ErrorAction SilentlyContinue"##;

fn task_start_menu(tx: Sender<TaskMessage>) {
    let _ = tx.send(TaskMessage::Status(
        "Re-registering the Start menu and shell...".into(),
    ));
    let res = run_ps(PS_START_MENU);
    let mut notes: Vec<String> = Vec::new();
    let mut ok = 0usize;
    for line in res.output.lines() {
        if let Some(n) = line.strip_prefix("REREG|") {
            ok += 1;
            notes.push(format!("✔ Re-registered: {}", n.trim()));
        } else if let Some(rest) = line.strip_prefix("REREGFAIL|") {
            let mut it = rest.splitn(2, '|');
            let name = it.next().unwrap_or("").trim();
            let msg = it.next().unwrap_or("").trim();
            notes.push(format!("⚠ Could not re-register {}: {}", name, msg));
        }
    }
    let summary = if !res.ok {
        notes.push(format!("⚠ {}", first_err(&res)));
        "Start menu repair failed — see report.".to_owned()
    } else if ok == 0 {
        notes.push("⚠ No Start menu packages were found to re-register.".into());
        "Start menu repair failed — see report.".to_owned()
    } else {
        notes.push("ℹ Sign out and back in if the Start menu still does not open.".into());
        "Done! Start menu re-registered.".to_owned()
    };
    let _ = tx.send(TaskMessage::Report(notes.join("\n")));
    let _ = tx.send(TaskMessage::Done(summary));
}

const PS_DO_CACHE: &str = r##"Delete-DeliveryOptimizationCache -Force
Write-Output 'DO|OK'"##;

fn task_do_cache(tx: Sender<TaskMessage>) {
    let s = ps_fix_core(
        &tx,
        "Clearing the Delivery Optimization cache...",
        PS_DO_CACHE,
        "The Delivery Optimization cache was cleared.",
        "Done! Update download cache cleared.",
        "Could not clear the update download cache — see report.",
    );
    let _ = tx.send(TaskMessage::Done(s));
}

fn task_wmi(tx: Sender<TaskMessage>) {
    let _ = tx.send(TaskMessage::Status(
        "Checking and repairing the WMI repository...".into(),
    ));
    let r = run_cmd("winmgmt", &["/salvagerepository"]);
    let summary = if r.ok {
        let _ = tx.send(TaskMessage::Report(format!("✔ {}", tail_lines(&r.output, 2))));
        "Done! WMI repository checked.".to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ winmgmt /salvagerepository failed: {}",
            tail_lines(&r.output, 3)
        )));
        "WMI repair failed — see report.".to_owned()
    };
    let _ = tx.send(TaskMessage::Done(summary));
}

fn task_component_cleanup(tx: Sender<TaskMessage>) {
    let _ = tx.send(TaskMessage::Status(
        "Cleaning the Windows component store (this can take 10-20 mins)...".into(),
    ));
    let r = run_cmd_cancellable("dism", &["/Online", "/Cleanup-Image", "/StartComponentCleanup"]);
    let summary = if cancel_requested() && !r.ok {
        let _ = tx.send(TaskMessage::Report(
            "⚠ Cancelled — DISM was stopped before it finished.".into(),
        ));
        "Cancelled — nothing was left half-changed by WinFixy.".to_owned()
    } else if r.ok {
        let _ = tx.send(TaskMessage::Report("✔ The component store was cleaned.".into()));
        "Done! Windows component store cleaned.".to_owned()
    } else {
        let _ = tx.send(TaskMessage::Report(format!(
            "⚠ DISM ended with an error ({}).",
            tail_lines(&r.output, 2)
        )));
        "Component store cleanup failed — see report.".to_owned()
    };
    let _ = tx.send(TaskMessage::Done(summary));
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: true,
        admin: true,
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
        restore: true,
        admin: true,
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
        restore: true,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: false,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: false,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: false,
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
        restore: false,
        admin: false,
    },
    FixDef {
        title: "Fix Broken .exe & File Associations",
        desc: "Repairs programs that won't open",
        preview: "• For .exe .com .bat .cmd .lnk .msi .reg: set the system file type back to its Windows default (HKLM\\SOFTWARE\\Classes)\n• Restore the default open command for exe, bat, cmd and com files\n• Remove per-user overrides for those types (HKCU\\Software\\Classes and FileExts\\...\\UserChoice)\n• First save a backup of the old keys as .reg files in %LOCALAPPDATA%\\WinFixy\\backups",
        warn: "Custom \"open with\" choices for those file types are reset.",
        tags: "exe files associations open with won't open programs not opening lnk shortcut registry",
        act: Act::Job(task_assoc),
        essential: false,
        run_all: true,
        restore: true,
        admin: true,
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
        restore: false,
        admin: true,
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
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Reset Windows Search",
        desc: "Rebuilds the search index",
        preview: "• Stop-Service WSearch\n• Delete the search index database (C:\\ProgramData\\Microsoft\\Search\\Data\\Applications\\Windows\\Windows.edb)\n• Start-Service WSearch (Windows rebuilds the index in the background)",
        warn: "Search results are incomplete while Windows rebuilds the index, which can take a while and use some CPU and disk.",
        tags: "search index windows search not finding files start menu search slow indexing",
        act: Act::Job(task_search),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Reset Proxy Settings",
        desc: "Fixes 'no internet' caused by a stuck proxy",
        preview: "• netsh winhttp reset proxy\n• Turn off the per-user proxy and remove the saved proxy server and setup-script address (HKCU Internet Settings)",
        warn: "A proxy you rely on (for example a work or school proxy) must be set up again.",
        tags: "proxy internet no connection browser can't connect websites not loading vpn leftover",
        act: Act::Job(task_proxy),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Reset Windows Firewall",
        desc: "Restores the default firewall rules",
        preview: "• netsh advfirewall reset",
        warn: "Removes every custom firewall rule, including rules added by games, VPNs and other apps. The Windows defaults are restored.",
        tags: "firewall blocked network apps connection rules reset defender firewall",
        act: Act::Job(task_firewall),
        essential: false,
        run_all: false,
        restore: true,
        admin: true,
    },
    FixDef {
        title: "Reset Power Plans",
        desc: "Restores the default power plans",
        preview: "• powercfg -restoredefaultschemes",
        warn: "Custom power plans are deleted and the default plans are restored.",
        tags: "power plan battery sleep performance balanced high performance missing",
        act: Act::Job(task_power),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Repair Start Menu",
        desc: "Re-registers the Start menu and shell",
        preview: "• Re-register the Start menu and shell experience packages for all users (Get-AppxPackage -AllUsers / Add-AppxPackage -Register)\n• Restart the Start menu process (Windows starts it again automatically)",
        warn: "The Start menu may flicker or close for a moment.",
        tags: "start menu not opening search box taskbar critical error windows key shell",
        act: Act::Job(task_start_menu),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Clear Update Download Cache",
        desc: "Clears the Delivery Optimization cache",
        preview: "• Delete-DeliveryOptimizationCache -Force",
        warn: "",
        tags: "delivery optimization cache disk space updates downloads clear",
        act: Act::Job(task_do_cache),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
    },
    FixDef {
        title: "Repair WMI Repository",
        desc: "Fixes broken system information queries",
        preview: "• winmgmt /salvagerepository — checks the WMI repository and rebuilds it only if it is inconsistent",
        warn: "Some management tools may fail for a moment while the repository is rebuilt.",
        tags: "wmi repository winmgmt system information errors 0x80041003 management",
        act: Act::Job(task_wmi),
        essential: false,
        run_all: false,
        restore: true,
        admin: true,
    },
    FixDef {
        title: "Clean Windows Component Store",
        desc: "Frees space used by old update files",
        preview: "• dism /Online /Cleanup-Image /StartComponentCleanup",
        warn: "Can take 10–20 minutes. Older versions of updated components may be removed right away, so some recent updates may no longer be uninstallable.",
        tags: "winsxs component store disk space dism cleanup old updates free space",
        act: Act::Job(task_component_cleanup),
        essential: false,
        run_all: false,
        restore: false,
        admin: true,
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
        restore: false,
        admin: false,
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
        restore: false,
        admin: false,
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
        restore: false,
        admin: false,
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
    /// Offer "create a System Restore point first" (checked by default).
    offer_restore: bool,
    restore: bool,
    admin: bool,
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
            offer_restore: f.restore,
            restore: f.restore,
            admin: f.admin,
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
                   • You can press Cancel: DISM, SFC and disk scans stop right away, other fixes finish their current safe step and the rest are skipped. Don't shut down or put the PC to sleep until it finishes.\n\
                   • Save your work and close other programs first."
                .to_owned(),
            action: PendingAction::RunAll,
            needs_ack: true,
            ack: false,
            offer_restore: true,
            restore: true,
            admin: true,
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
    let mut started = 0usize;
    for (i, (title, job)) in jobs.into_iter().enumerate() {
        if cancel_requested() {
            sections.push(format!(
                "■ {}\nSkipped — Run All was cancelled before this fix started.",
                title
            ));
            continue;
        }
        started += 1;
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
    let summary = if cancel_requested() {
        format!("Cancelled — Run All stopped after {} of {} fixes.", started, n)
    } else {
        format!(
            "Run All finished: {} of {} fixes completed without warnings — see the report below.",
            clean, n
        )
    };
    let _ = tx.send(TaskMessage::Done(summary));
}

/// Fix summaries are human sentences, so "clean" is a keyword heuristic.
fn looks_clean(summary: &str) -> bool {
    let s = summary.to_lowercase();
    !summary.is_empty()
        && !["warning", "could not", "failed", "error", "blocked", "found quarantined", "cancelled"]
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
    // Decide by the layout actually in use (egui's Grid cannot be right-to-left).
    if ui.layout().prefer_right_to_left() {
        // Mirrored: the first fix of every row sits at the right edge.
        for row in fixes.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for f in row {
                    if crate::i18n::tile(ui, egui::vec2(w, h), f.title, f.desc).clicked() {
                        picked = Some(*f);
                    }
                }
            });
        }
        return picked;
    }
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
                .horizontal_align(if crate::i18n::is_rtl() {
                    egui::Align::Max
                } else {
                    egui::Align::Min
                })
                .desired_width(ui.available_width()),
        );
        ui.horizontal_wrapped(|ui| {
            crate::i18n::checkbox(ui, &mut self.preview_mode, "Preview before running");
            let run_all_btn = egui::Button::new(
                egui::RichText::new(crate::i18n::show("Run All Fixes"))
                    .strong()
                    .color(NEON_MAGENTA),
            );
            if ui.add_enabled(!self.is_busy, run_all_btn).clicked() {
                if self.is_admin {
                    self.pending = Some(Pending::run_all());
                } else {
                    self.elevate_prompt = true;
                }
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
            crate::i18n::collapsing(
                ui,
                "keys_card",
                "Black screen or flickering? Try these keys first",
                NEON_CYAN,
                false,
                |ui| {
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
                },
            );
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
                if f.admin && !self.is_admin {
                    self.elevate_prompt = true;
                } else if self.preview_mode {
                    self.pending = Some(Pending::for_fix(f, job));
                } else {
                    self.start_job(f.title, f.admin, f.restore, job);
                }
            }
            Act::Goto(tab) => self.active_tab = tab,
            Act::Uri(uri) => {
                open_uri(uri);
                self.status_text = format!("Opened: {}", f.title);
            }
        }
    }

    /// Starts a fix, optionally taking a System Restore point first.
    fn start_job(&mut self, title: &str, admin: bool, restore: bool, job: TaskFn) {
        let name = title.to_owned();
        self.start_task_named(title, admin, move |tx| {
            if restore {
                checkpoint_before(&tx, &name);
            }
            job(tx)
        });
    }

    /// The preview / confirmation window (modal-style, centered).
    pub fn show_pending(&mut self, ctx: &egui::Context) {
        let Some(p) = self.pending.as_mut() else {
            return;
        };
        let (mut run, mut cancel) = (false, false);
        let max_w = (ctx.screen_rect().width() - 40.0).clamp(260.0, 640.0);
        let max_h = (ctx.screen_rect().height() * 0.45).max(120.0);
        let rtl = crate::i18n::is_rtl();
        egui::Window::new(egui::RichText::new(crate::i18n::show(&p.title)).strong().color(NEON_CYAN))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .title_bar(!rtl)
            .max_width(max_w)
            .show(ctx, |ui| {
              ui.with_layout(crate::i18n::main_layout(), |ui| {
                ui.set_max_width(max_w);
                if rtl {
                    crate::i18n::strong(ui, &p.title, NEON_CYAN);
                }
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
                if p.offer_restore {
                    crate::i18n::checkbox(
                        ui,
                        &mut p.restore,
                        "Create a System Restore point first (recommended)",
                    );
                }
                if p.needs_ack {
                    crate::i18n::checkbox(ui, &mut p.ack, "I understand and have saved my work");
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
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            cancel = true;
        }
        if cancel {
            self.pending = None;
        } else if run {
            if let Some(p) = self.pending.take() {
                match p.action {
                    PendingAction::Job(job) => {
                        self.start_job(&p.title, p.admin, p.restore, job)
                    }
                    PendingAction::RunAll => {
                        let restore = p.restore;
                        self.start_task_named("Run All Fixes", true, move |tx| {
                            if restore {
                                checkpoint_before(&tx, "Run All Fixes");
                            }
                            run_all(tx)
                        });
                    }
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
            const CMDS: [&str; 13] = [
                "ipconfig", "dism", "sfc", "netsh", "Stop-Service", "Start-Service",
                "Restart-Service", "w32tm", "Clear-RecycleBin", "taskkill", "powercfg",
                "winmgmt", "Delete-DeliveryOptimizationCache",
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
    fn restore_points_only_for_admin_fixes_and_admin_flags_are_sane() {
        for f in FIXES {
            if f.restore {
                assert!(f.admin, "{} offers a restore point but is not admin", f.title);
            }
            if !matches!(f.act, Act::Job(_)) {
                assert!(!f.admin && !f.restore, "{} is not a job", f.title);
            }
        }
        assert!(FIXES.len() >= 29);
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
