//! WinFixy — Donation support
//! ==========================
//!
//! WinFixy is free and open source (MIT). This module renders the Donate tab:
//! one button per supported currency, with QR codes shown beside pay-link
//! donations.
//!
//! HOW TO EDIT (developer) — everything lives in the `DONATIONS` table below:
//!
//! * `Kind::Url`     -> the button opens `value` in the browser (a payment
//!                      page such as the CTC nc-wallet link).
//! * `Kind::Address` -> the button copies the wallet `value` to the clipboard;
//!                      the address is also displayed so it can be verified
//!                      before sending.
//!
//! Replace every `-YOUR-...-HERE` placeholder with your real wallet
//! address. Buttons with an unfilled placeholder are shown disabled with a
//! reminder, so you can ship before all addresses are configured.
//!
//! Optional QR: save a PNG under `assets/` and point `qr` at it with
//! `include_bytes!` (see the CTC entry) — the image is rendered beside the
//! button automatically.

use crate::PcRescueApp;
use eframe::egui;
use std::process::Command;

pub enum Kind {
    /// `value` is a URL — open it in the browser.
    Url,
    /// `value` is a wallet address — copy it to the clipboard.
    Address,
}

pub struct DonationOption {
    pub currency: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    pub value: &'static str,
    pub note: &'static str,
    /// Optional QR code (PNG bytes) rendered beside the button.
    pub qr: Option<&'static [u8]>,
}

/// CTC donation QR code (encodes the pay link below).
const CTC_QR: &[u8] = include_bytes!("../assets/qr_ctc.png");

/// All donation options, in display order. Add or remove rows freely —
/// the Donate tab renders whatever is in this table.
pub const DONATIONS: &[DonationOption] = &[
    DonationOption {
        currency: "CTC",
        label: "Donate in CTC",
        kind: Kind::Url,
        value: "https://nc-wallet.com/pay/donatee",
        note: "CTC (Polygon)",
        qr: Some(CTC_QR),
    },
    DonationOption {
        currency: "BTC",
        label: "Donate in BTC",
        kind: Kind::Url,
        value: "https://nc-wallet.com/pay/anasqutaro6",
        note: "Bitcoin (BTC network)",
        qr: None,
    },
    DonationOption {
        currency: "ETH",
        label: "Donate in ETH",
        kind: Kind::Address,
        value: "0x204f7c93a45b92044bf32d340ada62dce05b8488",
        note: "Ethereum (ERC-20 network)",
        qr: None,
    },
    DonationOption {
        currency: "USDT",
        label: "Donate in USDT (TRC-20)",
        kind: Kind::Url,
        value: "https://nc-wallet.com/pay/anas68",
        note: "Tether on Tron (TRC-20 network — cheap transfers)",
        qr: None,
    },
];

/// True while a wallet address has not been replaced by the developer yet.
fn is_placeholder(value: &str) -> bool {
    value.contains("PASTE-YOUR-")
}

/// Opens a URL in the default browser without flashing a console window.
fn open_url(url: &str) {
    #[cfg(windows)]
    {
        use crate::apply_no_window;
        // `start` treats the first quoted argument as the window title,
        // hence the empty "" placeholder before the URL.
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
        apply_no_window(&mut cmd);
        let _ = cmd.spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("xdg-open").arg(url).spawn();
    }
}

impl PcRescueApp {
    pub fn show_donate_tab(&mut self, ui: &mut egui::Ui) {
        crate::i18n::heading(ui, "Support WinFixy");
        ui.add_space(4.0);
        crate::i18n::label(
            ui,
            "WinFixy is free and open source (MIT). If it rescued your PC, a donation of any \
             size keeps development going. Thank you!",
        );
        ui.add_space(10.0);

        // Build the QR texture lazily, once, from the first entry that ships one.
        if self.donate_qr.is_none() {
            if let Some(bytes) = DONATIONS.iter().find_map(|d| d.qr) {
                if let Ok(img) = image::load_from_memory(bytes) {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [w as usize, h as usize],
                        rgba.as_raw(),
                    );
                    self.donate_qr = Some(ui.ctx().load_texture(
                        "donate_qr",
                        color,
                        egui::TextureOptions::NEAREST,
                    ));
                }
            }
        }

        // Pay-link entries with a QR: button and QR side by side.
        for d in DONATIONS.iter().filter(|d| d.qr.is_some()) {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.with_layout(crate::i18n::main_layout(), |ui| {
                            self.donate_button(ui, d);
                            ui.add_space(4.0);
                            crate::i18n::small(ui, d.note);
                        });
                    });
                    if let Some(tex) = &self.donate_qr {
                        ui.with_layout(crate::i18n::end_layout(), |ui| {
                            ui.add(egui::Image::new((tex.id(), egui::vec2(190.0, 190.0))));
                        });
                    }
                });
                crate::i18n::small(ui, "Scan the QR code with your wallet app, or use the button.");
            });
            ui.add_space(8.0);
        }

        ui.separator();
        ui.add_space(4.0);
        crate::i18n::heading(ui, "Crypto addresses");
        ui.add_space(4.0);
        crate::i18n::small(
            ui,
            "Buttons copy the address to your clipboard. The address is shown too — verify it \
             before sending.",
        );
        ui.add_space(6.0);

        for d in DONATIONS.iter().filter(|d| d.qr.is_none()) {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match d.kind {
                    Kind::Address => {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.with_layout(crate::i18n::main_layout(), |ui| {
                                    self.donate_button(ui, d);
                                    ui.monospace(d.value);
                                    crate::i18n::small(ui, d.note);
                                });
                            });
                        });
                    }
                    Kind::Url => {
                        ui.horizontal(|ui| {
                            self.donate_button(ui, d);
                            crate::i18n::small(ui, d.note);
                        });
                    }
                }
            });
            ui.add_space(4.0);
        }
    }

    /// One button per currency: pay links open the browser, addresses are
    /// copied to the clipboard. Unconfigured placeholders render disabled.
    fn donate_button(&mut self, ui: &mut egui::Ui, d: &DonationOption) {
        if is_placeholder(d.value) {
            ui.add_enabled(
                false,
                egui::Button::new(egui::RichText::new(crate::i18n::show(d.label)).weak()),
            );

            crate::i18n::small(ui, "(developer: set your wallet address in src/donations.rs)");
            return;
        }
        if ui.button(crate::i18n::show(d.label)).clicked() {
            match d.kind {
                Kind::Url => {
                    open_url(d.value);
                    self.status_text = format!(
                        "Opening the {} donation page in your browser...",
                        d.currency
                    );
                }
                Kind::Address => {
                    ui.ctx().copy_text(d.value.to_owned());
                    self.status_text = format!("{} address copied to clipboard.", d.currency);
                }
            }
        }
    }
}
