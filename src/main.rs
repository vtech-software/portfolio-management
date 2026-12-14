// Hide the extra console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod config;
mod finance_link;
mod headless;
mod import;

use api::{CryptoRow, StockError, StockRow};
use config::{Config, Holding};
use eframe::egui;
use egui::Color32;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const APP_NAME: &str = "Portfolio Management";
/// Change this to your own name: it's shown in the app's copyright notice.
const COPYRIGHT_OWNER: &str = "V-tech Software LLC";
const COPYRIGHT_YEAR: &str = "2026";

const GREEN: Color32 = Color32::from_rgb(46, 160, 67);
const RED: Color32 = Color32::from_rgb(215, 58, 73);
/// Alpha Vantage free keys allow 5 requests/minute, so wait between symbols.
const STOCK_DELAY_SECS: u64 = 13;
/// Auto-refresh choices in minutes (0 = off).
const REFRESH_CHOICES: &[u32] = &[0, 1, 5, 15, 30, 60, 120, 240];
const AV_DAILY_LIMIT: u32 = 25;
const ZOOM_MIN: f32 = 0.6;
const ZOOM_MAX: f32 = 2.5;
const ZOOM_STEP: f32 = 0.1;
const CG_MONTHLY_LIMIT: u32 = 10_000;

/// Messages sent from the background download threads to the window.
enum Msg {
    StockStatus(String),
    StockRow(StockRow),
    /// Final status, and whether the API limit was hit.
    StockDone(String, bool),
    CryptoDone(Result<(Vec<CryptoRow>, Vec<String>), String>),
    /// Result of "Send snapshot to workbook", and whether to close the app now.
    LinkSent(Result<String, String>, bool),
    /// Result of "Check link".
    LinkChecked(Result<String, String>),
}

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Stocks,
    Crypto,
    Settings,
}

struct App {
    cfg: Config,
    tab: Tab,
    new_stock: String,
    new_crypto: String,
    stock_rows: Vec<StockRow>,
    crypto_rows: Vec<CryptoRow>,
    stock_status: String,
    crypto_status: String,
    settings_status: String,
    stock_busy: bool,
    crypto_busy: bool,
    last_stock_fetch: Option<Instant>,
    last_crypto_fetch: Option<Instant>,
    stock_auto_paused: bool,
    log: Vec<String>,
    show_log: bool,
    zoom_applied: bool,
    /// V-tech Software logo for the About box (loaded the first time Settings is shown).
    logo: Option<egui::TextureHandle>,
    /// Window size (in points) seen on the previous frame.
    last_inner: Option<egui::Vec2>,
    size_changed_at: Option<Instant>,
    /// Text being typed into the Shares / Cost Basis cells.
    edit_buf: HashMap<String, String>,
    seen_stock: String,
    seen_crypto: String,
    seen_settings: String,
    /// Personal Finance workbook link: busy sending/checking, and the latest result.
    link_busy: bool,
    link_status: String,
    seen_link: String,
    /// Set after a successful send when the app should close (workbook opened in GridCraft).
    close_requested: bool,
    /// When stock / crypto prices were last fetched (spreadsheet date number).
    stock_fetched_at: Option<f64>,
    crypto_fetched_at: Option<f64>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

fn main() -> eframe::Result<()> {
    // "--update": fetch prices, write the status snapshot and exit, with no window (for Jarvis).
    if headless::wants_headless() {
        std::process::exit(headless::run());
    }
    // Reopen at the last window size the user left it at.
    let saved = Config::load();
    let size = if saved.window_w >= 300.0 && saved.window_h >= 200.0 {
        [saved.window_w, saved.window_h]
    } else {
        [1150.0, 680.0]
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(size)
            .with_min_inner_size([420.0, 300.0])
            .with_title(APP_NAME)
            .with_icon(app_icon()),
        ..Default::default()
    };
    eframe::run_native(APP_NAME, options, Box::new(|_cc| Ok(Box::new(App::new()))))
}

impl App {
    fn new() -> Self {
        let (tx, rx) = channel();
        let cfg = Config::load();
        // First run: open Settings so the user can paste their API key.
        let tab = if cfg.alpha_vantage_key.trim().is_empty() {
            Tab::Settings
        } else {
            Tab::Stocks
        };
        Self {
            cfg,
            tab,
            new_stock: String::new(),
            new_crypto: String::new(),
            stock_rows: Vec::new(),
            crypto_rows: Vec::new(),
            stock_status: String::new(),
            crypto_status: String::new(),
            settings_status: String::new(),
            stock_busy: false,
            crypto_busy: false,
            last_stock_fetch: None,
            last_crypto_fetch: None,
            stock_auto_paused: false,
            log: vec![format!(
                "{}  Portfolio Management started",
                chrono::Local::now().format("%H:%M:%S")
            )],
            show_log: false,
            zoom_applied: false,
            logo: None,
            last_inner: None,
            size_changed_at: None,
            edit_buf: HashMap::new(),
            seen_stock: String::new(),
            seen_crypto: String::new(),
            seen_settings: String::new(),
            link_busy: false,
            link_status: String::new(),
            seen_link: String::new(),
            close_requested: false,
            stock_fetched_at: None,
            crypto_fetched_at: None,
            tx,
            rx,
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.cfg.save() {
            self.settings_status = format!("Could not save settings: {e}");
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::StockStatus(s) => self.stock_status = s,
                Msg::StockRow(r) => {
                    if let Some(e) = &r.error {
                        self.push_log(format!("Stocks: {} failed ({e})", r.symbol));
                    } else {
                        self.stock_fetched_at = Some(finance_link::now_serial());
                    }
                    // Replace the old row for this symbol so the table doesn't blank out.
                    match self.stock_rows.iter_mut().find(|x| x.symbol == r.symbol) {
                        Some(old) => *old = r,
                        None => self.stock_rows.push(r),
                    }
                }
                Msg::StockDone(s, limit_hit) => {
                    self.stock_status = s;
                    self.stock_busy = false;
                    if limit_hit && self.cfg.stock_refresh_mins > 0 {
                        self.stock_auto_paused = true;
                        self.stock_status.push_str(
                            " Auto-refresh is paused. It resumes when you click Fetch stock data.",
                        );
                    }
                }
                Msg::CryptoDone(Ok((rows, missing))) => {
                    self.crypto_status = if missing.is_empty() {
                        format!("Done. {} coins updated.", rows.len())
                    } else {
                        format!(
                            "Done. {} coins updated. Not found: {}",
                            rows.len(),
                            missing.join(", ")
                        )
                    };
                    self.crypto_rows = rows;
                    self.crypto_busy = false;
                    self.crypto_fetched_at = Some(finance_link::now_serial());
                }
                Msg::CryptoDone(Err(e)) => {
                    self.crypto_status = format!("Error: {e}");
                    self.crypto_busy = false;
                }
                Msg::LinkSent(r, close) => {
                    self.link_busy = false;
                    self.link_status = match r {
                        Ok(s) => s,
                        Err(e) => format!("Error: {e}"),
                    };
                    if close {
                        self.close_requested = true;
                    }
                }
                Msg::LinkChecked(r) => {
                    self.link_busy = false;
                    self.link_status = match r {
                        Ok(s) => s,
                        Err(e) => format!("Error: {e}"),
                    };
                }
            }
        }
    }

    // ------------------------------------------------------------ fetching

    // ------------------------------------------------------------ text size

    /// Apply the saved size on the first frame; afterwards save any change
    /// (from the A-/A+ buttons or the Ctrl +/-/0 keyboard shortcuts).
    fn sync_zoom(&mut self, ctx: &egui::Context) {
        let inner = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size()));
        if !self.zoom_applied {
            self.zoom_applied = true;
            let z = if self.cfg.zoom > 0.0 {
                self.cfg.zoom
            } else {
                1.0
            };
            ctx.set_zoom_factor(z.clamp(ZOOM_MIN, ZOOM_MAX));
            self.last_inner = inner;
            return;
        }
        let z = ctx.zoom_factor();
        let old = if self.cfg.zoom > 0.0 {
            self.cfg.zoom
        } else {
            1.0
        };
        if (z - old).abs() > 0.001 {
            self.resize_for_zoom(ctx, old, z);
            self.cfg.zoom = z;
            self.size_changed_at = None;
            self.save();
        }
        self.last_inner = inner;
        self.remember_window_size(ctx);
    }

    /// Grow or shrink the window in step with the text size so nothing ends up off screen.
    fn resize_for_zoom(&mut self, ctx: &egui::Context, old: f32, new: f32) {
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let Some(prev) = self.last_inner else { return };
        if maximized || fullscreen {
            return;
        }
        // Window sizes are measured in "points", which grow with the zoom. Asking for the
        // same number of points as before at the new zoom scales the real window by new/old.
        let mut target = prev;
        if let Some(mon) = ctx.input(|i| i.viewport().monitor_size) {
            // Keep it on screen (conservative whether the monitor size was measured
            // before or after the zoom change).
            let limit = mon * (old / new).min(1.0) * 0.92;
            target = target.min(limit);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
    }

    /// Save the window size about a second after the user stops resizing it.
    fn remember_window_size(&mut self, ctx: &egui::Context) {
        let Some(inner) = self.last_inner else { return };
        if ctx.input(|i| {
            i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
        }) {
            return;
        }
        let logical = inner * ctx.zoom_factor();
        let saved = egui::vec2(self.cfg.window_w, self.cfg.window_h);
        if (logical - saved).length() < 3.0 {
            self.size_changed_at = None;
            return;
        }
        match self.size_changed_at {
            None => self.size_changed_at = Some(Instant::now()),
            Some(t) if t.elapsed() > Duration::from_millis(1200) => {
                self.cfg.window_w = logical.x.round();
                self.cfg.window_h = logical.y.round();
                self.size_changed_at = None;
                self.save();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ activity log

    fn push_log(&mut self, msg: impl Into<String>) {
        let line = format!(
            "{}  {}",
            chrono::Local::now().format("%H:%M:%S"),
            msg.into()
        );
        self.log.push(line);
        if self.log.len() > 500 {
            self.log.remove(0);
        }
    }

    /// Copy any new status message from the tabs into the activity log.
    fn track_status(&mut self) {
        if self.stock_status != self.seen_stock {
            self.seen_stock = self.stock_status.clone();
            if !self.seen_stock.is_empty() {
                let m = format!("Stocks: {}", self.seen_stock);
                self.push_log(m);
            }
        }
        if self.crypto_status != self.seen_crypto {
            self.seen_crypto = self.crypto_status.clone();
            if !self.seen_crypto.is_empty() {
                let m = format!("Crypto: {}", self.seen_crypto);
                self.push_log(m);
            }
        }
        if self.settings_status != self.seen_settings {
            self.seen_settings = self.settings_status.clone();
            if !self.seen_settings.is_empty() {
                let m = format!("Settings: {}", self.seen_settings);
                self.push_log(m);
            }
        }
        if self.link_status != self.seen_link {
            self.seen_link = self.link_status.clone();
            if !self.seen_link.is_empty() {
                let m = format!("Workbook: {}", self.seen_link);
                self.push_log(m);
            }
        }
    }

    // ------------------------------------------------------------ Personal Finance workbook

    fn link_target(&self) -> finance_link::Target {
        finance_link::Target::new(
            &self.cfg.gridcraft_cli,
            &self.cfg.finance_workbook,
            &self.cfg.finance_password,
            self.cfg.gridcraft_port,
        )
    }

    /// Holdings with a price and a quantity, ready for the workbook.
    /// Also returns the symbols that were skipped because they have no price yet.
    fn build_snapshot(&self) -> (finance_link::Snapshot, Vec<String>) {
        let taken = finance_link::now_serial();
        let mut rows = Vec::new();
        let mut skipped = Vec::new();
        for sym in &self.cfg.stocks {
            let h = self
                .cfg
                .stock_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            if h.shares <= 0.0 {
                continue; // on the watchlist only, not a holding
            }
            let row = self
                .stock_rows
                .iter()
                .find(|r| &r.symbol == sym && r.error.is_none());
            match row.and_then(|r| r.price_num.map(|p| (r, p))) {
                Some((r, price)) => {
                    let day_pct = r.change_num.and_then(|c| {
                        let prev = price - c;
                        (prev > 0.0).then(|| c / prev)
                    });
                    rows.push(finance_link::SnapRow {
                        kind: "Stock",
                        symbol: sym.clone(),
                        name: String::new(),
                        qty: h.shares,
                        cost: h.cost_basis,
                        price,
                        day_pct,
                        as_of: self.stock_fetched_at.unwrap_or(taken),
                    });
                }
                None => skipped.push(sym.clone()),
            }
        }
        for sym in &self.cfg.crypto {
            let h = self
                .cfg
                .crypto_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            if h.shares <= 0.0 {
                continue;
            }
            let row = self
                .crypto_rows
                .iter()
                .find(|r| r.symbol.eq_ignore_ascii_case(sym));
            match row.and_then(|r| r.price.map(|p| (r, p))) {
                Some((r, price)) => rows.push(finance_link::SnapRow {
                    kind: "Crypto",
                    symbol: sym.clone(),
                    name: r.name.clone(),
                    qty: h.shares,
                    cost: h.cost_basis,
                    price,
                    day_pct: r.change_24h_pct.map(|p| p / 100.0),
                    as_of: self.crypto_fetched_at.unwrap_or(taken),
                }),
                None => skipped.push(sym.clone()),
            }
        }
        (finance_link::Snapshot { taken, rows }, skipped)
    }

    fn start_send(&mut self, ctx: egui::Context) {
        let (snap, skipped) = self.build_snapshot();
        if snap.rows.is_empty() {
            self.link_status = "Nothing to send yet: fetch prices and enter Shares/Quantity for \
                                at least one holding."
                .into();
            return;
        }
        let target = self.link_target();
        let name = target.file_name();
        // Is the workbook open in a GridCraft window we can reach? (Instant when it isn't.)
        let mode = finance_link::detect(&target);
        let n = snap.rows.len();
        let mut text = match mode {
            finance_link::Mode::Live { dirty, .. } => {
                let mut t = format!(
                    "Send {n} holding(s) to {name}?\n\n{name} is open in GridCraft, so it will be \
                     updated right there and then saved."
                );
                if dirty {
                    t.push_str(&format!(
                        "\n\nNote: {name} has unsaved changes in GridCraft. Saving will keep \
                         those changes too."
                    ));
                }
                t.push_str(
                    "\n\nA backup of the last saved copy goes in the Backups folder next to the \
                     workbook first.",
                );
                t
            }
            finance_link::Mode::File => format!(
                "Send {n} holding(s) to {name}?\n\nMake sure {name} is CLOSED in GridCraft first. \
                 If it's open, close it (or your next save in GridCraft would overwrite the \
                 snapshot).\n\nTip: if you start GridCraft with its control shortcut \
                 (gridcraft.exe --control {}), the workbook can stay open and is updated live.\n\n\
                 A backup copy is saved in the Backups folder next to the workbook first.",
                target.port
            ),
        };
        if !self.cfg.finance_stay_open {
            text.push_str(
                "\n\nAfterwards, the workbook opens in GridCraft and Portfolio Management closes.",
            );
        }
        if !skipped.is_empty() {
            text.push_str(&format!(
                "\n\nNot included (no price fetched yet): {}",
                skipped.join(", ")
            ));
        }
        let answer = rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Info)
            .set_title("Send snapshot to workbook")
            .set_description(text)
            .set_buttons(rfd::MessageButtons::OkCancel)
            .show();
        if answer != rfd::MessageDialogResult::Ok {
            self.link_status = "Snapshot cancelled.".into();
            return;
        }
        self.link_busy = true;
        self.link_status = match mode {
            finance_link::Mode::Live { .. } => "Updating the workbook in GridCraft…".into(),
            finance_link::Mode::File => "Sending snapshot to the workbook…".into(),
        };
        let tx = self.tx.clone();
        let open_after = !self.cfg.finance_stay_open;
        thread::spawn(move || {
            let mut r = finance_link::send(&target, &snap, mode);
            let mut close = false;
            if open_after {
                if let Ok(done) = &r {
                    r = Ok(match finance_link::open_in_gridcraft(&target, mode) {
                        Ok(m) => {
                            close = true;
                            format!("{done} {m}")
                        }
                        Err(e) => format!("{done} (Couldn't open the workbook: {e})"),
                    });
                }
            }
            let _ = tx.send(Msg::LinkSent(r, close));
            ctx.request_repaint();
        });
    }

    fn start_check(&mut self, ctx: egui::Context) {
        self.link_busy = true;
        self.link_status = "Checking the link…".into();
        let target = self.link_target();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let r = finance_link::check(&target);
            let _ = tx.send(Msg::LinkChecked(r));
            ctx.request_repaint();
        });
    }

    /// The "Send snapshot to workbook" button (only shown when the link is turned on).
    fn send_button(&mut self, ui: &mut egui::Ui) {
        if !self.cfg.finance_link_enabled {
            return;
        }
        let can = !self.link_busy
            && !self.stock_busy
            && !self.crypto_busy
            && !self.cfg.finance_workbook.trim().is_empty();
        let hover = if self.cfg.finance_workbook.trim().is_empty() {
            "Choose your Personal Finance workbook on the Settings tab first"
        } else if self.stock_busy || self.crypto_busy {
            "Wait for the price fetch to finish"
        } else {
            "Write current prices and holdings into your Personal Finance workbook \
             (close it in GridCraft first)"
        };
        if ui
            .add_enabled(can, egui::Button::new("Send snapshot to workbook"))
            .on_hover_text(hover)
            .on_disabled_hover_text(hover)
            .clicked()
        {
            self.start_send(ui.ctx().clone());
        }
        if self.link_busy {
            ui.spinner();
        }
    }

    /// The latest workbook result, under the buttons on the Stocks / Crypto tabs.
    fn link_status_line(&self, ui: &mut egui::Ui) {
        if self.cfg.finance_link_enabled && !self.link_status.is_empty() {
            let color = if self.link_status.starts_with("Error") {
                RED
            } else {
                ui.visuals().text_color()
            };
            ui.colored_label(color, format!("Workbook: {}", self.link_status));
        }
    }

    /// "Personal Finance workbook" section on the Settings tab.
    fn finance_link_settings(&mut self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style())
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(760.0));
                ui.label(
                    egui::RichText::new("Personal Finance workbook (optional)")
                        .strong()
                        .size(16.0),
                );
                ui.label(
                    "Sends your holdings and prices to the V-tech Personal Finance workbook \
                     (a GridCraft spreadsheet), so its Stocks, Crypto, Cockpit and Net Worth \
                     sheets stay up to date. Leave this off if you don't use that workbook.",
                );
                ui.add_space(6.0);
                let mut changed = ui
                    .checkbox(
                        &mut self.cfg.finance_link_enabled,
                        "Send snapshots to my Personal Finance workbook",
                    )
                    .changed();
                if self.cfg.finance_link_enabled {
                    ui.add_space(6.0);
                    egui::Grid::new("finance_link_grid")
                        .num_columns(3)
                        .spacing([10.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("Workbook file:");
                            let shown = if self.cfg.finance_workbook.is_empty() {
                                "(not chosen yet)".to_string()
                            } else {
                                self.cfg.finance_workbook.clone()
                            };
                            ui.add(egui::Label::new(shown).truncate());
                            if ui.button("Browse…").clicked() {
                                if let Some(p) = rfd::FileDialog::new()
                                    .set_title("Choose your Personal Finance workbook")
                                    .add_filter("Excel workbook", &["xlsx"])
                                    .pick_file()
                                {
                                    self.cfg.finance_workbook = p.display().to_string();
                                    changed = true;
                                }
                            }
                            ui.end_row();

                            ui.label("GridCraft tool:");
                            let cli = if self.cfg.gridcraft_cli.is_empty() {
                                format!("{} (default)", finance_link::DEFAULT_CLI)
                            } else {
                                self.cfg.gridcraft_cli.clone()
                            };
                            ui.add(egui::Label::new(cli).truncate());
                            ui.horizontal(|ui| {
                                if ui.button("Browse…").clicked() {
                                    if let Some(p) = rfd::FileDialog::new()
                                        .set_title("Find gridcraft-cli.exe")
                                        .add_filter("Program", &["exe"])
                                        .pick_file()
                                    {
                                        self.cfg.gridcraft_cli = p.display().to_string();
                                        changed = true;
                                    }
                                }
                                if !self.cfg.gridcraft_cli.is_empty()
                                    && ui
                                        .small_button("Default")
                                        .on_hover_text("Use the standard GridCraft install location")
                                        .clicked()
                                {
                                    self.cfg.gridcraft_cli.clear();
                                    changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label("Sheet password:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.cfg.finance_password)
                                        .password(true)
                                        .hint_text("template default")
                                        .desired_width(220.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.label(
                                egui::RichText::new("Leave empty unless you changed it").weak(),
                            );
                            ui.end_row();

                            ui.label("GridCraft control port:");
                            let mut port = if self.cfg.gridcraft_port == 0 {
                                finance_link::DEFAULT_PORT
                            } else {
                                self.cfg.gridcraft_port
                            };
                            if ui
                                .add(egui::DragValue::new(&mut port).range(1024..=65535))
                                .changed()
                            {
                                self.cfg.gridcraft_port =
                                    if port == finance_link::DEFAULT_PORT { 0 } else { port };
                                changed = true;
                            }
                            ui.label(
                                egui::RichText::new(
                                    "Matches gridcraft.exe --control <port> (lets the workbook stay open)",
                                )
                                .weak(),
                            );
                            ui.end_row();
                        });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!self.link_busy, egui::Button::new("Check link"))
                            .on_hover_text("Confirm GridCraft and the workbook are ready")
                            .clicked()
                        {
                            self.start_check(ui.ctx().clone());
                        }
                        if self.link_busy {
                            ui.spinner();
                        }
                    });
                    if !self.link_status.is_empty() {
                        let color = if self.link_status.starts_with("Error") {
                            RED
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.colored_label(color, self.link_status.as_str());
                    }
                    ui.add_space(6.0);
                    let mut open_after = !self.cfg.finance_stay_open;
                    if ui
                        .checkbox(
                            &mut open_after,
                            "After a successful send, open the workbook in GridCraft and close \
                             Portfolio Management",
                        )
                        .changed()
                    {
                        self.cfg.finance_stay_open = !open_after;
                        changed = true;
                    }
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "How it works: fetch prices, then click \"Send snapshot to workbook\" on \
                             the Stocks or Crypto tab. If the workbook is open in GridCraft (started \
                             with gridcraft.exe --control 7979), it's updated right there and saved. \
                             Otherwise the file itself is updated, so close it in GridCraft first. \
                             Each send refreshes the workbook's Quotes sheet and adds a history row. \
                             A dated backup is made in a Backups folder next to the workbook first \
                             (the 10 newest are kept). In the workbook, set Settings > Price source \
                             to \"Portfolio Management\".",
                        )
                        .weak(),
                    );
                }
                if changed {
                    self.settings_status = match self.cfg.save() {
                        Ok(()) => "Workbook link settings saved.".into(),
                        Err(e) => format!("Could not save: {e}"),
                    };
                }
            });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(3.0);
        ui.horizontal(|ui| {
            if self.stock_busy || self.crypto_busy || self.link_busy {
                ui.spinner();
            }
            ui.label(egui::RichText::new("Stocks:").strong());
            ui.label(section_text(
                self.stock_busy,
                &self.stock_status,
                self.cfg.stock_refresh_mins,
                self.last_stock_fetch,
                self.stock_auto_paused,
            ));
            ui.separator();
            ui.label(egui::RichText::new("Crypto:").strong());
            ui.label(section_text(
                self.crypto_busy,
                &self.crypto_status,
                self.cfg.crypto_refresh_mins,
                self.last_crypto_fetch,
                false,
            ));
            ui.separator();
            let (st, ct) = (self.stock_totals(), self.crypto_totals());
            if st.has_value || ct.has_value {
                let total = st.value + ct.value;
                let day = st.day().unwrap_or(0.0) + ct.day().unwrap_or(0.0);
                ui.label(egui::RichText::new("Portfolio:").strong());
                ui.label(api::money(total));
                if st.has_day || ct.has_day {
                    ui.label(
                        egui::RichText::new(format!("{} today", api::signed_money(day)))
                            .color(if day < 0.0 { RED } else { GREEN }),
                    );
                }
                ui.separator();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if self.show_log { "Hide log" } else { "Log" };
                if ui
                    .button(label)
                    .on_hover_text("Show recent activity")
                    .clicked()
                {
                    self.show_log = !self.show_log;
                }
                if let Some(last) = self.log.last() {
                    ui.add(egui::Label::new(egui::RichText::new(last.as_str()).weak()).truncate());
                }
            });
        });
        ui.add_space(3.0);
    }

    fn log_window(&mut self, ctx: &egui::Context) {
        if !self.show_log {
            return;
        }
        let mut open = true;
        egui::Window::new("Activity log")
            .open(&mut open)
            .default_size([560.0, 320.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{} entries", self.log.len()));
                    if ui.button("Clear").clicked() {
                        self.log.clear();
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.label(line.as_str());
                        }
                    });
            });
        if !open {
            self.show_log = false;
        }
    }

    // ------------------------------------------------------------ auto-refresh

    fn auto_refresh(&mut self, ctx: &egui::Context) {
        let due = |mins: u32, last: Option<Instant>| {
            mins > 0
                && last.map_or(true, |t| {
                    t.elapsed() >= Duration::from_secs(mins as u64 * 60)
                })
        };
        if !self.stock_busy
            && !self.stock_auto_paused
            && !self.cfg.stocks.is_empty()
            && due(self.cfg.stock_refresh_mins, self.last_stock_fetch)
        {
            self.last_stock_fetch = Some(Instant::now());
            self.push_log("Stocks: auto-refresh started");
            self.start_stocks(ctx.clone());
        }
        if !self.crypto_busy
            && !self.cfg.crypto.is_empty()
            && due(self.cfg.crypto_refresh_mins, self.last_crypto_fetch)
        {
            self.last_crypto_fetch = Some(Instant::now());
            self.push_log("Crypto: auto-refresh started");
            self.start_crypto(ctx.clone());
        }
    }

    fn stock_refresh_ui(&mut self, ui: &mut egui::Ui) {
        let before = self.cfg.stock_refresh_mins;
        let mins = self.cfg.stock_refresh_mins;
        ui.horizontal(|ui| {
            refresh_combo(ui, "stock_refresh", &mut self.cfg.stock_refresh_mins);
            ui.label(refresh_status(
                mins,
                self.last_stock_fetch,
                self.stock_busy,
                self.stock_auto_paused,
            ));
        });
        if mins > 0 {
            let per_day = self.cfg.stocks.len() as u32 * (1440 / mins);
            if per_day > AV_DAILY_LIMIT {
                let hours = AV_DAILY_LIMIT as f32 / per_day as f32 * 24.0;
                ui.colored_label(
                    RED,
                    format!(
                        "Heads up: {} symbols every {} uses about {} requests a day. The free \
                         limit is {}, so you'll run out after about {:.1} hours.",
                        self.cfg.stocks.len(),
                        refresh_label(mins),
                        per_day,
                        AV_DAILY_LIMIT,
                        hours
                    ),
                );
            }
        }
        if self.cfg.stock_refresh_mins != before {
            self.on_interval_changed(true);
        }
    }

    fn crypto_refresh_ui(&mut self, ui: &mut egui::Ui) {
        let before = self.cfg.crypto_refresh_mins;
        let mins = self.cfg.crypto_refresh_mins;
        ui.horizontal(|ui| {
            refresh_combo(ui, "crypto_refresh", &mut self.cfg.crypto_refresh_mins);
            ui.label(refresh_status(
                mins,
                self.last_crypto_fetch,
                self.crypto_busy,
                false,
            ));
        });
        if mins > 0 {
            let per_month = (1440 / mins) * 30;
            if per_month > CG_MONTHLY_LIMIT {
                ui.colored_label(
                    RED,
                    format!(
                        "Heads up: every {} uses about {} requests a month. The free limit is \
                         {}, so you'll run out after about {} days. 5 min or slower stays under it.",
                        refresh_label(mins),
                        per_month,
                        CG_MONTHLY_LIMIT,
                        CG_MONTHLY_LIMIT / (1440 / mins)
                    ),
                );
            }
        }
        if self.cfg.crypto_refresh_mins != before {
            self.on_interval_changed(false);
        }
    }

    fn on_interval_changed(&mut self, stocks: bool) {
        if stocks {
            self.stock_auto_paused = false;
        }
        if let Err(e) = self.cfg.save() {
            self.settings_status = format!("Could not save settings: {e}");
        }
    }

    fn start_stocks(&mut self, ctx: egui::Context) {
        let key = self.cfg.alpha_vantage_key.trim().to_string();
        if key.is_empty() {
            self.stock_status = "Add your Alpha Vantage API key on the Settings tab first.".into();
            return;
        }
        self.stock_busy = true;
        self.stock_auto_paused = false;
        self.last_stock_fetch = Some(Instant::now());
        // Drop rows for symbols that were removed from the list; keep the rest until replaced.
        let current = self.cfg.stocks.clone();
        self.stock_rows.retain(|r| current.contains(&r.symbol));
        let symbols = self.cfg.stocks.clone();
        let tx = self.tx.clone();

        thread::spawn(move || {
            let n = symbols.len();
            let mut ok = 0;
            for (i, sym) in symbols.iter().enumerate() {
                let _ = tx.send(Msg::StockStatus(format!(
                    "Fetching {sym} ({} of {n})…",
                    i + 1
                )));
                ctx.request_repaint();

                match api::fetch_stock(sym, &key) {
                    Ok(row) => {
                        ok += 1;
                        let _ = tx.send(Msg::StockRow(row));
                    }
                    Err(StockError::Limit(m)) => {
                        let _ = tx.send(Msg::StockDone(
                            format!("Stopped after {ok} of {n}. Alpha Vantage says: {m}"),
                            true,
                        ));
                        ctx.request_repaint();
                        return;
                    }
                    Err(StockError::Other(m)) => {
                        let _ = tx.send(Msg::StockRow(StockRow::failed(sym, &m)));
                    }
                }

                if i + 1 < n {
                    let _ = tx.send(Msg::StockStatus(format!(
                        "Got {} of {n}. Waiting {STOCK_DELAY_SECS} s (free-tier limit)…",
                        i + 1
                    )));
                    ctx.request_repaint();
                    thread::sleep(Duration::from_secs(STOCK_DELAY_SECS));
                }
            }
            let _ = tx.send(Msg::StockDone(
                format!("Done. {ok} of {n} symbols updated."),
                false,
            ));
            ctx.request_repaint();
        });
    }

    fn start_crypto(&mut self, ctx: egui::Context) {
        if self.cfg.coingecko_key.trim().is_empty() {
            self.crypto_status =
                "Add your CoinGecko Demo API key on the Settings tab first.".into();
            return;
        }
        self.crypto_busy = true;
        self.last_crypto_fetch = Some(Instant::now());
        self.crypto_status = "Fetching…".into();
        let symbols = self.cfg.crypto.clone();
        let key = self.cfg.coingecko_key.trim().to_string();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let result = api::fetch_crypto(&symbols, &key);
            let _ = tx.send(Msg::CryptoDone(result));
            ctx.request_repaint();
        });
    }

    // ------------------------------------------------------------ tabs

    fn stocks_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Stocks");
        ui.label(
            "Type symbols and press Enter (comma-separated is fine). Free Alpha Vantage keys \
             allow 25 requests a day, so the app waits about 13 seconds between symbols.",
        );
        ui.add_space(4.0);
        let (changed, msg) = symbol_editor(
            ui,
            &mut self.cfg.stocks,
            &mut self.new_stock,
            "e.g. AAPL, MSFT, TSLA",
        );
        if let Some(m) = msg {
            self.stock_status = m;
        }
        if changed {
            if let Err(e) = self.cfg.save() {
                self.stock_status = format!("{} (Couldn't save your list: {e})", self.stock_status);
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let can = !self.stock_busy && !self.cfg.stocks.is_empty();
            if ui
                .add_enabled(can, egui::Button::new("Fetch stock data"))
                .clicked()
            {
                self.start_stocks(ui.ctx().clone());
            }
            if ui
                .add_enabled(!self.stock_busy, egui::Button::new("Import from file…"))
                .on_hover_text("Add symbols from a Schwab or Coinbase CSV export")
                .clicked()
            {
                if let Some(msg) = import_into(&mut self.cfg.stocks) {
                    self.stock_status = msg;
                    self.save();
                }
            }
            let can_export = !self.stock_busy && !self.cfg.stocks.is_empty();
            if ui
                .add_enabled(can_export, egui::Button::new("Export CSV"))
                .clicked()
            {
                let rows = self.stock_export_rows();
                self.stock_status = write_csv("stocks_export.csv", &rows);
            }
            if self.stock_busy {
                ui.spinner();
            }
            self.send_button(ui);
        });
        self.stock_refresh_ui(ui);
        ui.label(self.stock_status.as_str());
        self.link_status_line(ui);
        ui.separator();

        ui.label(
            egui::RichText::new(
                "Type your Shares and total Cost Basis (what you paid in all, not per share) \
                 right in the table. They're saved automatically.",
            )
            .weak(),
        );
        let tot = self.stock_totals();
        summary_line(ui, &tot, "Today");
        ui.add_space(4.0);
        let mut holdings_changed = false;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("stocks_grid")
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for h in STOCK_TABLE_HEADERS {
                            ui.strong(*h);
                        }
                        ui.end_row();
                        for sym in &self.cfg.stocks {
                            let row = self.stock_rows.iter().find(|r| &r.symbol == sym);
                            ui.strong(sym.as_str());
                            let mut h = self
                                .cfg
                                .stock_holdings
                                .get(sym)
                                .copied()
                                .unwrap_or_default();
                            let c1 = number_cell(
                                ui,
                                format!("stock:{sym}:shares"),
                                &mut h.shares,
                                &mut self.edit_buf,
                                100.0,
                            );
                            let c2 = number_cell(
                                ui,
                                format!("stock:{sym}:cost"),
                                &mut h.cost_basis,
                                &mut self.edit_buf,
                                110.0,
                            );
                            if c1 || c2 {
                                self.cfg.stock_holdings.insert(sym.clone(), h);
                                holdings_changed = true;
                            }
                            let price = row.and_then(|r| r.price_num);
                            let pos = Position::new(h, price, row.and_then(|r| r.change_num));
                            match row {
                                None => {
                                    ui.label(egui::RichText::new("not fetched yet").weak());
                                }
                                Some(r) if r.error.is_some() => {
                                    ui.colored_label(RED, r.error.as_deref().unwrap_or(""));
                                }
                                Some(r) => {
                                    let color = if r.change.starts_with('-') {
                                        RED
                                    } else {
                                        GREEN
                                    };
                                    ui.label(r.price.as_str());
                                    ui.colored_label(color, r.change.as_str());
                                    ui.colored_label(color, r.change_pct.as_str());
                                    pos.show(ui);
                                    ui.label(r.open.as_str());
                                    ui.label(r.high.as_str());
                                    ui.label(r.low.as_str());
                                    ui.label(r.prev_close.as_str());
                                    ui.label(r.volume.as_str());
                                    ui.label(r.trading_day.as_str());
                                }
                            }
                            ui.end_row();
                        }
                        if tot.any() {
                            ui.strong("Total");
                            ui.label("");
                            ui.strong(api::money(tot.cost));
                            ui.label("");
                            ui.label("");
                            ui.label("");
                            tot.show(ui);
                            ui.end_row();
                        }
                    });
            });
        if holdings_changed {
            self.save();
        }
    }

    fn crypto_ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("Cryptocurrency");
        ui.label("Type ticker symbols and press Enter (comma-separated is fine). All coins are fetched in one request.");
        ui.add_space(4.0);
        let (changed, msg) = symbol_editor(
            ui,
            &mut self.cfg.crypto,
            &mut self.new_crypto,
            "e.g. BTC, ETH, SOL",
        );
        if let Some(m) = msg {
            self.crypto_status = m;
        }
        if changed {
            if let Err(e) = self.cfg.save() {
                self.crypto_status =
                    format!("{} (Couldn't save your list: {e})", self.crypto_status);
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let can = !self.crypto_busy && !self.cfg.crypto.is_empty();
            if ui
                .add_enabled(can, egui::Button::new("Fetch crypto data"))
                .clicked()
            {
                self.start_crypto(ui.ctx().clone());
            }
            if ui
                .add_enabled(!self.crypto_busy, egui::Button::new("Import from file…"))
                .on_hover_text("Add symbols from a Coinbase or Schwab CSV export")
                .clicked()
            {
                if let Some(msg) = import_into(&mut self.cfg.crypto) {
                    self.crypto_status = msg;
                    self.save();
                }
            }
            let can_export = !self.crypto_busy && !self.cfg.crypto.is_empty();
            if ui
                .add_enabled(can_export, egui::Button::new("Export CSV"))
                .clicked()
            {
                let rows = self.crypto_export_rows();
                self.crypto_status = write_csv("crypto_export.csv", &rows);
            }
            if self.crypto_busy {
                ui.spinner();
            }
            self.send_button(ui);
        });
        self.crypto_refresh_ui(ui);
        ui.label(self.crypto_status.as_str());
        self.link_status_line(ui);
        ui.separator();

        ui.label(
            egui::RichText::new(
                "Type how many coins you hold and your total Cost Basis right in the table. \
                 They're saved automatically.",
            )
            .weak(),
        );
        let tot = self.crypto_totals();
        summary_line(ui, &tot, "Last 24h");
        ui.add_space(4.0);
        let mut holdings_changed = false;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("crypto_grid")
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        for h in CRYPTO_TABLE_HEADERS {
                            ui.strong(*h);
                        }
                        ui.end_row();
                        for sym in &self.cfg.crypto {
                            let row = self
                                .crypto_rows
                                .iter()
                                .find(|r| r.symbol.eq_ignore_ascii_case(sym));
                            let f = row.map(|r| r.to_fields());
                            ui.label(f.as_ref().map_or("—", |f| f[0].as_str()));
                            ui.strong(sym.as_str());
                            ui.label(f.as_ref().map_or("", |f| f[2].as_str()));
                            let mut h = self
                                .cfg
                                .crypto_holdings
                                .get(sym)
                                .copied()
                                .unwrap_or_default();
                            let c1 = number_cell(
                                ui,
                                format!("crypto:{sym}:qty"),
                                &mut h.shares,
                                &mut self.edit_buf,
                                100.0,
                            );
                            let c2 = number_cell(
                                ui,
                                format!("crypto:{sym}:cost"),
                                &mut h.cost_basis,
                                &mut self.edit_buf,
                                110.0,
                            );
                            if c1 || c2 {
                                self.cfg.crypto_holdings.insert(sym.clone(), h);
                                holdings_changed = true;
                            }
                            let pos = Position::new(
                                h,
                                row.and_then(|r| r.price),
                                row.and_then(|r| r.change_24h),
                            );
                            match (row, &f) {
                                (Some(r), Some(f)) => {
                                    let color = match r.change_24h_pct {
                                        Some(x) if x < 0.0 => RED,
                                        _ => GREEN,
                                    };
                                    ui.label(f[3].as_str());
                                    ui.colored_label(color, f[4].as_str());
                                    pos.show(ui);
                                    for v in &f[5..] {
                                        ui.label(v.as_str());
                                    }
                                }
                                _ => {
                                    ui.label(egui::RichText::new("not fetched yet").weak());
                                }
                            }
                            ui.end_row();
                        }
                        if tot.any() {
                            ui.label("");
                            ui.strong("Total");
                            ui.label("");
                            ui.label("");
                            ui.strong(api::money(tot.cost));
                            ui.label("");
                            ui.label("");
                            tot.show(ui);
                            ui.end_row();
                        }
                    });
            });
        if holdings_changed {
            self.save();
        }
    }

    // ------------------------------------------------------------ totals

    fn stock_totals(&self) -> Totals {
        let mut t = Totals::default();
        for sym in &self.cfg.stocks {
            let h = self
                .cfg
                .stock_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            let row = self
                .stock_rows
                .iter()
                .find(|r| &r.symbol == sym && r.error.is_none());
            let pos = Position::new(
                h,
                row.and_then(|r| r.price_num),
                row.and_then(|r| r.change_num),
            );
            t.add(h, &pos);
        }
        t
    }

    fn crypto_totals(&self) -> Totals {
        let mut t = Totals::default();
        for sym in &self.cfg.crypto {
            let h = self
                .cfg
                .crypto_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            let row = self
                .crypto_rows
                .iter()
                .find(|r| r.symbol.eq_ignore_ascii_case(sym));
            let pos = Position::new(h, row.and_then(|r| r.price), row.and_then(|r| r.change_24h));
            t.add(h, &pos);
        }
        t
    }

    // ------------------------------------------------------------ CSV export

    fn stock_export_rows(&self) -> Vec<Vec<String>> {
        let mut rows = vec![STOCK_TABLE_HEADERS
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()];
        for sym in &self.cfg.stocks {
            let h = self
                .cfg
                .stock_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            let row = self.stock_rows.iter().find(|r| &r.symbol == sym);
            let pos = Position::new(
                h,
                row.and_then(|r| r.price_num),
                row.and_then(|r| r.change_num),
            );
            let mut out = vec![sym.clone(), api::qty(h.shares), api::money(h.cost_basis)];
            match row {
                Some(r) if r.error.is_none() => {
                    out.extend([r.price.clone(), r.change.clone(), r.change_pct.clone()]);
                    out.extend(pos.fields());
                    out.extend([
                        r.open.clone(),
                        r.high.clone(),
                        r.low.clone(),
                        r.prev_close.clone(),
                        r.volume.clone(),
                        r.trading_day.clone(),
                    ]);
                }
                Some(r) => out.push(format!("ERROR: {}", r.error.as_deref().unwrap_or(""))),
                None => out.push("not fetched".into()),
            }
            rows.push(out);
        }
        rows
    }

    fn crypto_export_rows(&self) -> Vec<Vec<String>> {
        let mut rows = vec![CRYPTO_TABLE_HEADERS
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()];
        for sym in &self.cfg.crypto {
            let h = self
                .cfg
                .crypto_holdings
                .get(sym)
                .copied()
                .unwrap_or_default();
            let row = self
                .crypto_rows
                .iter()
                .find(|r| r.symbol.eq_ignore_ascii_case(sym));
            let pos = Position::new(h, row.and_then(|r| r.price), row.and_then(|r| r.change_24h));
            match row {
                Some(r) => {
                    let f = r.to_fields();
                    let mut out = vec![f[0].clone(), sym.clone(), f[2].clone()];
                    out.extend([
                        api::qty(h.shares),
                        api::money(h.cost_basis),
                        f[3].clone(),
                        f[4].clone(),
                    ]);
                    out.extend(pos.fields());
                    out.extend(f[5..].iter().cloned());
                    rows.push(out);
                }
                None => rows.push(vec![
                    String::new(),
                    sym.clone(),
                    "not fetched".into(),
                    api::qty(h.shares),
                    api::money(h.cost_basis),
                ]),
            }
        }
        rows
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        // The help text makes this tab long, so let it scroll.
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| self.settings_body(ui));
    }

    fn settings_body(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.add_space(8.0);
        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([12.0, 10.0])
            .show(ui, |ui| {
                ui.label("Alpha Vantage API key (needed for stocks):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.alpha_vantage_key)
                        .password(true)
                        .desired_width(300.0),
                );
                ui.end_row();
                ui.label("");
                ui.hyperlink_to(
                    "Get a free Alpha Vantage key",
                    "https://www.alphavantage.co/support/#api-key",
                );
                ui.end_row();

                ui.label("CoinGecko Demo API key (needed for crypto):");
                ui.add(
                    egui::TextEdit::singleline(&mut self.cfg.coingecko_key)
                        .password(true)
                        .desired_width(300.0),
                );
                ui.end_row();
                ui.label("");
                ui.hyperlink_to(
                    "Get a free CoinGecko Demo key",
                    "https://www.coingecko.com/en/api/pricing",
                );
                ui.end_row();
            });
        ui.add_space(10.0);
        if ui.button("Save settings").clicked() {
            self.settings_status = match self.cfg.save() {
                Ok(()) => format!("Saved to {}", config::path().display()),
                Err(e) => format!("Could not save: {e}"),
            };
        }
        ui.label(self.settings_status.as_str());
        ui.add_space(12.0);
        api_key_help(
            ui,
            !self.cfg.alpha_vantage_key.trim().is_empty(),
            !self.cfg.coingecko_key.trim().is_empty(),
        );
        ui.add_space(12.0);
        self.finance_link_settings(ui);
        ui.add_space(12.0);
        ui.label(
            "Text size: use A- / A+ at the top right, or Ctrl + and Ctrl - (Ctrl 0 resets). \
             Your choice is remembered.",
        );
        ui.add_space(6.0);
        ui.add_space(16.0);
        if self.logo.is_none() {
            self.logo = load_logo(ui.ctx());
        }
        let muted = ui.visuals().weak_text_color();
        egui::Frame::group(ui.style())
            .inner_margin(14.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(760.0));
                ui.label(egui::RichText::new("About").strong().size(16.0));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if let Some(logo) = &self.logo {
                        ui.add(egui::Image::new(logo).fit_to_exact_size(egui::vec2(64.0, 64.0)));
                        ui.add_space(8.0);
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{APP_NAME} version {}",
                                env!("CARGO_PKG_VERSION")
                            ))
                            .strong(),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "© {COPYRIGHT_YEAR} {COPYRIGHT_OWNER}. Licensed under the MIT License."
                            ))
                            .color(muted),
                        );
                        ui.label(
                            egui::RichText::new(
                                "Copying, redistributing or modifying this program without \
                                 permission is prohibited.",
                            )
                            .color(muted),
                        );
                    });
                });
            });
        ui.add_space(10.0);
        ui.small(format!(
            "Your keys, lists and holdings are stored in plain text in {} (only on this computer, \
             for your Windows user).",
            config::path().display()
        ));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        self.auto_refresh(ctx);
        self.track_status();
        if self.close_requested {
            // Snapshot sent and the workbook is opening in GridCraft: close normally
            // (same as clicking X, so settings and window size are saved).
            self.close_requested = false;
            self.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.sync_zoom(ctx);
        // Wake up once a second so countdowns tick and timers fire.
        ctx.request_repaint_after(Duration::from_secs(1));

        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Stocks, "Stocks");
                ui.selectable_value(&mut self.tab, Tab::Crypto, "Crypto");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    zoom_controls(ui);
                });
            });
            ui.add_space(4.0);
        });

        // The bottom bar must be added before the central panel.
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| self.status_bar(ui));

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            Tab::Stocks => self.stocks_ui(ui),
            Tab::Crypto => self.crypto_ui(ui),
            Tab::Settings => self.settings_ui(ui),
        });

        self.log_window(ctx);
    }
}

/// Text box + Add button + removable symbol chips.
/// Returns (list changed?, message to show the user).
fn symbol_editor(
    ui: &mut egui::Ui,
    list: &mut Vec<String>,
    input: &mut String,
    hint: &str,
) -> (bool, Option<String>) {
    let mut changed = false;
    let mut msg = None;
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(input)
                .hint_text(hint)
                .desired_width(240.0),
        );
        let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button("Add").clicked() || enter {
            let mut added = Vec::new();
            let mut dupes = Vec::new();
            let mut bad = Vec::new();
            for s in input.split(|c: char| c == ',' || c.is_whitespace()) {
                let s = s.trim().to_uppercase();
                if s.is_empty() {
                    continue;
                }
                if !import::looks_like_ticker(&s) {
                    bad.push(s);
                } else if list.contains(&s) || added.contains(&s) {
                    dupes.push(s);
                } else {
                    added.push(s);
                }
            }
            let mut parts = Vec::new();
            if !added.is_empty() {
                parts.push(format!("Added {}.", added.join(", ")));
            }
            if !dupes.is_empty() {
                parts.push(format!("Already in your list: {}.", dupes.join(", ")));
            }
            if !bad.is_empty() {
                parts.push(format!("Not a valid symbol: {}.", bad.join(", ")));
            }
            if parts.is_empty() {
                parts.push("Type a symbol first, then press Enter or click Add.".into());
            }
            msg = Some(parts.join(" "));
            if !added.is_empty() {
                list.extend(added);
                changed = true;
            }
            input.clear();
            resp.request_focus();
        }
    });

    ui.label(format!("Your list ({}):", list.len()));
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for (i, s) in list.iter().enumerate() {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(s.as_str());
                    if ui.small_button("x").on_hover_text("Remove").clicked() {
                        remove = Some(i);
                    }
                });
            });
        }
    });
    if let Some(i) = remove {
        msg = Some(format!("Removed {}.", list[i]));
        list.remove(i);
        changed = true;
    }
    (changed, msg)
}

/// Ask where to save, then write rows as CSV; returns a status message.
fn write_csv(name: &str, rows: &[Vec<String>]) -> String {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Save CSV")
        .set_file_name(name)
        .add_filter("CSV files", &["csv"])
        .save_file()
    else {
        return "Export cancelled.".into();
    };
    let esc = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let text: String = rows
        .iter()
        .map(|r| r.iter().map(|c| esc(c)).collect::<Vec<_>>().join(",") + "\r\n")
        .collect();
    match std::fs::write(&path, text) {
        Ok(()) => format!("Exported to {}", path.display()),
        Err(e) => format!("Export failed: {e}"),
    }
}

/// Let the user pick a CSV file and add any new symbols in it to `list`.
/// Returns a status message, or None if the user cancelled the file picker.
fn import_into(list: &mut Vec<String>) -> Option<String> {
    let path = rfd::FileDialog::new()
        .set_title("Choose a Schwab or Coinbase CSV export")
        .add_filter("CSV files", &["csv"])
        .pick_file()?;
    Some(match import::import_symbols(&path) {
        Ok(found) => {
            let added: Vec<String> = found.into_iter().filter(|s| !list.contains(s)).collect();
            list.extend(added.iter().cloned());
            if added.is_empty() {
                "No new symbols found in that file.".to_string()
            } else {
                format!(
                    "Imported {} new symbol(s): {}",
                    added.len(),
                    added.join(", ")
                )
            }
        }
        Err(e) => format!("Import failed: {e}"),
    })
}

fn refresh_label(mins: u32) -> String {
    match mins {
        0 => "Off".into(),
        m if m < 60 => format!("{m} min"),
        60 => "1 hr".into(),
        m => format!("{} hr", m / 60),
    }
}

fn refresh_combo(ui: &mut egui::Ui, id: &str, value: &mut u32) {
    ui.label("Auto-refresh:");
    egui::ComboBox::from_id_salt(id)
        .selected_text(refresh_label(*value))
        .show_ui(ui, |ui| {
            for &m in REFRESH_CHOICES {
                ui.selectable_value(value, m, refresh_label(m));
            }
        });
}

/// e.g. "Next refresh in 4:32 · updated 28 s ago"
fn refresh_status(mins: u32, last: Option<Instant>, busy: bool, paused: bool) -> String {
    let ago = last.map(|t| {
        let s = t.elapsed().as_secs();
        if s < 60 {
            format!("updated {s} s ago")
        } else if s < 3600 {
            format!("updated {} min ago", s / 60)
        } else {
            format!("updated {} hr ago", s / 3600)
        }
    });
    let next = if mins == 0 {
        None
    } else if busy {
        Some("refreshing now…".to_string())
    } else if paused {
        Some("paused (API limit)".to_string())
    } else {
        let left = last
            .map(|t| (mins as u64 * 60).saturating_sub(t.elapsed().as_secs()))
            .unwrap_or(0);
        Some(format!("next refresh in {}:{:02}", left / 60, left % 60))
    };
    match (next, ago) {
        (Some(n), Some(a)) => format!("{n} · {a}"),
        (Some(n), None) => n,
        (None, Some(a)) => a,
        (None, None) => String::new(),
    }
}

/// One section of the status bar: live progress while busy, otherwise the refresh state.
fn section_text(
    busy: bool,
    status: &str,
    mins: u32,
    last: Option<Instant>,
    paused: bool,
) -> String {
    if busy {
        return status.to_string();
    }
    let state = refresh_status(mins, last, false, paused);
    match (mins, state.is_empty()) {
        (0, true) => "idle".into(),
        (0, false) => format!("idle · {state}"),
        _ => format!("auto every {} · {state}", refresh_label(mins)),
    }
}

const STOCK_TABLE_HEADERS: &[&str] = &[
    "Symbol",
    "Shares",
    "Cost Basis ($)",
    "Price",
    "Change",
    "Change %",
    "Market Value",
    "Day's Gain",
    "Gain/Loss",
    "Gain %",
    "Open",
    "High",
    "Low",
    "Prev Close",
    "Volume",
    "Trading Day",
];

const CRYPTO_TABLE_HEADERS: &[&str] = &[
    "Rank",
    "Symbol",
    "Name",
    "Quantity",
    "Cost Basis ($)",
    "Price (USD)",
    "24h %",
    "Market Value",
    "24h Gain",
    "Gain/Loss",
    "Gain %",
    "24h High",
    "24h Low",
    "24h Volume",
    "Market Cap",
    "All-Time High",
    "Circulating Supply",
];

/// Value and gains for one holding at the current price.
struct Position {
    value: Option<f64>,
    day_gain: Option<f64>,
    gain: Option<f64>,
    gain_pct: Option<f64>,
}

impl Position {
    /// `change` is the price change per share/coin today (or over 24h for crypto).
    fn new(h: Holding, price: Option<f64>, change: Option<f64>) -> Self {
        let has = h.shares > 0.0;
        let value = price.filter(|_| has).map(|p| h.shares * p);
        let day_gain = change
            .filter(|_| has && value.is_some())
            .map(|c| h.shares * c);
        let gain = value
            .filter(|_| h.cost_basis > 0.0)
            .map(|v| v - h.cost_basis);
        let gain_pct = gain.map(|g| g / h.cost_basis * 100.0);
        Position {
            value,
            day_gain,
            gain,
            gain_pct,
        }
    }

    /// Market Value, Day's Gain, Gain/Loss, Gain % (for CSV).
    fn fields(&self) -> Vec<String> {
        vec![
            self.value.map(api::money).unwrap_or_default(),
            self.day_gain.map(api::signed_money).unwrap_or_default(),
            self.gain.map(api::signed_money).unwrap_or_default(),
            self.gain_pct
                .map(|p| format!("{p:+.2}%"))
                .unwrap_or_default(),
        ]
    }

    fn show(&self, ui: &mut egui::Ui) {
        show_value_gain(
            ui,
            self.value,
            self.day_gain.map(api::signed_money),
            self.day_gain,
            self.gain,
            self.gain_pct,
            false,
        );
    }
}

#[derive(Default)]
struct Totals {
    cost: f64,
    value: f64,
    has_value: bool,
    day_gain: f64,
    day_value: f64,
    has_day: bool,
    gain_value: f64,
    gain_cost: f64,
    has_gain: bool,
}

impl Totals {
    fn add(&mut self, h: Holding, pos: &Position) {
        self.cost += h.cost_basis;
        if let Some(v) = pos.value {
            self.value += v;
            self.has_value = true;
            if let Some(d) = pos.day_gain {
                self.day_gain += d;
                self.day_value += v;
                self.has_day = true;
            }
            if pos.gain.is_some() {
                self.gain_value += v;
                self.gain_cost += h.cost_basis;
                self.has_gain = true;
            }
        }
    }

    fn any(&self) -> bool {
        self.has_value || self.cost > 0.0
    }

    fn day(&self) -> Option<f64> {
        self.has_day.then_some(self.day_gain)
    }

    /// Day's gain as a % of yesterday's value.
    fn day_pct(&self) -> Option<f64> {
        let start = self.day_value - self.day_gain;
        self.day()
            .filter(|_| start > 0.0)
            .map(|d| d / start * 100.0)
    }

    fn gain(&self) -> Option<f64> {
        self.has_gain.then(|| self.gain_value - self.gain_cost)
    }

    fn gain_pct(&self) -> Option<f64> {
        self.gain()
            .filter(|_| self.gain_cost > 0.0)
            .map(|g| g / self.gain_cost * 100.0)
    }

    fn show(&self, ui: &mut egui::Ui) {
        let day_text = self.day().map(|d| match self.day_pct() {
            Some(p) => format!("{} ({p:+.2}%)", api::signed_money(d)),
            None => api::signed_money(d),
        });
        show_value_gain(
            ui,
            self.has_value.then_some(self.value),
            day_text,
            self.day(),
            self.gain(),
            self.gain_pct(),
            true,
        );
    }
}

/// Market Value, Day's Gain, Gain/Loss and Gain % cells.
fn show_value_gain(
    ui: &mut egui::Ui,
    value: Option<f64>,
    day_text: Option<String>,
    day: Option<f64>,
    gain: Option<f64>,
    pct: Option<f64>,
    bold: bool,
) {
    let text = |s: String| {
        let t = egui::RichText::new(s);
        if bold {
            t.strong()
        } else {
            t
        }
    };
    let color_of = |x: Option<f64>| if x.unwrap_or(0.0) < 0.0 { RED } else { GREEN };
    ui.label(text(value.map(api::money).unwrap_or_default()));
    ui.label(text(day_text.unwrap_or_default()).color(color_of(day)));
    ui.label(text(gain.map(api::signed_money).unwrap_or_default()).color(color_of(gain)));
    ui.label(text(pct.map(|p| format!("{p:+.2}%")).unwrap_or_default()).color(color_of(gain)));
}

/// "Total value $12,345.67   Today +$123.45 (+1.01%)   Total gain +$2,345.67 (+23.46%)"
fn summary_line(ui: &mut egui::Ui, tot: &Totals, day_word: &str) {
    if !tot.any() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label("Total value");
        ui.strong(if tot.has_value {
            api::money(tot.value)
        } else {
            "—".into()
        });
        ui.add_space(14.0);
        ui.label(day_word);
        match tot.day() {
            Some(d) => {
                let s = match tot.day_pct() {
                    Some(p) => format!("{} ({p:+.2}%)", api::signed_money(d)),
                    None => api::signed_money(d),
                };
                ui.label(
                    egui::RichText::new(s)
                        .strong()
                        .color(if d < 0.0 { RED } else { GREEN }),
                );
            }
            None => {
                ui.strong("—");
            }
        }
        ui.add_space(14.0);
        ui.label("Total gain");
        match tot.gain() {
            Some(g) => {
                let s = match tot.gain_pct() {
                    Some(p) => format!("{} ({p:+.2}%)", api::signed_money(g)),
                    None => api::signed_money(g),
                };
                ui.label(
                    egui::RichText::new(s)
                        .strong()
                        .color(if g < 0.0 { RED } else { GREEN }),
                );
            }
            None => {
                ui.strong("—");
            }
        }
    });
}

/// An editable number cell. Returns true when a new valid value was typed.
fn number_cell(
    ui: &mut egui::Ui,
    key: String,
    value: &mut f64,
    bufs: &mut HashMap<String, String>,
    min_width: f32,
) -> bool {
    let buf = bufs.entry(key).or_insert_with(|| {
        if *value == 0.0 {
            String::new()
        } else {
            api::qty(*value)
        }
    });
    // Size the box to fit what's typed (plus room for the cursor), between min_width and 320.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let text_width = ui.fonts(|f| f.layout_no_wrap(buf.clone(), font, Color32::WHITE).size().x);
    let width = (text_width + 18.0).clamp(min_width, 320.0);
    // Table cells normally can't grow past last frame's column width, so give the box
    // its own space at the full width it needs; the column widens to match.
    let height = ui.spacing().interact_size.y;
    let resp = ui
        .allocate_ui(egui::vec2(width, height), |ui| {
            ui.add(
                egui::TextEdit::singleline(buf)
                    .hint_text("0")
                    .desired_width(width)
                    .clip_text(false),
            )
        })
        .inner;
    if resp.changed() {
        let cleaned: String = buf
            .chars()
            .filter(|c| !matches!(c, ',' | '$' | ' '))
            .collect();
        if cleaned.is_empty() {
            *value = 0.0;
            return true;
        }
        if let Ok(v) = cleaned.parse::<f64>() {
            if v >= 0.0 && v.is_finite() {
                *value = v;
                return true;
            }
        }
    }
    false
}

/// "Text size: [A-] 110% [A+] [Reset]" in the top bar (laid out right-to-left).
fn zoom_controls(ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let z = ctx.zoom_factor();
    let set = |v: f32| ctx.set_zoom_factor(((v * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX));
    if ui
        .add_enabled((z - 1.0).abs() > 0.001, egui::Button::new("Reset"))
        .on_hover_text("Back to 100% (Ctrl+0)")
        .clicked()
    {
        set(1.0);
    }
    if ui
        .add_enabled(z < ZOOM_MAX - 0.001, egui::Button::new("A+"))
        .on_hover_text("Bigger (Ctrl +)")
        .clicked()
    {
        set(z + ZOOM_STEP);
    }
    ui.label(format!("{:.0}%", z * 100.0));
    if ui
        .add_enabled(z > ZOOM_MIN + 0.001, egui::Button::new("A-"))
        .on_hover_text("Smaller (Ctrl -)")
        .clicked()
    {
        set(z - ZOOM_STEP);
    }
    ui.label("Text size:");
}

/// "How to get your free API keys" help section on the Settings tab.
fn api_key_help(ui: &mut egui::Ui, have_av: bool, have_cg: bool) {
    let key_state = |ui: &mut egui::Ui, name: &str, have: bool| {
        ui.horizontal(|ui| {
            ui.label(format!("{name}:"));
            if have {
                ui.colored_label(GREEN, "key entered");
            } else {
                ui.colored_label(RED, "no key yet");
            }
        });
    };
    key_state(ui, "Alpha Vantage (stocks)", have_av);
    key_state(ui, "CoinGecko (crypto)", have_cg);
    ui.add_space(6.0);

    egui::CollapsingHeader::new("How to get your free API keys")
        .default_open(!(have_av && have_cg))
        .show(ui, |ui| {
            ui.label(
                "This app gets prices from two free services. Each person who uses the app \
                 needs their own keys. Both are free and don't need a credit card.",
            );
            ui.add_space(8.0);

            ui.strong("1. Alpha Vantage: stock prices");
            ui.horizontal_wrapped(|ui| {
                ui.label("Open");
                ui.hyperlink_to(
                    "alphavantage.co/support/#api-key",
                    "https://www.alphavantage.co/support/#api-key",
                );
            });
            ui.label("Fill in the short form (what describes you, organization, email) and click GET FREE API KEY.");
            ui.label("Your key appears on the page right away. Copy it.");
            ui.label("Paste it into the Alpha Vantage box above, then click Save settings.");
            ui.label(
                egui::RichText::new(
                    "Free limit: 25 requests a day and 5 a minute. Each stock symbol uses one request \
                     per fetch, which is why the app waits between symbols.",
                )
                .weak(),
            );
            ui.add_space(8.0);

            ui.strong("2. CoinGecko: crypto prices");
            ui.horizontal_wrapped(|ui| {
                ui.label("Open");
                ui.hyperlink_to(
                    "coingecko.com/en/api/pricing",
                    "https://www.coingecko.com/en/api/pricing",
                );
                ui.label("and choose the free Demo plan.");
            });
            ui.label("Create a free CoinGecko account (or sign in) and confirm your email if asked.");
            ui.label("Open your Developer Dashboard and click to add a new API key.");
            ui.label("Copy the key, paste it into the CoinGecko box above, then click Save settings.");
            ui.label(
                egui::RichText::new(
                    "Free limit: 10,000 requests a month and 100 a minute. One fetch covers your \
                     whole crypto list, so auto-refresh every 5 minutes or slower stays under the limit.",
                )
                .weak(),
            );
            ui.add_space(8.0);

            ui.strong("Tips");
            ui.label("- Make sure you copy a Demo key from CoinGecko, not a Pro key; Pro keys won't work here.");
            ui.label("- Treat your keys like passwords: don't post them or share them.");
            ui.label("- If a fetch says the key is missing or invalid, paste it again with no extra spaces and click Save settings.");
            ui.label("- If stocks stop with an Alpha Vantage message, you've used today's 25 requests. It resets the next day.");
            ui.label("- Websites change: if a page looks different from these steps, look for \"API key\" or \"Developer\" on the site.");
        });
}

/// The icon shown in the title bar and taskbar while the app is running.
fn app_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}

/// Decode the embedded V-tech logo into a texture (None if it can't be decoded).
fn load_logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/logo.png")).ok()?;
    let img = egui::ColorImage::from_rgba_unmultiplied(
        [icon.width as usize, icon.height as usize],
        &icon.rgba,
    );
    Some(ctx.load_texture("vtech-logo", img, egui::TextureOptions::LINEAR))
}
