//! Two tools that are lists, not one-click jobs:
//!
//! * **Startup tab** (slow boot): shows the apps that launch at sign-in and
//!   lets the user switch them off or on. It uses the same
//!   `StartupApproved` registry flags Task Manager uses, so nothing is
//!   deleted and every change can be undone with the same switch.
//! * **Disk tab**: a read-only scan that shows the biggest folders and files.
//!   It never deletes or changes anything.

use crate::{
    applog, first_err, format_bytes, run_ps, truncate, PcRescueApp, NEON_CYAN, NEON_MAGENTA,
    NEON_VIOLET,
};
use eframe::egui;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

// --------------------------------------------------------------------------
// State
// --------------------------------------------------------------------------

#[derive(Clone)]
pub struct StartupItem {
    /// true = "all users" (HKLM), false = current user (HKCU).
    pub machine: bool,
    pub name: String,
    pub command: String,
    pub enabled: bool,
}

#[derive(Clone, Default)]
pub struct ScanResult {
    pub root: String,
    pub files: u64,
    pub bytes: u64,
    pub top_files: Vec<(u64, String)>,
    pub top_folders: Vec<(u64, String)>,
    pub skipped: u64,
    pub cancelled: bool,
    pub secs: f32,
}

pub enum ExtraMsg {
    Startup {
        items: Vec<StartupItem>,
        boot_ms: Option<u64>,
    },
    StartupError(String),
    StartupToggled {
        name: String,
        enabled: bool,
        ok: bool,
        detail: String,
    },
    ScanProgress {
        files: u64,
        bytes: u64,
        dir: String,
    },
    ScanDone(ScanResult),
}

pub struct ExtrasState {
    tx: Sender<ExtraMsg>,
    rx: Receiver<ExtraMsg>,
    startup: Vec<StartupItem>,
    boot_ms: Option<u64>,
    startup_loaded: bool,
    startup_busy: bool,
    startup_note: String,
    scan_path: String,
    scan_running: bool,
    cancel: Arc<AtomicBool>,
    scan_progress: Option<(u64, u64, String)>,
    scan_result: Option<ScanResult>,
}

impl ExtrasState {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
        ExtrasState {
            tx,
            rx,
            startup: Vec::new(),
            boot_ms: None,
            startup_loaded: false,
            startup_busy: false,
            startup_note: String::new(),
            scan_path: format!("{}\\", drive),
            scan_running: false,
            cancel: Arc::new(AtomicBool::new(false)),
            scan_progress: None,
            scan_result: None,
        }
    }

    /// True while a background job is running (the UI keeps repainting).
    pub fn is_active(&self) -> bool {
        self.startup_busy || self.scan_running
    }
}

// --------------------------------------------------------------------------
// Startup manager
// --------------------------------------------------------------------------

const PS_STARTUP_LIST: &str = r##"$sets = @(
  @{ Machine = 0; Run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'; App = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run' },
  @{ Machine = 1; Run = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Run'; App = 'HKLM:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run' }
)
foreach ($set in $sets) {
  if (-not (Test-Path -LiteralPath $set.Run)) { continue }
  $run = Get-Item -LiteralPath $set.Run
  $app = $null
  if (Test-Path -LiteralPath $set.App) { $app = Get-Item -LiteralPath $set.App }
  foreach ($n in $run.GetValueNames()) {
    if ([string]::IsNullOrEmpty($n) -or $n -match '[\r\n|]') { continue }
    $en = 1
    if ($app) {
      $v = $app.GetValue($n)
      if ($v -is [byte[]] -and $v.Length -gt 0 -and (($v[0] -band 1) -eq 1)) { $en = 0 }
    }
    $cmd = ([string]$run.GetValue($n)) -replace '[\r\n|]', ' '
    Write-Output ('STARTUP|' + $set.Machine + '|' + $en + '|' + $n + '|' + $cmd)
  }
}
try {
  $e = Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-Diagnostics-Performance/Operational'; Id = 100 } -MaxEvents 1 -ErrorAction Stop
  $d = ([xml]$e.ToXml()).Event.EventData.Data | Where-Object { $_.Name -eq 'BootTime' }
  if ($d) { Write-Output ('BOOT|' + $d.'#text') }
} catch { }"##;

/// Quotes a value as a PowerShell single-quoted string (doubling every
/// character PowerShell treats as a single quote, including the curly ones).
fn ps_sq(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

fn toggle_script(machine: bool, name: &str, enable: bool) -> String {
    let hive = if machine { "HKLM" } else { "HKCU" };
    let bytes = if enable {
        "2,0,0,0,0,0,0,0,0,0,0,0"
    } else {
        "3,0,0,0,0,0,0,0,0,0,0,0"
    };
    format!(
        "$key = '{hive}:\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run'\n\
         if (-not (Test-Path -LiteralPath $key)) {{ New-Item -Path $key -Force | Out-Null }}\n\
         New-ItemProperty -LiteralPath $key -Name {name} -PropertyType Binary -Value ([byte[]]({bytes})) -Force | Out-Null\n\
         Write-Output 'OK'",
        hive = hive,
        name = ps_sq(name),
        bytes = bytes
    )
}

fn parse_startup(output: &str) -> (Vec<StartupItem>, Option<u64>) {
    let mut items = Vec::new();
    let mut boot = None;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("STARTUP|") {
            let mut it = rest.splitn(4, '|');
            let machine = it.next().unwrap_or("0").trim() == "1";
            let enabled = it.next().unwrap_or("1").trim() != "0";
            let name = it.next().unwrap_or("").to_owned();
            let command = it.next().unwrap_or("").trim().to_owned();
            if !name.is_empty() {
                items.push(StartupItem {
                    machine,
                    name,
                    command,
                    enabled,
                });
            }
        } else if let Some(ms) = line.strip_prefix("BOOT|") {
            boot = ms.trim().parse().ok();
        }
    }
    items.sort_by_key(|i| i.name.to_lowercase());
    (items, boot)
}

// --------------------------------------------------------------------------
// Disk scanner (read-only)
// --------------------------------------------------------------------------

const TOP_FILES: usize = 30;
const TOP_FOLDERS: usize = 15;
const MAX_DEPTH: usize = 64;

/// Symlinks / junctions / OneDrive placeholders are skipped: following them
/// double-counts data and junction loops never end.
#[cfg(windows)]
fn is_link(md: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}
#[cfg(not(windows))]
fn is_link(md: &fs::Metadata) -> bool {
    md.file_type().is_symlink()
}

/// Walks `root`, totalling file sizes per top-level child folder and keeping
/// the largest files. Calls `progress(files, bytes, current_dir)` about four
/// times a second. Stops early (cancelled = true) when `cancel` is set.
pub fn scan_blocking(
    root: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64, &str),
) -> ScanResult {
    let started = Instant::now();
    let mut res = ScanResult {
        root: root.display().to_string(),
        ..Default::default()
    };
    let mut buckets: HashMap<String, u64> = HashMap::new();
    let mut top: Vec<(u64, String)> = Vec::new();
    let mut floor = 0u64;
    let mut last_report = Instant::now();
    // (directory, depth, top-level folder it belongs to)
    let mut stack: Vec<(PathBuf, usize, Option<String>)> = vec![(root.to_path_buf(), 0, None)];

    while let Some((dir, depth, bucket)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            res.cancelled = true;
            break;
        }
        let rd = match fs::read_dir(&dir) {
            Ok(r) => r,
            Err(_) => {
                res.skipped += 1;
                continue;
            }
        };
        for entry in rd.flatten() {
            let Ok(md) = entry.metadata() else {
                res.skipped += 1;
                continue;
            };
            if is_link(&md) {
                continue;
            }
            let path = entry.path();
            if md.is_dir() {
                if depth < MAX_DEPTH {
                    let b = bucket
                        .clone()
                        .unwrap_or_else(|| path.display().to_string());
                    stack.push((path, depth + 1, Some(b)));
                }
            } else if md.is_file() {
                let size = md.len();
                res.files += 1;
                res.bytes += size;
                let key = bucket
                    .clone()
                    .unwrap_or_else(|| "(files directly in this folder)".to_owned());
                *buckets.entry(key).or_insert(0) += size;
                if size > floor {
                    top.push((size, path.display().to_string()));
                    if top.len() >= TOP_FILES * 8 {
                        top.sort_unstable_by(|a, b| b.0.cmp(&a.0));
                        top.truncate(TOP_FILES);
                        floor = top.last().map(|t| t.0).unwrap_or(0);
                    }
                }
            }
        }
        if last_report.elapsed() > Duration::from_millis(250) {
            progress(res.files, res.bytes, &dir.display().to_string());
            last_report = Instant::now();
        }
    }

    top.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    top.truncate(TOP_FILES);
    res.top_files = top;
    let mut folders: Vec<(u64, String)> = buckets.into_iter().map(|(k, v)| (v, k)).collect();
    folders.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    folders.truncate(TOP_FOLDERS);
    res.top_folders = folders;
    res.secs = started.elapsed().as_secs_f32();
    res
}

fn reveal_in_explorer(path: &str) {
    let mut cmd = Command::new("explorer.exe");
    cmd.arg(format!("/select,{}", path));
    let _ = cmd.spawn();
}

// --------------------------------------------------------------------------
// Behaviour on the app
// --------------------------------------------------------------------------

impl PcRescueApp {
    /// Drains messages from the startup / scan worker threads.
    pub fn poll_extras(&mut self) {
        while let Ok(msg) = self.extras.rx.try_recv() {
            match msg {
                ExtraMsg::Startup { items, boot_ms } => {
                    self.extras.startup = items;
                    self.extras.boot_ms = boot_ms;
                    self.extras.startup_loaded = true;
                    self.extras.startup_busy = false;
                }
                ExtraMsg::StartupError(e) => {
                    self.extras.startup_loaded = true;
                    self.extras.startup_busy = false;
                    self.extras.startup_note = format!("Could not read startup apps: {}", e);
                }
                ExtraMsg::StartupToggled {
                    name,
                    enabled,
                    ok,
                    detail,
                } => {
                    self.extras.startup_busy = false;
                    let line = if ok {
                        format!(
                            "{} '{}' — takes effect at your next sign-in.",
                            if enabled { "Enabled" } else { "Disabled" },
                            name
                        )
                    } else {
                        format!("Could not change '{}': {}", name, detail)
                    };
                    applog::log(&format!("STARTUP: {}", line));
                    self.extras.startup_note = line;
                    self.refresh_startup();
                }
                ExtraMsg::ScanProgress { files, bytes, dir } => {
                    self.extras.scan_progress = Some((files, bytes, dir));
                }
                ExtraMsg::ScanDone(res) => {
                    applog::log(&format!(
                        "DISK SCAN: {} — {} files, {}{}",
                        res.root,
                        res.files,
                        format_bytes(res.bytes),
                        if res.cancelled { " (stopped early)" } else { "" }
                    ));
                    self.extras.scan_running = false;
                    self.extras.scan_progress = None;
                    self.extras.scan_result = Some(res);
                }
            }
        }
    }

    fn refresh_startup(&mut self) {
        if self.extras.startup_busy {
            return;
        }
        self.extras.startup_busy = true;
        let tx = self.extras.tx.clone();
        thread::spawn(move || {
            let res = run_ps(PS_STARTUP_LIST);
            if res.ok {
                let (items, boot_ms) = parse_startup(&res.output);
                let _ = tx.send(ExtraMsg::Startup { items, boot_ms });
            } else {
                let _ = tx.send(ExtraMsg::StartupError(first_err(&res)));
            }
        });
    }

    fn toggle_startup(&mut self, machine: bool, name: String, enable: bool) {
        if self.extras.startup_busy {
            return;
        }
        self.extras.startup_busy = true;
        let tx = self.extras.tx.clone();
        thread::spawn(move || {
            let res = run_ps(&toggle_script(machine, &name, enable));
            let _ = tx.send(ExtraMsg::StartupToggled {
                ok: res.ok,
                detail: first_err(&res),
                name,
                enabled: enable,
            });
        });
    }

    fn start_scan(&mut self) {
        if self.extras.scan_running {
            return;
        }
        let mut text = self.extras.scan_path.trim().to_owned();
        if text.len() == 2 && text.ends_with(':') {
            text.push('\\');
        }
        let root = PathBuf::from(&text);
        if !root.is_dir() {
            self.status_text = "That folder does not exist — check the path.".to_owned();
            return;
        }
        applog::log(&format!("DISK SCAN started: {}", text));
        self.extras.cancel.store(false, Ordering::Relaxed);
        self.extras.scan_running = true;
        self.extras.scan_result = None;
        self.extras.scan_progress = None;
        let tx = self.extras.tx.clone();
        let cancel = Arc::clone(&self.extras.cancel);
        thread::spawn(move || {
            let res = scan_blocking(&root, &cancel, |files, bytes, dir| {
                let _ = tx.send(ExtraMsg::ScanProgress {
                    files,
                    bytes,
                    dir: dir.to_owned(),
                });
            });
            let _ = tx.send(ExtraMsg::ScanDone(res));
        });
    }

    pub fn show_startup_tab(&mut self, ui: &mut egui::Ui) {
        if !self.extras.startup_loaded && !self.extras.startup_busy {
            self.refresh_startup();
        }
        crate::i18n::heading(ui, "Startup Apps");
        crate::i18n::label(
            ui,
            "Fewer apps launching at sign-in means a faster boot. Switching one off only stops \
             it from starting automatically — nothing is uninstalled or deleted, and you can \
             switch it back on any time.",
        );
        ui.add_space(6.0);
        if let Some(ms) = self.extras.boot_ms {
            let secs = ms as f32 / 1000.0;
            let color = if secs <= 30.0 { NEON_CYAN } else { NEON_MAGENTA };
            crate::i18n::strong(ui, &format!("Last boot took {:.0} seconds", secs), color);
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.extras.startup_busy, egui::Button::new(crate::i18n::show("Refresh")))
                .clicked()
            {
                self.extras.startup_loaded = false;
                self.refresh_startup();
            }
            if self.extras.startup_busy {
                ui.spinner();
            }
        });
        if !self.extras.startup_note.is_empty() {
            crate::i18n::strong(ui, &self.extras.startup_note, NEON_VIOLET);
        }
        ui.add_space(6.0);

        let busy = self.extras.startup_busy;
        let mut action: Option<(bool, String, bool)> = None;
        if self.extras.startup.is_empty() && self.extras.startup_loaded && !busy {
            crate::i18n::label(ui, "No startup apps were found in the registry Run keys.");
        }
        for item in &self.extras.startup {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut enabled = item.enabled;
                let label = if item.machine {
                    format!("{}  (all users)", item.name)
                } else {
                    item.name.clone()
                };
                if ui
                    .add_enabled_ui(!busy, |ui| crate::i18n::checkbox(ui, &mut enabled, &label))
                    .inner
                    .changed()
                {
                    action = Some((item.machine, item.name.clone(), enabled));
                }
                ui.label(egui::RichText::new(truncate(&item.command, 120)).small());
            });
        }
        if let Some((machine, name, enable)) = action {
            self.toggle_startup(machine, name, enable);
        }
        ui.add_space(10.0);
        crate::i18n::small(
            ui,
            "Shown: apps registered in the Windows \"Run\" keys. Apps started by scheduled tasks \
             or the Startup folder are not listed here.",
        );
    }

    pub fn show_disk_tab(&mut self, ui: &mut egui::Ui) {
        crate::i18n::heading(ui, "Disk Usage");
        crate::i18n::label(
            ui,
            "Find what is using your disk space. This is a read-only scan: nothing is deleted \
             or changed.",
        );
        ui.add_space(6.0);

        let running = self.extras.scan_running;
        ui.add(
            egui::TextEdit::singleline(&mut self.extras.scan_path)
                .hint_text(crate::i18n::show("Folder or drive to scan, e.g. C:\\"))
                .desired_width(ui.available_width()),
        );
        let mut start = false;
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(!running, egui::Button::new(crate::i18n::show("Scan"))).clicked() {
                start = true;
            }
            if ui
                .add_enabled(!running, egui::Button::new(crate::i18n::show("My user folder")))
                .clicked()
            {
                if let Some(p) = std::env::var_os("USERPROFILE") {
                    self.extras.scan_path = PathBuf::from(p).display().to_string();
                    start = true;
                }
            }
            if ui.add_enabled(running, egui::Button::new(crate::i18n::show("Stop"))).clicked() {
                self.extras.cancel.store(true, Ordering::Relaxed);
            }
        });
        if start {
            self.start_scan();
        }

        if let Some((files, bytes, dir)) = &self.extras.scan_progress {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                crate::i18n::label(ui, &format!("{} files • {}", files, format_bytes(*bytes)));
            });
            ui.small(truncate(dir, 100));
        } else if running {
            ui.horizontal(|ui| {
                ui.spinner();
                crate::i18n::label(ui, "Starting scan...");
            });
        }

        let Some(res) = self.extras.scan_result.clone() else {
            return;
        };
        ui.add_space(8.0);
        let mut line = format!(
            "{} — {} files, {} in {:.0}s",
            res.root,
            res.files,
            format_bytes(res.bytes),
            res.secs
        );
        if res.cancelled {
            line = format!("Stopped early: {}", line);
        }
        crate::i18n::strong(ui, &line, NEON_CYAN);
        if res.skipped > 0 {
            crate::i18n::small(
                ui,
                &format!(
                    "{} folders could not be read (access denied) and are not counted.",
                    res.skipped
                ),
            );
        }

        ui.add_space(8.0);
        crate::i18n::colored(ui, "BIGGEST FOLDERS", crate::i18n::Kind::Small, NEON_VIOLET);
        let max = res.top_folders.first().map(|f| f.0).unwrap_or(1).max(1);
        let mut drill: Option<String> = None;
        for (size, name) in &res.top_folders {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(name);
                ui.add(
                    egui::ProgressBar::new(*size as f32 / max as f32)
                        .desired_width(ui.available_width())
                        .text(format_bytes(*size)),
                );
                if Path::new(name).is_dir() && ui.small_button(crate::i18n::show("Scan inside")).clicked() {
                    drill = Some(name.clone());
                }
            });
        }
        if let Some(path) = drill {
            self.extras.scan_path = path;
            self.start_scan();
        }

        ui.add_space(8.0);
        crate::i18n::colored(ui, "BIGGEST FILES", crate::i18n::Kind::Small, NEON_VIOLET);
        for (size, path) in &res.top_files {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format_bytes(*size))
                        .strong()
                        .color(NEON_CYAN),
                );
                if ui.small_button(crate::i18n::show("Show")).clicked() {
                    reveal_in_explorer(path);
                }
                ui.label(path);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_lines_parse() {
        let out = "STARTUP|0|1|OneDrive|\"C:\\Users\\a\\OneDrive.exe\" /background\n\
                   STARTUP|1|0|Spotify|C:\\Spotify.exe\n\
                   STARTUP|0|1||nothing\n\
                   BOOT|41250";
        let (items, boot) = parse_startup(out);
        assert_eq!(boot, Some(41250));
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "OneDrive");
        assert!(!items[0].machine && items[0].enabled);
        assert_eq!(items[1].name, "Spotify");
        assert!(items[1].machine && !items[1].enabled);
    }

    #[test]
    fn powershell_quoting_is_safe() {
        assert_eq!(ps_sq("Plain"), "'Plain'");
        assert_eq!(ps_sq("It's"), "'It''s'");
        assert_eq!(ps_sq("It\u{2019}s"), "'It\u{2019}\u{2019}s'");
        let script = toggle_script(false, "A'; Remove-Item x; '", false);
        assert!(script.contains("'A''; Remove-Item x; '''"));
        assert!(script.contains("HKCU:"));
        assert!(script.contains("3,0,0"));
        assert!(toggle_script(true, "x", true).contains("HKLM:"));
    }

    #[test]
    fn scanner_finds_largest_files_and_folders() {
        let base = std::env::temp_dir().join(format!("winfixy_scan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("big/deeper")).unwrap();
        fs::create_dir_all(base.join("small")).unwrap();
        fs::write(base.join("big/deeper/huge.bin"), vec![0u8; 5000]).unwrap();
        fs::write(base.join("big/medium.bin"), vec![0u8; 800]).unwrap();
        fs::write(base.join("small/tiny.txt"), vec![0u8; 10]).unwrap();
        fs::write(base.join("root.txt"), vec![0u8; 100]).unwrap();

        let cancel = AtomicBool::new(false);
        let res = scan_blocking(&base, &cancel, |_, _, _| {});
        assert_eq!(res.files, 4);
        assert_eq!(res.bytes, 5910);
        assert!(!res.cancelled);
        assert_eq!(res.top_files[0].0, 5000);
        assert!(res.top_files[0].1.ends_with("huge.bin"));
        assert_eq!(res.top_folders[0].0, 5800);
        assert!(res.top_folders[0].1.ends_with("big"));

        cancel.store(true, Ordering::Relaxed);
        let stopped = scan_blocking(&base, &cancel, |_, _, _| {});
        assert!(stopped.cancelled);
        let _ = fs::remove_dir_all(&base);
    }
}
