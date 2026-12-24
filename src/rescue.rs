//! WinFixy — Rescue Tools module
//! ==============================
//!
//! Contains the "always unlocked" rescue features that used to be the paid
//! Pro Rescue Pack: 1-Click Full Rescue (with a System Restore point), the
//! .txt PC Health Report, and Custom DNS Profiles.
//!
//! There is NO license system anywhere in this file or this crate: no key
//! verification, no key persistence, no feature gating. WinFixy is free and
//! donation-supported (see `src/donations.rs` and the Donate tab).
//!
//! Layout:
//!   1. Persistence  — %APPDATA%\winfixy\dns_profiles.txt
//!   2. RescueState  — UI state (plain data, compiles on any platform)
//!   3. Windows      — action cores + tasks + the Rescue Tools tab UI

use std::fs;
use std::path::PathBuf;

// ===========================================================================
// 1. Persistence — %APPDATA%\winfixy\dns_profiles.txt
// ===========================================================================

const CONFIG_DIR_NAME: &str = "winfixy";
const DNS_PROFILES_FILE_NAME: &str = "dns_profiles.txt";

fn config_dir() -> Option<PathBuf> {
    std::env::var("APPDATA")
        .ok()
        .map(|base| PathBuf::from(base).join(CONFIG_DIR_NAME))
}

/// A saved DNS profile.
#[derive(Clone)]
pub struct DnsProfile {
    pub name: String,
    pub primary: String,
    pub secondary: String,
}

pub fn load_dns_profiles() -> Vec<DnsProfile> {
    let path = match config_dir() {
        Some(d) => d.join(DNS_PROFILES_FILE_NAME),
        None => return Vec::new(),
    };
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    text.lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split('\t').collect();
            if parts.len() >= 2 && !parts[0].is_empty() {
                Some(DnsProfile {
                    name: parts[0].to_owned(),
                    primary: parts[1].to_owned(),
                    secondary: parts.get(2).copied().unwrap_or("").to_owned(),
                })
            } else {
                None
            }
        })
        .collect()
}

pub fn save_dns_profiles(profiles: &[DnsProfile]) {
    if let Some(dir) = config_dir() {
        if fs::create_dir_all(&dir).is_ok() {
            let text = profiles
                .iter()
                .map(|p| format!("{}\t{}\t{}", p.name, p.primary, p.secondary))
                .collect::<Vec<_>>()
                .join("\n");
            let _ = fs::write(dir.join(DNS_PROFILES_FILE_NAME), text);
        }
    }
}

// ===========================================================================
// 2. RescueState — UI state (plain data, compiles on any platform)
// ===========================================================================

pub struct RescueState {
    pub(crate) adapters: Vec<crate::AdapterInfo>,
    pub(crate) selected_adapter: Option<usize>,
    pub(crate) dns_profiles: Vec<DnsProfile>,
    pub(crate) selected_dns: Option<usize>,
    pub(crate) dns_name_input: String,
    pub(crate) dns_primary_input: String,
    pub(crate) dns_secondary_input: String,
    pub(crate) last_report_path: Option<String>,
}

impl RescueState {
    pub fn load() -> Self {
        Self {
            adapters: Vec::new(),
            selected_adapter: None,
            dns_profiles: load_dns_profiles(),
            selected_dns: None,
            dns_name_input: String::new(),
            dns_primary_input: String::new(),
            dns_secondary_input: String::new(),
            last_report_path: None,
        }
    }
}

// ===========================================================================
// 3. Rescue actions + Rescue Tools tab UI (Windows)
// ===========================================================================

#[cfg(windows)]
mod actions {
    use super::{save_dns_profiles, DnsProfile};
    use crate::{
        first_err, is_valid_dns, junk_core, parse_adapter_output, run_ps, security_core,
        unstick_core, wifi_core, AdapterInfo, PcRescueApp, TaskMessage,
    };
    use eframe::egui;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::mpsc::Sender;

    const PS_RESTORE_POINT: &str = r#"$before = @(Get-ComputerRestorePoint -ErrorAction SilentlyContinue).Count
Set-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore' -Name 'SystemRestorePointCreationFrequency' -Value 0 -Type DWord -Force -ErrorAction SilentlyContinue
Checkpoint-Computer -Description 'WinFixy Rescue' -RestorePointType MODIFY_SETTINGS -ErrorAction SilentlyContinue
Remove-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore' -Name 'SystemRestorePointCreationFrequency' -ErrorAction SilentlyContinue
$after = @(Get-ComputerRestorePoint -ErrorAction SilentlyContinue)
Write-Output ('POINTS|' + $before + '|' + $after.Count)"#;

    const PS_HEALTH: &str = r#"Write-Output ('DATE|' + (Get-Date -Format 'yyyy-MM-dd HH:mm'))
Write-Output ('DESKTOP|' + [Environment]::GetFolderPath('Desktop'))
$os = Get-CimInstance Win32_OperatingSystem
$cs = Get-CimInstance Win32_ComputerSystem
$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1
Write-Output ('OS|' + $os.Caption + ' (build ' + $os.BuildNumber + ')')
Write-Output ('MODEL|' + $cs.Manufacturer + ' ' + $cs.Model)
if ($cpu -and $cpu.Name) { Write-Output ('CPU|' + $cpu.Name) }
Write-Output ('RAM_GB|' + [math]::Round($cs.TotalPhysicalMemory / 1GB, 1))
Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3' | ForEach-Object { Write-Output ('DISK|' + $_.DeviceID + ' ' + [math]::Round($_.FreeSpace/1GB,1) + ' GB free of ' + [math]::Round($_.Size/1GB,1) + ' GB') }
$ub = (Get-Date) - $os.LastBootUpTime
Write-Output ('UPTIME|' + $ub.Days + 'd ' + $ub.Hours + 'h ' + $ub.Minutes + 'm')
try {
  $mp = Get-MpComputerStatus -ErrorAction Stop
  Write-Output ('DEFENDER|Real-time: ' + $mp.RealTimeProtectionEnabled + ' | Signatures: ' + $mp.AntivirusSignatureLastUpdated.ToString('yyyy-MM-dd'))
} catch { Write-Output 'DEFENDER|status unavailable' }
$ad = Get-NetAdapter | Where-Object { $_.Status -eq 'Up' -and $_.PhysicalMediaType -ne 'Unspecified' } | Select-Object -First 1
if ($ad) {
  Write-Output ('ADAPTER|' + $ad.Name + ' (' + $ad.LinkSpeed + ')')
  $dns = (Get-DnsClientServerAddress -InterfaceIndex $ad.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue).ServerAddresses -join ', '
  if ($dns) { Write-Output ('DNS|' + $dns) }
}"#;

    // -- Action cores ---------------------------------------------------------

    fn list_adapters() -> Vec<AdapterInfo> {
        let res = run_ps(
            "Get-NetAdapter | Where-Object { $_.PhysicalMediaType -ne 'Unspecified' } | Sort-Object Status -Descending | ForEach-Object { Write-Output ('ADAPTER|' + $_.ifIndex + '|' + $_.Status + '|' + $_.Name) }",
        );
        parse_adapter_output(&res.output)
    }

    fn restore_point_core(tx: &Sender<TaskMessage>) -> String {
        let _ = tx.send(TaskMessage::Status(
            "Creating a System Restore point (up to a minute)...".into(),
        ));
        let res = run_ps(PS_RESTORE_POINT);
        let mut before: i64 = -1;
        let mut after: i64 = -1;
        for line in res.output.lines() {
            if let Some(rest) = line.strip_prefix("POINTS|") {
                let mut it = rest.split('|');
                before = it.next().unwrap_or("").trim().parse().unwrap_or(-1);
                after = it.next().unwrap_or("").trim().parse().unwrap_or(-1);
            }
        }
        if after > before {
            "Done! System Restore point created.".to_owned()
        } else {
            "⚠ Restore point NOT created — enable System Restore (Control Panel → Recovery → Configure) and retry."
                .to_owned()
        }
    }

    fn dns_apply_core(
        tx: &Sender<TaskMessage>,
        if_index: u32,
        adapter_name: &str,
        primary: &str,
        secondary: &str,
    ) -> String {
        let _ = tx.send(TaskMessage::Status(format!(
            "Applying DNS on '{}'...",
            adapter_name
        )));
        let servers = if secondary.is_empty() {
            format!("'{}'", primary)
        } else {
            format!("'{}', '{}'", primary, secondary)
        };
        let script = format!(
            "Set-DnsClientServerAddress -InterfaceIndex {} -ServerAddresses ({}) -ErrorAction Stop",
            if_index, servers
        );
        let res = run_ps(&script);
        if !res.ok {
            return format!(
                "Could not set DNS on '{}': {}",
                adapter_name,
                first_err(&res)
            );
        }
        let v = run_ps(&format!(
            "(Get-DnsClientServerAddress -InterfaceIndex {} -AddressFamily IPv4 -ErrorAction Stop).ServerAddresses -join ', '",
            if_index
        ));
        let got = v.output.trim();
        format!(
            "Done! DNS on '{}' is now: {}",
            adapter_name,
            if got.is_empty() {
                "(none reported)"
            } else {
                got
            }
        )
    }

    fn dns_reset_core(tx: &Sender<TaskMessage>, if_index: u32, adapter_name: &str) -> String {
        let _ = tx.send(TaskMessage::Status(format!(
            "Resetting DNS to automatic (DHCP) on '{}'...",
            adapter_name
        )));
        let res = run_ps(&format!(
            "Set-DnsClientServerAddress -InterfaceIndex {} -ResetServerAddresses -ErrorAction Stop",
            if_index
        ));
        if !res.ok {
            return format!(
                "Could not reset DNS on '{}': {}",
                adapter_name,
                first_err(&res)
            );
        }
        format!(
            "Done! DNS on '{}' is back to automatic (DHCP).",
            adapter_name
        )
    }

    fn health_report_core(tx: &Sender<TaskMessage>) -> String {
        let _ = tx.send(TaskMessage::Status("Collecting PC health data...".into()));
        let res = run_ps(PS_HEALTH);
        let mut generated = String::new();
        let mut desktop = String::new();
        let mut os = String::new();
        let mut model = String::new();
        let mut cpu = String::new();
        let mut ram = String::new();
        let mut disks: Vec<String> = Vec::new();
        let mut uptime = String::new();
        let mut defender = String::new();
        let mut adapter = String::new();
        let mut dns = String::new();

        for line in res.output.lines() {
            if let Some((k, v)) = line.split_once('|') {
                match k {
                    "DATE" => generated = v.to_owned(),
                    "DESKTOP" => desktop = v.to_owned(),
                    "OS" => os = v.to_owned(),
                    "MODEL" => model = v.to_owned(),
                    "CPU" => cpu = v.to_owned(),
                    "RAM_GB" => ram = v.to_owned(),
                    "DISK" => disks.push(v.to_owned()),
                    "UPTIME" => uptime = v.to_owned(),
                    "DEFENDER" => defender = v.to_owned(),
                    "ADAPTER" => adapter = v.to_owned(),
                    "DNS" => dns = v.to_owned(),
                    _ => {}
                }
            }
        }

        if generated.is_empty() {
            return "Could not collect health data (PowerShell query failed).".to_owned();
        }

        let mut report = String::new();
        report.push_str("WinFixy - PC Health Report\n");
        report.push_str(&format!("Generated: {}\n", generated));
        report.push_str("====================================\n\n");
        report.push_str("SYSTEM\n");
        if !os.is_empty() {
            report.push_str(&format!("  OS:      {}\n", os));
        }
        if !model.is_empty() {
            report.push_str(&format!("  Model:   {}\n", model));
        }
        if !cpu.is_empty() {
            report.push_str(&format!("  CPU:     {}\n", cpu));
        }
        if !ram.is_empty() {
            report.push_str(&format!("  RAM:     {} GB\n", ram));
        }
        if !uptime.is_empty() {
            report.push_str(&format!("  Uptime:  {}\n", uptime));
        }
        if !disks.is_empty() {
            report.push_str("\nSTORAGE\n");
            for d in &disks {
                report.push_str(&format!("  {}\n", d));
            }
        }
        if !defender.is_empty() {
            report.push_str("\nDEFENDER\n");
            report.push_str(&format!("  {}\n", defender));
        }
        if !adapter.is_empty() {
            report.push_str("\nNETWORK\n");
            report.push_str(&format!("  Adapter: {}\n", adapter));
            if !dns.is_empty() {
                report.push_str(&format!("  DNS:     {}\n", dns));
            }
        }
        report.push_str("\n------------------------------------\n");
        report.push_str("Generated by WinFixy\n");

        let dir = if desktop.is_empty() {
            match std::env::var("USERPROFILE") {
                Ok(up) => PathBuf::from(up).join("Desktop"),
                Err(_) => {
                    return "Could not find the Desktop folder to save the report.".to_owned()
                }
            }
        } else {
            PathBuf::from(&desktop)
        };
        if !dir.exists() {
            return "Could not find the Desktop folder to save the report.".to_owned();
        }
        let stamp: String = generated
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let file = dir.join(format!("WinFixy_HealthReport_{}.txt", stamp));
        match fs::write(&file, &report) {
            Ok(_) => {
                let _ = tx.send(TaskMessage::SavedFile(file.to_string_lossy().to_string()));
                let _ = tx.send(TaskMessage::Report(report));
                format!(
                    "Done! Report saved to Desktop: {}",
                    file.file_name().unwrap_or_default().to_string_lossy()
                )
            }
            Err(e) => format!("Could not write the report file: {}", e),
        }
    }

    fn full_rescue_core(tx: &Sender<TaskMessage>) -> String {
        let mut parts: Vec<String> = Vec::new();
        parts.push(restore_point_core(tx));
        parts.push(wifi_core(tx));
        parts.push(junk_core(tx));
        parts.push(security_core(tx));
        parts.push(unstick_core(tx));
        let _ = tx.send(TaskMessage::Report(parts.join("\n")));
        "Full rescue complete — step summaries in the report above.".to_owned()
    }

    // -- Task wrappers: exactly one Done per button press ----------------------

    fn task_full(tx: Sender<TaskMessage>) {
        let s = full_rescue_core(&tx);
        let _ = tx.send(TaskMessage::Done(s));
    }

    fn task_restore_point(tx: Sender<TaskMessage>) {
        let s = restore_point_core(&tx);
        let _ = tx.send(TaskMessage::Done(s));
    }

    fn task_health_report(tx: Sender<TaskMessage>) {
        let s = health_report_core(&tx);
        let _ = tx.send(TaskMessage::Done(s));
    }

    fn task_dns_refresh(tx: Sender<TaskMessage>) {
        let list = list_adapters();
        let n = list.len();
        let _ = tx.send(TaskMessage::AdapterList(list));
        let summary = if n == 0 {
            "No network adapters found (or Get-NetAdapter unavailable).".to_owned()
        } else {
            format!("Adapter list refreshed ({} found).", n)
        };
        let _ = tx.send(TaskMessage::Done(summary));
    }

    fn task_dns_apply(
        tx: Sender<TaskMessage>,
        if_index: u32,
        adapter_name: &str,
        primary: &str,
        secondary: &str,
    ) {
        let s = dns_apply_core(&tx, if_index, adapter_name, primary, secondary);
        let _ = tx.send(TaskMessage::Done(s));
    }

    fn task_dns_reset(tx: Sender<TaskMessage>, if_index: u32, adapter_name: &str) {
        let s = dns_reset_core(&tx, if_index, adapter_name);
        let _ = tx.send(TaskMessage::Done(s));
    }

    // -- Rescue Tools tab UI ---------------------------------------------------

    impl PcRescueApp {
        pub(crate) fn show_rescue_tab(&mut self, ui: &mut egui::Ui) {
            ui.add_enabled_ui(!self.is_busy, |ui| {
                if crate::i18n::tile(
                    ui,
                    egui::vec2(ui.available_width().min(560.0), 100.0),
                    "Run Full 1-Click Rescue Sequence",
                    "Restore point + network + junk + security + shell",
                )
                .clicked()
                {
                    self.start_task(true, task_full);
                }

                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(crate::i18n::show("Create System Restore Point")).clicked() {
                        self.start_task(true, task_restore_point);
                    }
                    if ui.button(crate::i18n::show("Open System Restore")).clicked() {
                        // The built-in wizard that rolls Windows back to a restore point.
                        let _ = Command::new("rstrui.exe").spawn();
                    }
                    if ui.button(crate::i18n::show("Export PC Health Report (.txt)")).clicked() {
                        self.start_task(false, task_health_report);
                    }
                    if let Some(p) = self.rescue.last_report_path.clone() {
                        if ui.button(crate::i18n::show("Show in Explorer")).clicked() {
                            let _ = Command::new("explorer").args(["/select,", &p]).spawn();
                        }
                    }
                });

                ui.add_space(10.0);
                ui.separator();
                crate::i18n::heading(ui, "DNS Profiles");
                ui.add_space(4.0);

                let adapter_text = self
                    .rescue
                    .selected_adapter
                    .and_then(|i| self.rescue.adapters.get(i))
                    .map(|a| format!("{} ({})", a.name, a.status))
                    .unwrap_or_else(|| "— pick one after Refresh —".to_owned());
                let adapter_text = crate::i18n::show(&adapter_text);
                ui.horizontal(|ui| {
                    egui::ComboBox::from_label(crate::i18n::show("Target adapter:"))
                        .selected_text(adapter_text)
                        .width(320.0)
                        .show_ui(ui, |ui| {
                            for (i, ad) in self.rescue.adapters.iter().enumerate() {
                                ui.selectable_value(
                                    &mut self.rescue.selected_adapter,
                                    Some(i),
                                    format!("{} ({})", ad.name, ad.status),
                                );
                            }
                        });
                    if ui.button(crate::i18n::show("Refresh")).clicked() {
                        self.start_task(false, task_dns_refresh);
                    }
                });

                // Clone for display so Apply/Remove can mutate self in the loop.
                let profiles = self.rescue.dns_profiles.clone();
                let mut remove_idx: Option<usize> = None;
                let mut apply_idx: Option<usize> = None;
                if profiles.is_empty() {
                    crate::i18n::small(ui, "No saved profiles yet — add one below (e.g. Cloudflare: 1.1.1.1 / 1.0.0.1).");
                } else {
                    for (i, p) in profiles.iter().enumerate() {
                        let label = if p.secondary.is_empty() {
                            format!("{}  {}", p.name, p.primary)
                        } else {
                            format!("{}  {} / {}", p.name, p.primary, p.secondary)
                        };
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.rescue.selected_dns, Some(i), label);
                            if ui.button(crate::i18n::show("Apply")).clicked() {
                                apply_idx = Some(i);
                            }
                            if ui.button("✖").clicked() {
                                remove_idx = Some(i);
                            }
                        });
                    }
                }
                if let Some(i) = remove_idx {
                    if i < self.rescue.dns_profiles.len() {
                        self.rescue.dns_profiles.remove(i);
                        save_dns_profiles(&self.rescue.dns_profiles);
                        self.rescue.selected_dns = None;
                    }
                }
                if let Some(i) = apply_idx {
                    if let Some(p) = profiles.get(i) {
                        let Some(ad) = self
                            .rescue
                            .selected_adapter
                            .and_then(|i2| self.rescue.adapters.get(i2))
                            .cloned()
                        else {
                            self.status_text =
                                "Pick a target adapter first (Refresh → select).".into();
                            return;
                        };
                        let prim = p.primary.clone();
                        let sec = p.secondary.clone();
                        let name = ad.name.clone();
                        let idx = ad.if_index;
                        self.start_task(true, move |tx| {
                            task_dns_apply(tx, idx, &name, &prim, &sec);
                        });
                    }
                }

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    crate::i18n::label(ui, "Name:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rescue.dns_name_input)
                            .desired_width(140.0),
                    );
                    crate::i18n::label(ui, "Primary:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rescue.dns_primary_input)
                            .desired_width(150.0),
                    );
                    crate::i18n::label(ui, "Secondary:");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rescue.dns_secondary_input)
                            .desired_width(150.0),
                    );
                    if ui.button(crate::i18n::show("Save profile")).clicked() {
                        let name = self.rescue.dns_name_input.trim().to_owned();
                        let prim = self.rescue.dns_primary_input.trim().to_owned();
                        let sec = self.rescue.dns_secondary_input.trim().to_owned();
                        if name.is_empty()
                            || name.contains('\t')
                            || name.contains('\n')
                            || !is_valid_dns(&prim)
                            || (!sec.is_empty() && !is_valid_dns(&sec))
                        {
                            self.status_text = "Enter a profile name and a valid primary DNS (IPv4/IPv6); secondary optional.".into();
                        } else {
                            self.rescue.dns_profiles.push(DnsProfile {
                                name,
                                primary: prim,
                                secondary: sec,
                            });
                            save_dns_profiles(&self.rescue.dns_profiles);
                            self.rescue.dns_name_input.clear();
                            self.rescue.dns_primary_input.clear();
                            self.rescue.dns_secondary_input.clear();
                            self.rescue.selected_dns = Some(self.rescue.dns_profiles.len() - 1);
                            self.status_text = "Profile saved.".into();
                        }
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    if ui.button(crate::i18n::show("Apply selected profile")).clicked() {
                        match self
                            .rescue
                            .selected_dns
                            .and_then(|i| self.rescue.dns_profiles.get(i))
                            .cloned()
                        {
                            None => {
                                self.status_text = "Select a profile first.".into();
                            }
                            Some(p) => {
                                let Some(ad) = self
                                    .rescue
                                    .selected_adapter
                                    .and_then(|i2| self.rescue.adapters.get(i2))
                                    .cloned()
                                else {
                                    self.status_text =
                                        "Pick a target adapter first (Refresh → select).".into();
                                    return;
                                };
                                let prim = p.primary;
                                let sec = p.secondary;
                                let name = ad.name;
                                let idx = ad.if_index;
                                self.start_task(true, move |tx| {
                                    task_dns_apply(tx, idx, &name, &prim, &sec);
                                });
                            }
                        }
                    }
                    if ui.button(crate::i18n::show("Reset to Automatic (DHCP)")).clicked() {
                        let Some(ad) = self
                            .rescue
                            .selected_adapter
                            .and_then(|i2| self.rescue.adapters.get(i2))
                            .cloned()
                        else {
                            self.status_text =
                                "Pick a target adapter first (Refresh → select).".into();
                            return;
                        };
                        let name = ad.name;
                        let idx = ad.if_index;
                        self.start_task(true, move |tx| {
                            task_dns_reset(tx, idx, &name);
                        });
                    }
                });

                if !self.detail_report.is_empty() {
                    ui.add_space(8.0);
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        crate::i18n::label(ui, &self.detail_report);
                    });
                }
            });
        }
    }
}
