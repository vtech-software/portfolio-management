//! Optional link to the V-tech Personal Finance workbook (a GridCraft .xlsx file).
//!
//! When the user turns it on in Settings, "Send snapshot to workbook" writes the
//! current holdings and prices into the workbook:
//!
//! - `Quotes`      : cleared and rewritten (one row per holding)
//! - `SnapHistory` : one row added (totals)
//! - `SnapDetail`  : one row added per holding
//!
//! Two ways of writing, chosen automatically:
//!
//! - **Live**: the workbook is open in GridCraft and GridCraft was started with its control
//!   port (`gridcraft --control 7979`). The same commands run inside that window
//!   (`gridcraft-cli send <port> engine.execute ...`) and the workbook is saved in place.
//! - **File**: otherwise the file on disk is updated with `gridcraft-cli run`. The workbook
//!   must be closed in GridCraft for this (the app asks the user to make sure).
//!
//! The exact layout is in templates\Personal-Finance\Docs\Workbook-Link-Spec.md
//! (Layout Version 1). Nothing here runs unless the user has opted in.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The workbook layout this version of the app knows how to write.
pub const LAYOUT_VERSION: u32 = 1;
/// Password the Personal Finance template ships with (the user can change it in Settings).
pub const DEFAULT_PASSWORD: &str = "VTech-PF-2027";
/// Where GridCraft installs its command-line tool on Windows.
pub const DEFAULT_CLI: &str = r"C:\Program Files\ArtCraft\GridCraft\gridcraft-cli.exe";
/// GridCraft's control port when started with the "GridCraft (Claude)" shortcut.
pub const DEFAULT_PORT: u16 = 7979;
/// Rows available on the Quotes sheet (7..=506).
const MAX_QUOTE_ROWS: usize = 500;
/// Rows per range.setValues command (keeps each command line well under Windows' limit).
const ROWS_PER_BATCH: usize = 40;
/// How many dated backups to keep next to the workbook.
const KEEP_BACKUPS: usize = 10;

/// Reads the three layout markers as "version|snapRow|detailRow".
const MARKERS_FORMULA: &str =
    r#"=IFERROR(PF_LayoutVersion,0)&"|"&IFERROR(PF_SnapNextRow,0)&"|"&IFERROR(PF_DetailNextRow,0)"#;

/// One holding as it goes into the workbook.
#[derive(Clone)]
pub struct SnapRow {
    /// "Stock" or "Crypto"
    pub kind: &'static str,
    pub symbol: String,
    pub name: String,
    pub qty: f64,
    pub cost: f64,
    pub price: f64,
    /// Day change for stocks, 24 h change for crypto, as a fraction (0.0123 = 1.23%).
    pub day_pct: Option<f64>,
    /// When this price was fetched (spreadsheet date number).
    pub as_of: f64,
}

impl SnapRow {
    pub fn value(&self) -> f64 {
        self.qty * self.price
    }
    pub fn gain(&self) -> f64 {
        self.value() - self.cost
    }
}

/// Everything one "Send snapshot" writes.
pub struct Snapshot {
    /// When the snapshot was taken (spreadsheet date number, local time).
    pub taken: f64,
    pub rows: Vec<SnapRow>,
}

impl Snapshot {
    fn totals(&self, kind: &str) -> (f64, f64) {
        self.rows
            .iter()
            .filter(|r| r.kind == kind)
            .fold((0.0, 0.0), |(v, c), r| (v + r.value(), c + r.cost))
    }

    fn count(&self, kind: &str) -> usize {
        self.rows.iter().filter(|r| r.kind == kind).count()
    }
}

/// What the app needs to know to reach the workbook.
#[derive(Clone)]
pub struct Target {
    pub cli: PathBuf,
    pub workbook: PathBuf,
    pub password: String,
    pub port: u16,
}

impl Target {
    pub fn new(cli: &str, workbook: &str, password: &str, port: u16) -> Self {
        let cli = if cli.trim().is_empty() {
            DEFAULT_CLI
        } else {
            cli.trim()
        };
        let password = if password.is_empty() {
            DEFAULT_PASSWORD
        } else {
            password
        };
        Target {
            cli: PathBuf::from(cli),
            workbook: PathBuf::from(workbook.trim()),
            password: password.to_string(),
            port: if port == 0 { DEFAULT_PORT } else { port },
        }
    }

    pub fn file_name(&self) -> String {
        self.workbook
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| "the workbook".into())
    }

    fn check_files(&self) -> Result<(), String> {
        if self.workbook.as_os_str().is_empty() {
            return Err("Choose your Personal Finance workbook on the Settings tab first.".into());
        }
        if !self.workbook.is_file() {
            return Err(format!(
                "Can't find the workbook at {}. Choose it again on the Settings tab.",
                self.workbook.display()
            ));
        }
        if !self.cli.is_file() {
            return Err(format!(
                "Can't find GridCraft's command-line tool at {}. Is GridCraft installed? \
                 You can point to gridcraft-cli.exe on the Settings tab.",
                self.cli.display()
            ));
        }
        Ok(())
    }
}

/// How a snapshot will be written.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// Open in GridCraft (with the control port): update that window and save it.
    /// `dirty` = it has unsaved changes the save will also keep.
    Live { doc: u64, dirty: bool },
    /// Update the file on disk (the workbook must be closed in GridCraft).
    File,
}

// ------------------------------------------------------------------ public actions

/// Is the workbook open in a GridCraft window we can reach? Quick: when GridCraft isn't
/// running with its control port there's no token file and this returns at once.
pub fn detect(t: &Target) -> Mode {
    if t.check_files().is_err() || !token_file(t.port).is_file() {
        return Mode::File;
    }
    let Ok(list) = live(t, "window.list", json!({})) else {
        return Mode::File;
    };
    let want_name = t.file_name();
    let Some(windows) = list.as_array() else {
        return Mode::File;
    };
    for w in windows {
        let title = w["title"].as_str().unwrap_or("");
        // A workbook's second window is titled "Name.xlsx:2".
        let base = match title.rsplit_once(':') {
            Some((b, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => b,
            _ => title,
        };
        if !base.eq_ignore_ascii_case(&want_name) {
            continue;
        }
        let Some(doc) = w["doc"].as_u64() else {
            continue;
        };
        if live(t, "window.activate", json!({ "doc": doc })).is_err() {
            continue;
        }
        let path = live(
            t,
            "formulas.evaluate",
            json!({ "formula": "=CELL(\"filename\",Start!A1)" }),
        )
        .ok()
        .and_then(|v| v.as_str().and_then(path_from_cell_filename));
        if let Some(p) = path {
            if same_path(&p, &t.workbook) {
                return Mode::Live {
                    doc,
                    dirty: w["dirty"].as_bool().unwrap_or(false),
                };
            }
        }
    }
    Mode::File
}

/// "Check link": confirms GridCraft and the workbook layout. Returns a friendly status.
pub fn check(t: &Target) -> Result<String, String> {
    t.check_files()?;
    let mode = detect(t);
    let info = match mode {
        Mode::Live { doc, .. } => read_markers_live(t, doc)?,
        Mode::File => read_markers_file(t)?,
    };
    let how = match mode {
        Mode::Live { .. } => {
            "It's open in GridCraft, so snapshots will update it right there and save it."
        }
        Mode::File => {
            "It isn't open in a GridCraft window started with the control shortcut, so \
             snapshots will update the file: close it in GridCraft before sending."
        }
    };
    Ok(format!(
        "Link OK: workbook layout version {}, {} snapshot(s) sent so far. {how}",
        info.version,
        info.snap_next_row.saturating_sub(2)
    ))
}

/// "Send snapshot to workbook": backup, then write Quotes / SnapHistory / SnapDetail.
pub fn send(t: &Target, snap: &Snapshot, mode: Mode) -> Result<String, String> {
    t.check_files()?;
    if snap.rows.is_empty() {
        return Err(
            "Nothing to send yet: fetch prices and enter Shares/Quantity for at least one holding."
                .into(),
        );
    }
    if snap.rows.len() > MAX_QUOTE_ROWS {
        return Err(format!(
            "The workbook has room for {MAX_QUOTE_ROWS} holdings; you have {}.",
            snap.rows.len()
        ));
    }
    match mode {
        Mode::Live { doc, .. } => send_live(t, snap, doc),
        Mode::File => send_file(t, snap),
    }
}

fn done_message(snap: &Snapshot, how: &str, backup: &Path) -> String {
    format!(
        "Snapshot sent ({how}): {} stock(s), {} crypto, total {}. Backup: {}.",
        snap.count("Stock"),
        snap.count("Crypto"),
        crate::api::money(snap.rows.iter().map(|r| r.value()).sum()),
        backup
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    )
}

/// Workbook closed: rewrite the file with `gridcraft-cli run`.
fn send_file(t: &Target, snap: &Snapshot) -> Result<String, String> {
    let before = read_markers_file(t)?;
    let backup = backup(&t.workbook)?;
    let cmds = build_commands(
        snap,
        &t.password,
        before.snap_next_row,
        before.detail_next_row,
    );
    let mut script =
        String::from("# Written by Portfolio Management (Personal Finance snapshot)\n");
    for c in &cmds {
        script.push_str(&c.to_string());
        script.push('\n');
    }
    let script_path =
        std::env::temp_dir().join(format!("pm-finance-snapshot-{}.jsonl", std::process::id()));
    std::fs::write(&script_path, script)
        .map_err(|e| format!("Couldn't write the temporary script: {e}"))?;
    let out = run_cli(
        &t.cli,
        &[
            "run".as_ref(),
            "--in".as_ref(),
            t.workbook.as_os_str(),
            "--script".as_ref(),
            script_path.as_os_str(),
            "--out".as_ref(),
            t.workbook.as_os_str(),
            "--quiet".as_ref(),
        ],
    );
    let _ = std::fs::remove_file(&script_path);
    let out = out?;
    if !out.ok {
        return Err(format!(
            "GridCraft couldn't update the workbook ({}). Your workbook was backed up to {} \
             before the attempt. If you changed the sheet password, update it on the Settings tab.",
            out.message(),
            backup.display()
        ));
    }
    let after = read_markers_file(t)?;
    verify_grew(&before, &after, &backup)?;
    Ok(done_message(snap, "file updated", &backup))
}

/// Workbook open in GridCraft: run the same commands in that window, then save it.
fn send_live(t: &Target, snap: &Snapshot, doc: u64) -> Result<String, String> {
    let before = read_markers_live(t, doc)?;
    // Back up the last saved copy on disk before changing anything.
    let backup = backup(&t.workbook)?;
    let cmds = build_commands(
        snap,
        &t.password,
        before.snap_next_row,
        before.detail_next_row,
    );
    for (i, c) in cmds.iter().enumerate() {
        let id = c["command"].as_str().unwrap_or("");
        // Re-select the workbook before each sheet, in case another window was clicked.
        if id == "sheet.activate" {
            live(t, "window.activate", json!({ "doc": doc })).map_err(|e| {
                format!("Lost track of the workbook window in GridCraft ({e}). Nothing was saved.")
            })?;
        }
        if let Err(e) = live(t, id, c["params"].clone()) {
            relock_live(t, doc);
            return Err(format!(
                "GridCraft stopped at step {} of {} ({id}: {e}). The workbook was NOT saved: \
                 in GridCraft, close it without saving to discard the partial update. \
                 Backup: {}",
                i + 1,
                cmds.len(),
                backup.display()
            ));
        }
    }
    live(t, "window.activate", json!({ "doc": doc }))
        .and_then(|_| live(t, "file.save", json!({})))
        .map_err(|e| {
            format!(
                "The workbook was updated in GridCraft but couldn't be saved ({e}). \
                 Save it in GridCraft (Ctrl+S)."
            )
        })?;
    let after = read_markers_live(t, doc)?;
    verify_grew(&before, &after, &backup)?;
    Ok(done_message(
        snap,
        "updated in GridCraft and saved",
        &backup,
    ))
}

/// After a successful send: show the workbook in GridCraft.
/// - Already open (live): bring that workbook forward.
/// - GridCraft running with its control port: ask it to open the file.
/// - Otherwise: start GridCraft with the workbook and the control port,
///   so the next snapshot can update it live.
pub fn open_in_gridcraft(t: &Target, mode: Mode) -> Result<String, String> {
    if let Mode::Live { doc, .. } = mode {
        live(t, "window.activate", json!({ "doc": doc }))?;
        let _ = live(t, "sheet.activate", json!({ "sheet": "Start" }));
        return Ok("It's open in GridCraft.".into());
    }
    if token_file(t.port).is_file() {
        let path = t.workbook.display().to_string();
        if live(t, "file.open", json!({ "path": path })).is_ok() {
            return Ok("Opened it in GridCraft.".into());
        }
    }
    let exe = t
        .cli
        .parent()
        .map(|d| d.join("gridcraft.exe"))
        .filter(|p| p.is_file())
        .ok_or_else(|| format!("Can't find gridcraft.exe next to {}.", t.cli.display()))?;
    Command::new(&exe)
        .arg(&t.workbook)
        .arg("--control")
        .arg(t.port.to_string())
        .spawn()
        .map_err(|e| format!("Couldn't start GridCraft: {e}"))?;
    Ok("Opening it in GridCraft.".into())
}

/// After a failed live update, try to lock the three data sheets again (best effort).
fn relock_live(t: &Target, doc: u64) {
    for sheet in ["Quotes", "SnapHistory", "SnapDetail"] {
        let _ = live(t, "window.activate", json!({ "doc": doc }));
        let _ = live(t, "sheet.activate", json!({ "sheet": sheet }));
        let _ = live(
            t,
            "review.protectSheet",
            json!({ "password": t.password.as_str() }),
        );
    }
}

fn verify_grew(before: &Markers, after: &Markers, backup: &Path) -> Result<(), String> {
    if after.snap_next_row != before.snap_next_row + 1 {
        return Err(format!(
            "The workbook was written, but the snapshot history didn't grow as expected \
             (row {} -> {}). Check the SnapHistory sheet. Backup: {}",
            before.snap_next_row,
            after.snap_next_row,
            backup.display()
        ));
    }
    Ok(())
}

// ------------------------------------------------------------------ the commands

/// GridCraft commands that write the snapshot (same list for both modes).
fn build_commands(snap: &Snapshot, password: &str, snap_row: u32, detail_row: u32) -> Vec<Value> {
    let mut cmds: Vec<Value> = Vec::new();
    let mut cmd = |id: &str, params: Value| cmds.push(json!({ "command": id, "params": params }));
    let unlock = json!({ "password": password });
    let lock = json!({ "password": password });

    let (sv, sc) = snap.totals("Stock");
    let (cv, cc) = snap.totals("Crypto");
    let (tv, tc) = (sv + cv, sc + cc);
    let tg = tv - tc;
    let tg_pct = if tc > 0.0 { json!(tg / tc) } else { json!("") };
    let status = format!(
        "OK - {} stock(s), {} crypto",
        snap.count("Stock"),
        snap.count("Crypto")
    );

    // --- Quotes: clear and rewrite
    cmd("sheet.activate", json!({ "sheet": "Quotes" }));
    cmd("review.unprotectSheet", unlock.clone());
    cmd("edit.clearContents", json!({ "range": "A7:K506" }));
    cmd(
        "range.setValues",
        json!({ "range": "B3", "parse": false, "values": [[snap.taken], [status]] }),
    );
    let quote_rows: Vec<Value> = snap
        .rows
        .iter()
        .map(|r| {
            json!([
                r.kind,
                r.symbol,
                r.name,
                r.qty,
                r.cost,
                r.price,
                opt_num(r.day_pct),
                r.value(),
                r.gain(),
                if r.cost > 0.0 {
                    json!(r.gain() / r.cost)
                } else {
                    json!("")
                },
                r.as_of
            ])
        })
        .collect();
    for (i, chunk) in quote_rows.chunks(ROWS_PER_BATCH).enumerate() {
        cmd(
            "range.setValues",
            json!({
                "range": format!("A{}", 7 + i * ROWS_PER_BATCH),
                "parse": false,
                "values": chunk
            }),
        );
    }
    cmd("review.protectSheet", lock.clone());

    // --- SnapHistory: one row of totals
    cmd("sheet.activate", json!({ "sheet": "SnapHistory" }));
    cmd("review.unprotectSheet", unlock.clone());
    cmd(
        "range.setValues",
        json!({
            "range": format!("A{snap_row}"),
            "parse": false,
            "values": [[snap.taken, sv, sc, cv, cc, tv, tc, tg, tg_pct]]
        }),
    );
    cmd("review.protectSheet", lock.clone());

    // --- SnapDetail: one row per holding
    cmd("sheet.activate", json!({ "sheet": "SnapDetail" }));
    cmd("review.unprotectSheet", unlock);
    let detail_rows: Vec<Value> = snap
        .rows
        .iter()
        .map(|r| {
            json!([
                snap.taken,
                r.kind,
                r.symbol,
                r.qty,
                r.price,
                r.value(),
                r.cost,
                r.gain()
            ])
        })
        .collect();
    for (i, chunk) in detail_rows.chunks(ROWS_PER_BATCH).enumerate() {
        cmd(
            "range.setValues",
            json!({
                "range": format!("A{}", detail_row as usize + i * ROWS_PER_BATCH),
                "parse": false,
                "values": chunk
            }),
        );
    }
    cmd("review.protectSheet", lock);

    // Leave the workbook showing its Start page.
    cmd("sheet.activate", json!({ "sheet": "Start" }));
    cmds
}

fn opt_num(x: Option<f64>) -> Value {
    match x {
        Some(v) if v.is_finite() => json!(v),
        _ => json!(""),
    }
}

// ------------------------------------------------------------------ reading the markers

struct Markers {
    version: u32,
    snap_next_row: u32,
    detail_next_row: u32,
}

/// Reads the markers from the file on disk (`gridcraft-cli eval`).
fn read_markers_file(t: &Target) -> Result<Markers, String> {
    let out = run_cli(
        &t.cli,
        &[
            "eval".as_ref(),
            MARKERS_FORMULA.as_ref(),
            "--in".as_ref(),
            t.workbook.as_os_str(),
        ],
    )?;
    if !out.ok {
        return Err(format!(
            "GridCraft couldn't read the workbook ({}). Is it a Personal Finance workbook?",
            out.message()
        ));
    }
    markers_from_text(&out.stdout)
}

/// Reads the markers from the open window (including any unsaved changes).
fn read_markers_live(t: &Target, doc: u64) -> Result<Markers, String> {
    live(t, "window.activate", json!({ "doc": doc }))
        .map_err(|e| format!("Couldn't reach the workbook window in GridCraft ({e})."))?;
    let v = live(
        t,
        "formulas.evaluate",
        json!({ "formula": MARKERS_FORMULA }),
    )
    .map_err(|e| format!("GridCraft couldn't read the workbook ({e})."))?;
    markers_from_text(&v.to_string())
}

fn markers_from_text(text: &str) -> Result<Markers, String> {
    let nums = parse_triplet(text).ok_or_else(|| {
        format!(
            "Couldn't understand GridCraft's reply: {}",
            text.trim().chars().take(200).collect::<String>()
        )
    })?;
    let m = Markers {
        version: nums[0],
        snap_next_row: nums[1],
        detail_next_row: nums[2],
    };
    if m.version == 0 {
        return Err(
            "That file doesn't look like a V-tech Personal Finance workbook (no layout marker). \
             Choose Personal-Finance-YYYY.xlsx on the Settings tab."
                .into(),
        );
    }
    if m.version != LAYOUT_VERSION {
        return Err(format!(
            "The workbook uses layout version {}, but this version of Portfolio Management \
             writes version {LAYOUT_VERSION}. Nothing was changed.",
            m.version
        ));
    }
    if m.snap_next_row < 2 || m.detail_next_row < 2 {
        return Err("The workbook's snapshot markers look wrong. Nothing was changed.".into());
    }
    Ok(m)
}

/// Finds "a|b|c" (three whole numbers) anywhere in the text, tolerating quotes or JSON around it.
fn parse_triplet(text: &str) -> Option<[u32; 3]> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || !chars[i - 1].is_ascii_digit()) {
            let mut vals = [0u32; 3];
            let mut j = i;
            let mut ok = true;
            for (k, slot) in vals.iter_mut().enumerate() {
                let start = j;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j == start {
                    ok = false;
                    break;
                }
                let s: String = chars[start..j].iter().collect();
                match s.parse::<u32>() {
                    Ok(v) => *slot = v,
                    Err(_) => {
                        ok = false;
                        break;
                    }
                }
                if k < 2 {
                    if j < chars.len() && chars[j] == '|' {
                        j += 1;
                    } else {
                        ok = false;
                        break;
                    }
                }
            }
            // The last number must not run straight into a decimal point or more digits.
            if ok && !(j < chars.len() && (chars[j] == '.' || chars[j].is_ascii_digit())) {
                return Some(vals);
            }
        }
        i += 1;
    }
    None
}

/// "C:\dir\[Book.xlsx]Sheet" -> C:\dir\Book.xlsx
fn path_from_cell_filename(s: &str) -> Option<PathBuf> {
    let open = s.find('[')?;
    let close = s[open..].find(']')? + open;
    let dir = &s[..open];
    let name = &s[open + 1..close];
    if name.is_empty() {
        return None;
    }
    Some(Path::new(dir).join(name))
}

/// Same file? Compares case-insensitively with either slash (Windows paths).
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        p.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            .to_lowercase()
    };
    norm(a) == norm(b)
}

// ------------------------------------------------------------------ backups

/// Copies the workbook to Backups\<name>-YYYYMMDD-HHMMSS.xlsx and keeps the newest few.
fn backup(workbook: &Path) -> Result<PathBuf, String> {
    let dir = workbook
        .parent()
        .map(|p| p.join("Backups"))
        .ok_or("The workbook path has no folder.")?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Couldn't create the Backups folder {}: {e}", dir.display()))?;
    let stem = workbook
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "workbook".into());
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let dest = dir.join(format!("{stem}-{stamp}.xlsx"));
    std::fs::copy(workbook, &dest)
        .map_err(|e| format!("Couldn't back up the workbook to {}: {e}", dest.display()))?;
    prune_backups(&dir, &stem);
    Ok(dest)
}

/// Deletes all but the newest KEEP_BACKUPS backups of this workbook (names sort by time).
fn prune_backups(dir: &Path, stem: &str) {
    let prefix = format!("{stem}-");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut names: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                let n = n.to_string_lossy();
                n.starts_with(&prefix) && n.ends_with(".xlsx")
            })
        })
        .collect();
    names.sort();
    if names.len() > KEEP_BACKUPS {
        for old in &names[..names.len() - KEEP_BACKUPS] {
            let _ = std::fs::remove_file(old);
        }
    }
}

// ------------------------------------------------------------------ running gridcraft-cli

struct CliOutput {
    ok: bool,
    stdout: String,
    stderr: String,
}

impl CliOutput {
    fn message(&self) -> String {
        let s = if self.stderr.trim().is_empty() {
            self.stdout.trim()
        } else {
            self.stderr.trim()
        };
        let s = s.trim_start_matches("gridcraft-cli:").trim();
        let s: String = s.chars().take(300).collect();
        if s.is_empty() {
            "no details".into()
        } else {
            s
        }
    }
}

fn run_cli(cli: &Path, args: &[&std::ffi::OsStr]) -> Result<CliOutput, String> {
    let mut c = Command::new(cli);
    c.args(args);
    #[cfg(windows)]
    {
        // Don't flash a console window when the app runs the tool.
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    let out = c
        .output()
        .map_err(|e| format!("Couldn't start {}: {e}", cli.display()))?;
    Ok(CliOutput {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

/// One command in the running GridCraft app (`gridcraft-cli send <port> engine.execute`).
/// Returns the command's JSON result (null when it returns nothing).
fn live(t: &Target, command: &str, params: Value) -> Result<Value, String> {
    let request = json!({ "command": command, "params": params }).to_string();
    let port = t.port.to_string();
    let out = run_cli(
        &t.cli,
        &[
            "send".as_ref(),
            port.as_ref(),
            "engine.execute".as_ref(),
            request.as_ref(),
        ],
    )?;
    if !out.ok {
        return Err(out.message());
    }
    let text = out.stdout.trim();
    if text.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
}

/// The token file GridCraft writes when started with `--control <port>`.
fn token_file(port: u16) -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".gridcraft")
        .join(format!("control-{port}.token"))
}

// ------------------------------------------------------------------ dates

/// Local time as a spreadsheet date number (days since 1899-12-30, with the time as a fraction).
pub fn now_serial() -> f64 {
    let now = chrono::Local::now().naive_local();
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .expect("valid base date");
    (now - base).num_milliseconds() as f64 / 86_400_000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n_stocks: usize) -> Snapshot {
        let mut rows: Vec<SnapRow> = (0..n_stocks)
            .map(|i| SnapRow {
                kind: "Stock",
                symbol: format!("S{i}"),
                name: String::new(),
                qty: 10.0,
                cost: 1500.0,
                price: 210.0,
                day_pct: Some(0.01),
                as_of: 46368.4,
            })
            .collect();
        rows.push(SnapRow {
            kind: "Crypto",
            symbol: "BTC".into(),
            name: "Bitcoin".into(),
            qty: 0.05,
            cost: 0.0,
            price: 95000.0,
            day_pct: None,
            as_of: 46368.4,
        });
        Snapshot {
            taken: 46368.5,
            rows,
        }
    }

    #[test]
    fn triplet_plain_and_wrapped() {
        assert_eq!(parse_triplet("1|2|2\n"), Some([1, 2, 2]));
        assert_eq!(parse_triplet("\"1|15|240\""), Some([1, 15, 240]));
        assert_eq!(parse_triplet("{\"value\":\"1|3|5\"}"), Some([1, 3, 5]));
        assert_eq!(parse_triplet("result: 0|0|0"), Some([0, 0, 0]));
        assert_eq!(parse_triplet("#NAME?"), None);
        assert_eq!(parse_triplet("1|2"), None);
    }

    #[test]
    fn commands_lock_unlock_and_totals() {
        let cmds = build_commands(&sample(1), "pw", 7, 20);
        let ids: Vec<&str> = cmds
            .iter()
            .map(|v| v["command"].as_str().unwrap())
            .collect();
        assert_eq!(ids.first(), Some(&"sheet.activate"));
        assert_eq!(ids.last(), Some(&"sheet.activate"));
        assert_eq!(
            ids.iter()
                .filter(|i| **i == "review.unprotectSheet")
                .count(),
            3
        );
        assert_eq!(
            ids.iter().filter(|i| **i == "review.protectSheet").count(),
            3
        );
        // History row (A7 here because snap_row = 7): total value = 2100 + 4750
        let hist = cmds
            .iter()
            .find(|v| v["params"]["range"] == "A7" && v["params"]["values"][0][0] == 46368.5)
            .unwrap();
        assert_eq!(hist["params"]["values"][0][5], 6850.0);
        assert!(cmds.iter().any(|v| v["params"]["range"] == "A20"));
    }

    #[test]
    fn rows_are_batched_and_lines_stay_short() {
        // 99 stocks + 1 coin = 100 rows -> Quotes A7, A47, A87 and SnapDetail A2, A42, A82
        let cmds = build_commands(&sample(99), "pw", 2, 2);
        let ranges: Vec<String> = cmds
            .iter()
            .filter(|v| v["command"] == "range.setValues")
            .map(|v| v["params"]["range"].as_str().unwrap().to_string())
            .collect();
        for r in ["A7", "A47", "A87", "A42", "A82"] {
            assert!(ranges.contains(&r.to_string()), "missing {r} in {ranges:?}");
        }
        let longest = cmds.iter().map(|c| c.to_string().len()).max().unwrap();
        assert!(longest < 12_000, "longest command is {longest} chars");
    }

    #[test]
    fn cell_filename_parsing() {
        let p = path_from_cell_filename(
            r"C:\vtech-software\templates\Personal-Finance\Workbook\[Personal-Finance-2027.xlsx]Start",
        )
        .unwrap();
        assert!(p.to_string_lossy().ends_with("Personal-Finance-2027.xlsx"));
        assert!(path_from_cell_filename("no brackets").is_none());
        assert!(same_path(
            Path::new("C:/A/b.xlsx"),
            Path::new(r"c:\a\B.xlsx")
        ));
    }

    #[test]
    fn serial_is_sane() {
        let s = now_serial();
        assert!(s > 45000.0 && s < 80000.0);
    }
}
