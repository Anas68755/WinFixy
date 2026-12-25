//! Live terminal preview: every command WinFixy runs (and what it prints) is
//! mirrored into a bounded in-memory buffer that the side panel draws.
//! Purely informational — nothing here runs or changes anything.

use crate::{i18n, NEON_CYAN, NEON_MAGENTA, NEON_VIOLET, VOID_BG};
use eframe::egui;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The command line that is about to run.
    Cmd,
    /// A line of standard output.
    Out,
    /// A line of standard error.
    Err,
    /// WinFixy's own note (exit code, etc.).
    Info,
}

struct Line {
    kind: Kind,
    text: String,
}

const MAX_LINES: usize = 3000;
const MAX_LINE_CHARS: usize = 400;

static BUF: Mutex<Vec<Line>> = Mutex::new(Vec::new());
static REV: AtomicU64 = AtomicU64::new(0);

/// Adds one line (or several, split on newlines) to the terminal buffer.
pub fn push(kind: Kind, text: &str) {
    let Ok(mut buf) = BUF.lock() else { return };
    for raw in text.split('\n') {
        // Progress bars redraw with '\r'; show only the latest state.
        let shown = raw
            .rsplit('\r')
            .find(|s| !s.trim().is_empty())
            .unwrap_or("")
            .trim_end();
        if shown.is_empty() && kind != Kind::Cmd {
            continue;
        }
        let text: String = if shown.chars().count() > MAX_LINE_CHARS {
            let cut: String = shown.chars().take(MAX_LINE_CHARS).collect();
            format!("{cut}…")
        } else {
            shown.to_owned()
        };
        buf.push(Line { kind, text });
    }
    if buf.len() > MAX_LINES {
        let extra = buf.len() - MAX_LINES + 500;
        let n = extra.min(buf.len());
        buf.drain(..n);
    }
    REV.fetch_add(1, Ordering::Relaxed);
}

pub fn clear() {
    if let Ok(mut b) = BUF.lock() {
        b.clear();
    }
    REV.fetch_add(1, Ordering::Relaxed);
}

/// Plain-text copy of the whole buffer (for the "Copy" button).
pub fn as_text() -> String {
    BUF.lock()
        .map(|b| {
            b.iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn is_empty() -> bool {
    BUF.lock().map(|b| b.is_empty()).unwrap_or(true)
}

/// Draws the panel contents (call inside a `SidePanel`). Returns true when
/// the user pressed the close button.
pub fn show(ui: &mut egui::Ui, busy: bool) -> bool {
    let mut close = false;
    // Title bar, styled like a terminal window.
    ui.horizontal(|ui| {
        for c in [NEON_MAGENTA, egui::Color32::from_rgb(255, 200, 60), NEON_CYAN] {
            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().circle_filled(r.center(), 4.5, c);
        }
        ui.label(
            egui::RichText::new(i18n::show("Terminal preview"))
                .strong()
                .color(NEON_CYAN),
        );
        if busy {
            ui.spinner();
        }
    });
    ui.horizontal_wrapped(|ui| {
        if ui.small_button(i18n::show("Clear")).clicked() {
            clear();
        }
        if ui.small_button(i18n::show("Copy")).clicked() {
            ui.ctx().copy_text(as_text());
        }
        if ui.small_button(i18n::show("Close")).clicked() {
            close = true;
        }
    });
    ui.add_space(4.0);

    egui::Frame::none()
        .fill(VOID_BG)
        .stroke(egui::Stroke::new(1.0_f32, NEON_VIOLET))
        .rounding(6.0)
        .inner_margin(egui::Margin::same(8.0))
        .show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            if is_empty() {
                i18n::small(ui, "Waiting for a command. Run a fix to watch it here.");
                return;
            }
            let font = egui::FontId::monospace(12.0);
            let row_h = ui.fonts(|f| f.row_height(&font));
            let Ok(buf) = BUF.lock() else { return };
            // Command output is always left-to-right text, in either UI language.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show_rows(ui, row_h, buf.len(), |ui, range| {
                        for l in &buf[range] {
                            let color = match l.kind {
                                Kind::Cmd => NEON_CYAN,
                                Kind::Out => egui::Color32::from_rgb(210, 205, 235),
                                Kind::Err => NEON_MAGENTA,
                                Kind::Info => NEON_VIOLET,
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(l.text.as_str())
                                        .font(font.clone())
                                        .color(color),
                                )
                                .extend(),
                            );
                        }
                    });
            });
        });
    close
}

#[cfg(test)]
mod tests {
    use super::*;
    static T: Mutex<()> = Mutex::new(());

    #[test]
    fn push_splits_lines_and_keeps_latest_progress_frame() {
        let _g = T.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        push(Kind::Out, "one\n\ntwo");
        push(Kind::Out, "[  10% ]\r[  50% ]\r[ 100% ]");
        let t = as_text();
        assert!(t.ends_with("two\n[ 100% ]"), "{t}");
        assert!(!t.contains("10%"));
    }

    #[test]
    fn buffer_is_bounded() {
        let _g = T.lock().unwrap_or_else(|e| e.into_inner());
        clear();
        for i in 0..(MAX_LINES + 700) {
            push(Kind::Out, &format!("line {i}"));
        }
        let n = as_text().lines().count();
        assert!(n <= MAX_LINES, "{n}");
        assert!(as_text().contains(&format!("line {}", MAX_LINES + 699)));
    }
}
