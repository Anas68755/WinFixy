//! English / Arabic support.
//!
//! * The fix engines keep producing **English** text. It is translated right
//!   before it is drawn (`tr`), so nothing about how fixes run depends on the
//!   language, and English mode is byte-for-byte what it always was.
//! * Arabic needs two things egui does not do by itself: joining letters into
//!   their contextual forms (`ar-reshaper`) and ordering right-to-left text
//!   for a left-to-right renderer (`unicode-bidi`). `visual_line` does both.
//! * egui cannot wrap right-to-left text, so for Arabic the paragraph helpers
//!   (`label`, `small`, `heading`, `tile`, ...) measure and wrap the *logical*
//!   text themselves and draw each line right-aligned.
//! * The Arabic font is read from the Windows font folder at run time
//!   (Tahoma / Arial / Segoe UI), so nothing is bundled into the exe.
//!
//! Translation lookup: exact text first, then templates such as
//! `"Restarting adapter '{1}'..."` (the `{n}` parts are captured and carried
//! into the Arabic template; captured pieces are translated too).

use crate::i18n_ar::AR;
use eframe::egui::{self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use unicode_bidi::{BidiInfo, Level};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Ar,
}

static LANG: AtomicU8 = AtomicU8::new(0);
static CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == 1 {
        Lang::Ar
    } else {
        Lang::En
    }
}

pub fn is_rtl() -> bool {
    lang() == Lang::Ar
}

pub fn set_lang(l: Lang) {
    LANG.store(if l == Lang::Ar { 1 } else { 0 }, Ordering::Relaxed);
    if let Some(c) = CACHE.get() {
        if let Ok(mut c) = c.lock() {
            c.clear();
        }
    }
}

fn pref_file() -> std::path::PathBuf {
    crate::applog::log_dir()
        .parent()
        .map(|p| p.join("language.txt"))
        .unwrap_or_else(|| std::path::PathBuf::from("language.txt"))
}

/// Loads the saved choice. English is always the default: without a saved
/// preference (first run) the app starts in English.
pub fn load_saved() {
    if let Ok(s) = std::fs::read_to_string(pref_file()) {
        set_lang(if s.trim() == "ar" { Lang::Ar } else { Lang::En });
    }
}

/// A language change asked for in the middle of a frame (0 = none, 1 = English,
/// 2 = Arabic). The layout of a frame is built for ONE language; switching half
/// way through made some widgets pick the wrong layout (egui's Grid even
/// panics in a right-to-left layout), so the change waits for the next frame.
static REQUESTED: AtomicU8 = AtomicU8::new(0);

/// Asks for a language switch and remembers it as the saved preference.
pub fn request_lang(l: Lang) {
    REQUESTED.store(if l == Lang::Ar { 2 } else { 1 }, Ordering::SeqCst);
    // Tests must not overwrite a developer's real saved preference.
    #[cfg(not(test))]
    {
        let _ = std::fs::create_dir_all(crate::applog::log_dir());
        let _ = std::fs::write(pref_file(), if l == Lang::Ar { "ar" } else { "en" });
    }
}

/// Call once at the start of every frame. Returns true if the language changed.
pub fn apply_requested() -> bool {
    match REQUESTED.swap(0, Ordering::SeqCst) {
        1 => {
            set_lang(Lang::En);
            true
        }
        2 => {
            set_lang(Lang::Ar);
            true
        }
        _ => false,
    }
}

// --------------------------------------------------------------------------
// Dictionary
// --------------------------------------------------------------------------

struct Template {
    lits: Vec<&'static str>,
    ar: &'static str,
    weight: usize,
}

struct Dict {
    exact: HashMap<&'static str, &'static str>,
    templates: Vec<Template>,
}

/// Finds the next `{digit}` placeholder: returns (start, end) byte offsets.
fn find_placeholder(s: &str) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 2 < b.len() {
        if b[i] == b'{' && b[i + 1].is_ascii_digit() && b[i + 2] == b'}' {
            return Some((i, i + 3));
        }
        i += 1;
    }
    None
}

fn parse_key(key: &'static str) -> Option<Vec<&'static str>> {
    let mut lits = Vec::new();
    let mut rest = key;
    let mut found = false;
    while let Some((a, b)) = find_placeholder(rest) {
        lits.push(&rest[..a]);
        rest = &rest[b..];
        found = true;
    }
    lits.push(rest);
    found.then_some(lits)
}

fn dict() -> &'static Dict {
    static D: OnceLock<Dict> = OnceLock::new();
    D.get_or_init(|| {
        let mut exact = HashMap::new();
        let mut templates = Vec::new();
        for (en, ar) in AR {
            match parse_key(en) {
                Some(lits) => {
                    let weight = lits.iter().map(|l| l.len()).sum();
                    templates.push(Template {
                        lits,
                        ar,
                        weight,
                    });
                }
                None => {
                    exact.insert(*en, *ar);
                }
            }
        }
        templates.sort_by(|a, b| b.weight.cmp(&a.weight));
        Dict { exact, templates }
    })
}

fn match_template<'a>(lits: &[&str], text: &'a str) -> Option<Vec<&'a str>> {
    let first = lits[0];
    if !text.starts_with(first) {
        return None;
    }
    let mut pos = first.len();
    let mut caps = Vec::new();
    for lit in &lits[1..lits.len() - 1] {
        if lit.is_empty() {
            return None; // adjacent placeholders are ambiguous
        }
        let idx = text[pos..].find(lit)?;
        caps.push(&text[pos..pos + idx]);
        pos += idx + lit.len();
    }
    let last = lits[lits.len() - 1];
    if text.len() < pos + last.len() || !text.ends_with(last) {
        return None;
    }
    caps.push(&text[pos..text.len() - last.len()]);
    Some(caps)
}

/// A captured piece may differ from a dictionary key only by a trailing "...".
fn translate_capture(c: &str, depth: u8) -> String {
    let out = translate_line(c, depth);
    if out != c {
        return out;
    }
    if let Some(base) = c.strip_suffix("...") {
        let o = translate_line(base, depth);
        if o != base {
            return o;
        }
    } else {
        let o = translate_line(&format!("{c}..."), depth);
        if o != format!("{c}...") {
            return o.strip_suffix("...").unwrap_or(&o).to_owned();
        }
    }
    out
}

fn translate_line(line: &str, depth: u8) -> String {
    if line.trim().is_empty() {
        return line.to_owned();
    }
    let d = dict();
    if let Some(ar) = d.exact.get(line) {
        return (*ar).to_owned();
    }
    if depth < 3 {
        for t in &d.templates {
            if let Some(caps) = match_template(&t.lits, line) {
                let mut out = t.ar.to_owned();
                for (i, c) in caps.iter().enumerate() {
                    out = out.replace(&format!("{{{}}}", i + 1), &translate_capture(c, depth + 1));
                }
                return out;
            }
        }
    }
    line.to_owned()
}

/// Translates English UI / report text into the current language (logical
/// order, not yet shaped). Unknown text is returned unchanged.
pub fn tr(text: &str) -> String {
    if lang() == Lang::En || text.is_empty() {
        return text.to_owned();
    }
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(c) = cache.lock() {
        if let Some(hit) = c.get(text) {
            return hit.clone();
        }
    }
    let out = if let Some(ar) = dict().exact.get(text) {
        (*ar).to_owned()
    } else {
        text.split('\n')
            .map(|l| translate_line(l, 0))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if let Ok(mut c) = cache.lock() {
        if c.len() > 3000 {
            c.clear();
        }
        c.insert(text.to_owned(), out.clone());
    }
    out
}

// --------------------------------------------------------------------------
// Shaping + bidi
// --------------------------------------------------------------------------

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
    })
}

fn mirror(c: char) -> char {
    match c {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        other => other,
    }
}

/// Converts one *logical* line into what a left-to-right renderer must draw:
/// letters joined into contextual forms, then runs reordered visually.
/// Lines without Arabic are returned untouched.
pub fn visual_line(logical: &str) -> String {
    if !has_arabic(logical) {
        return logical.to_owned();
    }
    let shaped = ar_reshaper::reshape_line(logical);
    let info = BidiInfo::new(&shaped, Some(Level::rtl()));
    let mut out = String::with_capacity(shaped.len());
    for para in &info.paragraphs {
        let (levels, runs) = info.visual_runs(para, para.range.clone());
        for run in runs {
            let slice = &shaped[run.clone()];
            if levels[run.start].is_rtl() {
                out.extend(slice.chars().rev().map(mirror));
            } else {
                out.push_str(slice);
            }
        }
    }
    out
}

/// `visual_line` for every line of `logical`.
pub fn visual(logical: &str) -> String {
    logical
        .split('\n')
        .map(visual_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Translated + shaped text for single-line widgets (buttons, headings, tabs).
/// In English mode this is the text itself.
pub fn show(text: &str) -> String {
    if lang() == Lang::En {
        return text.to_owned();
    }
    visual(&tr(text))
}

/// Greedy word wrap of logical text; `measure` returns the pixel width of an
/// already-shaped line.
pub fn wrap_logical(measure: &dyn Fn(&str) -> f32, logical: &str, max_w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in logical.split('\n') {
        let mut cur = String::new();
        for word in para.split(' ') {
            if cur.is_empty() {
                cur = word.to_owned();
                continue;
            }
            let cand = format!("{} {}", cur, word);
            if measure(&visual_line(&cand)) <= max_w {
                cur = cand;
            } else {
                out.push(std::mem::take(&mut cur));
                cur = word.to_owned();
            }
        }
        out.push(cur);
    }
    out
}

// --------------------------------------------------------------------------
// Arabic font (from the Windows font folder)
// --------------------------------------------------------------------------

fn load_arabic_font() -> Option<Vec<u8>> {
    let win = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let dir = std::path::Path::new(&win).join("Fonts");
    let mut candidates: Vec<std::path::PathBuf> = ["tahoma.ttf", "arial.ttf", "segoeui.ttf"]
        .iter()
        .map(|f| dir.join(f))
        .collect();
    // Development fallback on non-Windows machines.
    candidates.push("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".into());
    candidates.into_iter().find_map(|p| std::fs::read(p).ok())
}

/// Adds an Arabic-capable fallback font. Done once at start-up (also in
/// English mode, so the language button's own label can be drawn).
pub fn install_fonts(ctx: &egui::Context) {
    let Some(bytes) = load_arabic_font() else {
        return;
    };
    let mut fonts = FontDefinitions::default();
    fonts
        .font_data
        .insert("arabic_fallback".to_owned(), FontData::from_owned(bytes));
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push("arabic_fallback".to_owned());
        }
    }
    ctx.set_fonts(fonts);
}

// --------------------------------------------------------------------------
// Widgets
// --------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Body,
    Small,
    Heading,
    Mono,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Tone {
    Normal,
    Strong,
    Weak,
    Color(Color32),
}

impl Kind {
    fn style(self) -> TextStyle {
        match self {
            Kind::Body => TextStyle::Body,
            Kind::Small => TextStyle::Small,
            Kind::Heading => TextStyle::Heading,
            Kind::Mono => TextStyle::Monospace,
        }
    }
}

fn tone_color(ui: &egui::Ui, tone: Tone) -> Color32 {
    match tone {
        Tone::Normal => ui.visuals().text_color(),
        Tone::Strong => ui.visuals().strong_text_color(),
        Tone::Weak => ui.visuals().weak_text_color(),
        Tone::Color(c) => c,
    }
}

fn measure_fn<'a>(ui: &'a egui::Ui, font: &'a FontId) -> impl Fn(&str) -> f32 + 'a {
    move |s: &str| ui.fonts(|f| f.layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE).size().x)
}

/// A block of text. English: a normal egui label. Arabic: translated, wrapped
/// by us and drawn right-aligned across the available width.
pub fn text(ui: &mut egui::Ui, s: &str, kind: Kind, tone: Tone) {
    if !is_rtl() {
        let mut rt = egui::RichText::new(s).text_style(kind.style());
        match tone {
            Tone::Normal => {}
            Tone::Strong => rt = rt.strong(),
            Tone::Weak => rt = rt.weak(),
            Tone::Color(c) => rt = rt.color(c),
        }
        ui.label(rt);
        return;
    }
    let logical = tr(s);
    let font = kind.style().resolve(ui.style());
    let color = tone_color(ui, tone);
    let width = ui.available_width().clamp(40.0, 4000.0);
    let inline = ui.layout().is_horizontal();
    let lines = wrap_logical(&measure_fn(ui, &font), &logical, width);
    let galleys: Vec<_> = lines
        .iter()
        .map(|l| ui.painter().layout_no_wrap(visual_line(l), font.clone(), color))
        .collect();
    let height: f32 = galleys.iter().map(|g| g.size().y).sum::<f32>().max(1.0);
    // Inside a row the text only takes the room it needs, so the widgets after
    // it stay on screen; in a column it spans the width and is right-aligned.
    let block_w = if inline {
        galleys.iter().map(|g| g.size().x).fold(1.0_f32, f32::max)
    } else {
        width
    };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(block_w, height), egui::Sense::hover());
    let mut y = rect.top();
    for g in galleys {
        let x = rect.right() - g.size().x;
        let h = g.size().y;
        ui.painter().galley(egui::pos2(x, y), g, color);
        y += h;
    }
}

/// Layout for a whole page: in Arabic everything is anchored to the right
/// edge. egui then also builds every `horizontal` row right-to-left, so the
/// layout mirrors (first item rightmost) instead of only the text.
pub fn main_layout() -> egui::Layout {
    egui::Layout::top_down(if is_rtl() { egui::Align::Max } else { egui::Align::Min })
}

/// Layout that pushes its items to the far END of a row (right in English,
/// left in Arabic) — for things like the language switcher.
pub fn end_layout() -> egui::Layout {
    if is_rtl() {
        egui::Layout::left_to_right(egui::Align::Center)
    } else {
        egui::Layout::right_to_left(egui::Align::Center)
    }
}

/// Checkbox whose box sits on the right in Arabic (text on its left).
pub fn checkbox(ui: &mut egui::Ui, value: &mut bool, text: &str) -> egui::Response {
    if !is_rtl() {
        return ui.checkbox(value, text);
    }
    ui.horizontal(|ui| {
        let boxed = ui.add(egui::Checkbox::new(value, ""));
        let label = ui.add(
            egui::Label::new(show(text))
                .wrap_mode(egui::TextWrapMode::Extend)
                .sense(egui::Sense::click()),
        );
        let mut label = label;
        if label.clicked() {
            *value = !*value;
            label.mark_changed();
        }
        boxed | label
    })
    .inner
}

/// Collapsing section. egui's own header cannot be mirrored, so in Arabic a
/// plain button with the arrow on the right is used.
pub fn collapsing(
    ui: &mut egui::Ui,
    salt: &str,
    title: &str,
    color: Color32,
    default_open: bool,
    body: impl FnOnce(&mut egui::Ui),
) {
    if !is_rtl() {
        egui::CollapsingHeader::new(egui::RichText::new(title).strong().color(color))
            .default_open(default_open)
            .show(ui, body);
        return;
    }
    let id = ui.make_persistent_id(salt);
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(default_open);
    let arrow = if open { "▾" } else { "◂" };
    let text = egui::RichText::new(format!("{} {}", show(title), arrow)).strong().color(color);
    let header = egui::Button::new(text)
        .frame(false)
        .wrap_mode(egui::TextWrapMode::Extend);
    if ui.add(header).clicked() {
        open = !open;
    }
    ui.data_mut(|d| d.insert_temp(id, open));
    if open {
        body(ui);
    }
}

pub fn label(ui: &mut egui::Ui, s: &str) {
    text(ui, s, Kind::Body, Tone::Normal);
}
pub fn small(ui: &mut egui::Ui, s: &str) {
    text(ui, s, Kind::Small, Tone::Normal);
}
pub fn heading(ui: &mut egui::Ui, s: &str) {
    text(ui, s, Kind::Heading, Tone::Normal);
}
pub fn colored(ui: &mut egui::Ui, s: &str, kind: Kind, color: Color32) {
    text(ui, s, kind, Tone::Color(color));
}
pub fn strong(ui: &mut egui::Ui, s: &str, color: Color32) {
    // egui's "strong" only changes the colour, so a given colour wins.
    text(ui, s, Kind::Body, Tone::Color(color));
}

/// A large rectangular button with a title and a description. English uses a
/// normal egui button (unchanged look); Arabic paints right-aligned wrapped text.
pub fn tile(ui: &mut egui::Ui, size: egui::Vec2, title: &str, desc: &str) -> egui::Response {
    if !is_rtl() {
        return ui.add_sized(size, egui::Button::new(format!("{}\n\n{}", title, desc)));
    }
    let font = TextStyle::Button.resolve(ui.style());
    let pad = ui.spacing().button_padding;
    let inner_w = (size.x - 2.0 * pad.x).max(40.0);
    let (title_lines, desc_lines) = {
        let measure = measure_fn(ui, &font);
        (
            wrap_logical(&measure, &tr(title), inner_w),
            wrap_logical(&measure, &tr(desc), inner_w),
        )
    };
    let row_h = ui.fonts(|f| f.row_height(&font));
    let rows = title_lines.len() + desc_lines.len() + 1;
    let need_h = rows as f32 * row_h + 2.0 * pad.y;
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(size.x, size.y.max(need_h)), egui::Sense::click());
    let vis = ui.style().interact(&resp).clone();
    ui.painter().rect(
        rect.expand(vis.expansion),
        vis.rounding,
        vis.weak_bg_fill,
        vis.bg_stroke,
    );
    let mut y = rect.center().y - rows as f32 * row_h / 2.0;
    let right = rect.right() - pad.x;
    let color = vis.text_color();
    let draw = |lines: &[String], y: &mut f32| {
        for l in lines {
            ui.painter().text(
                egui::pos2(right, *y),
                Align2::RIGHT_TOP,
                visual_line(l),
                font.clone(),
                color,
            );
            *y += row_h;
        }
    };
    draw(&title_lines, &mut y);
    y += row_h;
    draw(&desc_lines, &mut y);
    let enabled = ui.is_enabled();
    let name = tr(title);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, name.clone()));
    resp
}

/// Tests share the global language, so they take this lock.
#[cfg(test)]
pub fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_capture_and_translate_pieces() {
        let _g = test_lock();
        set_lang(Lang::Ar);
        let t = tr("Restarting adapter 'Wi-Fi' (brief disconnect)...");
        assert!(t.contains("Wi-Fi") && t.contains("جارٍ"), "{t}");
        // Captures are translated when they are known phrases.
        let t = tr("[2/11] Finding network adapter...");
        assert!(t.starts_with("[2/11]") && t.contains("محوّل"), "{t}");
        // Multi-line text translates line by line.
        let t = tr("✔ DNS cache flushed.\n⚠ Could not flush DNS: boom");
        assert_eq!(t.lines().count(), 2);
        assert!(t.contains("boom"));
        // Unknown text passes through.
        assert_eq!(tr("some unknown text"), "some unknown text");
        set_lang(Lang::En);
        assert_eq!(tr("Fixes"), "Fixes");
    }

    #[test]
    fn arabic_is_joined_and_ordered_for_ltr_rendering() {
        // "سلام" must come out as presentation forms (initial, medial, medial/final...).
        let v = visual_line("سلام");
        assert!(v.chars().all(|c| (c as u32) >= 0xFB50), "not shaped: {v:?}");
        assert_eq!(v.chars().count(), 3); // lam+alef form one ligature
        // Pure English is untouched.
        assert_eq!(visual_line("ping 1.1.1.1"), "ping 1.1.1.1");
        // Latin/number runs stay left-to-right inside Arabic text.
        let mixed = visual_line("اختبار ping 1.1.1.1 الآن");
        assert!(mixed.contains("ping 1.1.1.1"), "{mixed:?}");
        // Brackets are mirrored in right-to-left runs.
        let b = visual_line("نص (تجربة)");
        assert!(b.contains(')') && b.contains('('));
    }

    #[test]
    fn wrapping_keeps_logical_order_per_line() {
        let measure = |s: &str| s.chars().count() as f32 * 10.0;
        let lines = wrap_logical(&measure, "alpha beta gamma delta", 100.0);
        assert_eq!(lines, vec!["alpha beta", "gamma", "delta"]);
        let lines = wrap_logical(&measure, "one\n\ntwo", 500.0);
        assert_eq!(lines, vec!["one", "", "two"]);
    }

    #[test]
    fn dictionary_keys_are_unique_and_templates_parse() {
        let mut seen = std::collections::HashSet::new();
        for (en, ar) in AR {
            assert!(seen.insert(*en), "duplicate key: {en}");
            assert!(!ar.is_empty(), "empty translation for {en}");
            // Every placeholder used by the translation must exist in the key.
            let mut rest = *ar;
            while let Some((a, b)) = find_placeholder(rest) {
                assert!(en.contains(&rest[a..b]), "placeholder {} missing in key {en}", &rest[a..b]);
                rest = &rest[b..];
            }
        }
    }
}
