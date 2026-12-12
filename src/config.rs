//! Settings, watchlists and holdings, saved as JSON in the user's own profile folder
//! (Windows: %APPDATA%\PortfolioManagement), so sharing the .exe never shares anyone's keys.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// What you own of one symbol. cost_basis is the TOTAL you paid (not per share).
#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq)]
#[serde(default)]
pub struct Holding {
    pub shares: f64,
    pub cost_basis: f64,
}

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default)]
pub struct Config {
    pub alpha_vantage_key: String,
    pub coingecko_key: String,
    pub stocks: Vec<String>,
    pub crypto: Vec<String>,
    /// Auto-refresh interval in minutes (0 = off).
    pub stock_refresh_mins: u32,
    pub crypto_refresh_mins: u32,
    pub stock_holdings: HashMap<String, Holding>,
    pub crypto_holdings: HashMap<String, Holding>,
    /// Interface size (1.0 = 100%). 0 in older settings files means 100%.
    pub zoom: f32,
    /// Last window size in screen pixels at 100% (0 = use the default size).
    pub window_w: f32,
    pub window_h: f32,
    /// Optional link to the V-tech Personal Finance workbook (off unless the user turns it on).
    pub finance_link_enabled: bool,
    /// Full path of the Personal Finance .xlsx workbook.
    pub finance_workbook: String,
    /// Full path of gridcraft-cli.exe (empty = the default install location).
    pub gridcraft_cli: String,
    /// Sheet-protection password of the workbook (empty = the template's default).
    pub finance_password: String,
    /// GridCraft's control port, used to update the workbook while it's open (0 = 7979).
    pub gridcraft_port: u16,
    /// false (the default) = after a successful send, open the workbook in GridCraft and
    /// close Portfolio Management; true = stay open.
    pub finance_stay_open: bool,
}

const FILE_NAME: &str = "portfolio_management_config.json";
const DIR_NAME: &str = "PortfolioManagement";
// Names used before the app was renamed from "Market Watch".
const OLD_FILE_NAME: &str = "market_watch_config.json";
const OLD_DIR_NAME: &str = "MarketWatch";

/// Folder the program itself lives in (where the very first versions kept the settings).
fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// %APPDATA% on Windows, ~/.config on Mac/Linux.
fn base_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

/// Per-user settings folder: %APPDATA%\PortfolioManagement on Windows.
pub fn data_dir() -> PathBuf {
    let dir = match base_dir() {
        Some(b) => b.join(DIR_NAME),
        None => exe_dir(),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn path() -> PathBuf {
    data_dir().join(FILE_NAME)
}

/// Bring settings over from older versions (renamed app / old location) once.
fn migrate_old_settings() {
    let new = path();
    if new.exists() {
        return;
    }
    let mut candidates = Vec::new();
    if let Some(b) = base_dir() {
        candidates.push(b.join(OLD_DIR_NAME).join(OLD_FILE_NAME));
    }
    candidates.push(exe_dir().join(OLD_FILE_NAME));
    for old in candidates {
        if old.exists() && std::fs::copy(&old, &new).is_ok() {
            return;
        }
    }
}

impl Config {
    pub fn load() -> Self {
        migrate_old_settings();
        std::fs::read_to_string(path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| Config {
                // Example watchlists for the first run. Kept to 5 stocks because
                // free Alpha Vantage keys allow 25 requests a day.
                stocks: ["AAPL", "MSFT", "GOOGL", "AMZN", "NVDA"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                crypto: ["BTC", "ETH", "SOL", "XRP", "DOGE"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                ..Default::default()
            })
    }

    pub fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(path(), text).map_err(|e| e.to_string())
    }
}
