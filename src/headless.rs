//! Command-line "update only" mode, for the Jarvis assistant (or Task Scheduler).
//!
//!   portfolio-management.exe --update                  fetch prices, write the status snapshot, exit
//!   portfolio-management.exe --update --out C:\x.json  also write a copy there
//!   portfolio-management.exe --update --no-stocks      crypto only (fast, saves Alpha Vantage calls)
//!   portfolio-management.exe --update --no-crypto      stocks only
//!
//! No window opens. Only symbols you hold (Shares / Quantity above 0) are fetched, so a run
//! uses as few of the 25 daily Alpha Vantage requests as possible. If a price can't be fetched,
//! the one from the previous snapshot is reused and marked "stale".
//!
//! The snapshot goes to %APPDATA%\PortfolioManagement\status\portfolio.json (plus --out).
//! A one-line JSON summary is printed, and each run is logged to
//! %APPDATA%\PortfolioManagement\update.log.
//!
//! Exit codes: 0 everything updated, 1 some prices are stale or missing, 2 nothing could be fetched.
//! This mode never changes your settings, so it is safe while the app is also open.

use crate::api::{self, StockError};
use crate::config::{self, Config, Holding};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub const SCHEMA: u32 = 1;

const USAGE: &str = "Portfolio Management - update only mode\n\
\n\
  portfolio-management.exe --update [--out FILE] [--no-stocks] [--no-crypto]\n\
\n\
Fetches prices for the symbols you hold, writes the status snapshot and exits.\n\
Exit codes: 0 ok, 1 some prices stale or missing, 2 nothing fetched.";

pub fn wants_headless() -> bool {
    std::env::args().skip(1).any(|a| a == "--update")
}

struct Opts {
    out: Option<PathBuf>,
    stocks: bool,
    crypto: bool,
}

fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        out: None,
        stocks: true,
        crypto: true,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--update" => {}
            "--no-stocks" => o.stocks = false,
            "--no-crypto" => o.crypto = false,
            "--out" => {
                o.out = Some(PathBuf::from(
                    it.next().ok_or("--out needs a file path")?,
                ))
            }
            "--help" | "-h" => return Err(USAGE.to_string()),
            other => return Err(format!("Unknown option {other}\n\n{USAGE}")),
        }
    }
    Ok(o)
}

/// One holding as it goes into the snapshot.
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub kind: &'static str,
    pub symbol: String,
    pub name: String,
    pub qty: f64,
    pub cost: f64,
    pub price: Option<f64>,
    /// Price change per share / coin: today for stocks, last 24 h for crypto.
    pub change: Option<f64>,
    pub price_time: Option<String>,
    /// Stocks: the trading day the price is from (it's Friday's on a weekend).
    pub trading_day: Option<String>,
    pub stale: bool,
    pub error: Option<String>,
}

impl Line {
    fn value(&self) -> Option<f64> {
        self.price.map(|p| p * self.qty)
    }
    fn day_change(&self) -> Option<f64> {
        if self.stale {
            return None; // an old price says nothing about today
        }
        self.change.map(|c| c * self.qty)
    }
}

pub fn default_path() -> PathBuf {
    config::data_dir().join("status").join("portfolio.json")
}

fn held(list: &[String], holdings: &HashMap<String, Holding>, kind: &'static str) -> Vec<Line> {
    list.iter()
        .filter_map(|s| {
            let h = holdings.get(s).copied().unwrap_or_default();
            (h.shares > 0.0).then(|| Line {
                kind,
                symbol: s.clone(),
                qty: h.shares,
                cost: h.cost_basis,
                ..Default::default()
            })
        })
        .collect()
}

fn now_local() -> String {
    chrono::Local::now()
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}

/// Prices from the previous snapshot, used when a fetch fails: (kind, SYMBOL) -> line.
fn previous(path: &Path) -> HashMap<(String, String), Value> {
    let mut m = HashMap::new();
    if let Some(v) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    {
        for h in v["holdings"].as_array().into_iter().flatten() {
            if let (Some(k), Some(s)) = (h["kind"].as_str(), h["symbol"].as_str()) {
                m.insert((k.to_string(), s.to_uppercase()), h.clone());
            }
        }
    }
    m
}

fn use_previous(line: &mut Line, prev: &HashMap<(String, String), Value>, why: String) {
    line.error = Some(why);
    if let Some(p) = prev.get(&(line.kind.to_string(), line.symbol.to_uppercase())) {
        if let Some(price) = p["price"].as_f64() {
            line.price = Some(price);
            line.change = None;
            line.stale = true;
            line.price_time = p["price_time"].as_str().map(String::from);
            line.trading_day = p["trading_day"].as_str().map(String::from);
            if line.name.is_empty() {
                line.name = p["name"].as_str().unwrap_or("").to_string();
            }
        }
    }
}

fn round(x: f64, d: i32) -> f64 {
    let f = 10f64.powi(d);
    (x * f).round() / f
}

fn opt(x: Option<f64>, d: i32) -> Value {
    match x {
        Some(v) if v.is_finite() => json!(round(v, d)),
        _ => Value::Null,
    }
}

/// Value, cost, gain and day change for a group of lines (same rules as the app's Total row).
pub fn totals<'a>(lines: impl Iterator<Item = &'a Line>) -> Value {
    let (mut value, mut gain_value, mut gain_cost, mut day, mut day_value) = (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut has_value, mut has_day) = (false, false);
    for l in lines {
        if let Some(v) = l.value() {
            value += v;
            has_value = true;
            if l.cost > 0.0 {
                gain_value += v;
                gain_cost += l.cost;
            }
            if let Some(d) = l.day_change() {
                day += d;
                day_value += v;
                has_day = true;
            }
        }
    }
    let gain = (gain_cost > 0.0).then(|| gain_value - gain_cost);
    let start = day_value - day;
    json!({
        "value": if has_value { opt(Some(value), 2) } else { Value::Null },
        "cost_basis": opt((gain_cost > 0.0).then_some(gain_cost), 2),
        "gain": opt(gain, 2),
        "gain_pct": opt(gain.map(|g| g / gain_cost * 100.0), 2),
        "day_change": if has_day { opt(Some(day), 2) } else { Value::Null },
        "day_change_pct": if has_day && start > 0.0 { opt(Some(day / start * 100.0), 2) } else { Value::Null },
    })
}

fn line_json(l: &Line) -> Value {
    let value = l.value();
    let gain = value.filter(|_| l.cost > 0.0).map(|v| v - l.cost);
    let day_pct = if l.stale {
        None
    } else {
        l.change.zip(l.price).and_then(|(c, p)| {
            let prev = p - c;
            (prev > 0.0).then(|| c / prev * 100.0)
        })
    };
    json!({
        "kind": l.kind,
        "symbol": l.symbol,
        "name": l.name,
        "quantity": l.qty,
        "price": opt(l.price, 6),
        "value": opt(value, 2),
        "cost_basis": opt((l.cost > 0.0).then_some(l.cost), 2),
        "gain": opt(gain, 2),
        "gain_pct": opt(gain.map(|g| g / l.cost * 100.0), 2),
        "day_change": opt(l.day_change(), 2),
        "day_change_pct": opt(day_pct, 2),
        "price_time": l.price_time,
        "trading_day": l.trading_day,
        "stale": l.stale,
        "error": l.error,
    })
}

fn mover(lines: &[Line], best: bool) -> Value {
    let it = lines.iter().filter_map(|l| l.day_change().map(|d| (l, d)));
    let pick = if best {
        it.max_by(|a, b| a.1.total_cmp(&b.1))
    } else {
        it.min_by(|a, b| a.1.total_cmp(&b.1))
    };
    match pick {
        Some((l, d)) if (best && d > 0.0) || (!best && d < 0.0) => {
            json!({"symbol": l.symbol, "kind": l.kind, "day_change": round(d, 2)})
        }
        _ => Value::Null,
    }
}

/// The whole snapshot. Pure, so it can be tested.
pub fn build(lines: &[Line], generated: &str, notes: &[String]) -> Value {
    json!({
        "app": "Portfolio Management",
        "version": env!("CARGO_PKG_VERSION"),
        "schema": SCHEMA,
        "generated_local": generated,
        "notes": "day_change = today for stocks (the latest trading day), last 24 hours for crypto; \
                  stale = the price is from an earlier update because this one failed",
        "totals": {
            "all": totals(lines.iter()),
            "stocks": totals(lines.iter().filter(|l| l.kind == "Stock")),
            "crypto": totals(lines.iter().filter(|l| l.kind == "Crypto")),
        },
        "biggest_gainer_today": mover(lines, true),
        "biggest_loser_today": mover(lines, false),
        "holdings": lines.iter().map(line_json).collect::<Vec<_>>(),
        "problems": notes,
    })
}

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn log(msg: &str) {
    let path = config::data_dir().join("update.log");
    if std::fs::metadata(&path).map_or(false, |m| m.len() > 1_000_000) {
        let _ = std::fs::rename(&path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(
            f,
            "{}  {msg}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );
    }
}

/// Run the update. Returns the process exit code.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse_args(&args) {
        Ok(o) => o,
        Err(msg) => {
            println!("{msg}");
            return 2;
        }
    };
    let started = Instant::now();
    let cfg = Config::load();
    let snap_path = default_path();
    let prev = previous(&snap_path);
    let mut notes: Vec<String> = Vec::new();
    let mut stocks = held(&cfg.stocks, &cfg.stock_holdings, "Stock");
    let mut crypto = held(&cfg.crypto, &cfg.crypto_holdings, "Crypto");
    let mut fetched = 0usize;
    log(&format!(
        "update started: {} stock and {} crypto holdings",
        stocks.len(),
        crypto.len()
    ));

    // ---- crypto: one request covers the whole list
    if opts.crypto && !crypto.is_empty() {
        let key = cfg.coingecko_key.trim();
        let symbols: Vec<String> = crypto.iter().map(|l| l.symbol.clone()).collect();
        let result = if key.is_empty() {
            Err("No CoinGecko key on the Settings tab".to_string())
        } else {
            api::fetch_crypto(&symbols, key)
        };
        let at = now_local();
        match result {
            Ok((rows, _missing)) => {
                for l in crypto.iter_mut() {
                    match rows.iter().find(|r| r.symbol.eq_ignore_ascii_case(&l.symbol)) {
                        Some(r) if r.price.is_some() => {
                            l.price = r.price;
                            l.change = r.change_24h;
                            l.name = r.name.clone();
                            l.price_time = Some(at.clone());
                            fetched += 1;
                        }
                        _ => use_previous(l, &prev, "not found at CoinGecko".into()),
                    }
                }
            }
            Err(e) => {
                notes.push(format!("Crypto: {e}"));
                for l in crypto.iter_mut() {
                    use_previous(l, &prev, e.clone());
                }
            }
        }
    } else {
        for l in crypto.iter_mut() {
            use_previous(l, &prev, "not updated this time (--no-crypto)".into());
        }
    }

    // ---- stocks: one request per symbol, paced for the free Alpha Vantage limit
    if opts.stocks && !stocks.is_empty() {
        let key = cfg.alpha_vantage_key.trim().to_string();
        let mut stop: Option<String> = if key.is_empty() {
            Some("No Alpha Vantage key on the Settings tab".into())
        } else {
            None
        };
        let n = stocks.len();
        for i in 0..n {
            if let Some(why) = &stop {
                let why = why.clone();
                use_previous(&mut stocks[i], &prev, why);
                continue;
            }
            match api::fetch_stock(&stocks[i].symbol, &key) {
                Ok(r) if r.price_num.is_some() => {
                    let l = &mut stocks[i];
                    l.price = r.price_num;
                    l.change = r.change_num;
                    l.trading_day = Some(r.trading_day.clone()).filter(|d| !d.is_empty());
                    l.price_time = Some(now_local());
                    fetched += 1;
                }
                Ok(_) => use_previous(&mut stocks[i], &prev, "no price in the reply".into()),
                Err(StockError::Limit(m)) => {
                    let why = format!("Alpha Vantage limit: {m}");
                    notes.push(why.clone());
                    use_previous(&mut stocks[i], &prev, why.clone());
                    stop = Some(why);
                }
                Err(StockError::Other(m)) => use_previous(&mut stocks[i], &prev, m),
            }
            if i + 1 < n && stop.is_none() {
                thread::sleep(Duration::from_secs(crate::STOCK_DELAY_SECS));
            }
        }
        if key.is_empty() {
            notes.push("Stocks: no Alpha Vantage key on the Settings tab".into());
        }
    } else {
        for l in stocks.iter_mut() {
            use_previous(l, &prev, "not updated this time (--no-stocks)".into());
        }
    }

    let lines: Vec<Line> = stocks.into_iter().chain(crypto).collect();
    let stale: Vec<&str> = lines.iter().filter(|l| l.stale).map(|l| l.symbol.as_str()).collect();
    let missing: Vec<&str> = lines
        .iter()
        .filter(|l| l.price.is_none())
        .map(|l| l.symbol.as_str())
        .collect();
    if !stale.is_empty() {
        notes.push(format!("Old prices used for: {}", stale.join(", ")));
    }
    if !missing.is_empty() {
        notes.push(format!("No price at all for: {}", missing.join(", ")));
    }
    let snap = build(&lines, &now_local(), &notes);
    let text = serde_json::to_string_pretty(&snap).unwrap_or_default();

    let mut written = Vec::new();
    let mut write_err = None;
    for p in std::iter::once(snap_path).chain(opts.out) {
        match write_atomic(&p, &text) {
            Ok(()) => written.push(p.display().to_string()),
            Err(e) => write_err = Some(e),
        }
    }
    let code = if written.is_empty() || (fetched == 0 && !lines.is_empty()) {
        2
    } else if !stale.is_empty() || !missing.is_empty() || write_err.is_some() {
        1
    } else {
        0
    };
    let summary = json!({
        "ok": code == 0,
        "exit_code": code,
        "fetched": fetched,
        "holdings": lines.len(),
        "seconds": round(started.elapsed().as_secs_f64(), 1),
        "written": written,
        "problems": notes,
        "write_error": write_err,
    });
    log(&format!("update finished (exit {code}): {summary}"));
    println!("{summary}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: &'static str, sym: &str, qty: f64, cost: f64, price: f64, change: f64) -> Line {
        Line {
            kind,
            symbol: sym.into(),
            qty,
            cost,
            price: Some(price),
            change: Some(change),
            ..Default::default()
        }
    }

    #[test]
    fn totals_and_movers() {
        let lines = vec![
            line("Stock", "NVDA", 10.0, 1000.0, 150.0, 3.0), // value 1500, day +30
            line("Stock", "AAPL", 5.0, 0.0, 200.0, -2.0),    // value 1000, day -10, no cost
            line("Crypto", "BTC", 0.1, 5000.0, 90000.0, 900.0), // value 9000, day +90
        ];
        let s = build(&lines, "now", &[]);
        let all = &s["totals"]["all"];
        assert_eq!(all["value"], json!(11500.0));
        assert_eq!(all["day_change"], json!(110.0));
        // 110 / (11500 - 110)
        assert_eq!(all["day_change_pct"], json!(0.97));
        // gain only where a cost basis is known: (1500 + 9000) - 6000
        assert_eq!(all["gain"], json!(4500.0));
        assert_eq!(all["gain_pct"], json!(75.0));
        assert_eq!(s["totals"]["stocks"]["value"], json!(2500.0));
        assert_eq!(s["biggest_gainer_today"]["symbol"], json!("BTC"));
        assert_eq!(s["biggest_loser_today"]["symbol"], json!("AAPL"));
        assert_eq!(s["holdings"][0]["day_change_pct"], json!(2.04)); // 3 / 147
    }

    #[test]
    fn stale_prices_count_for_value_but_not_today() {
        let mut l = line("Stock", "MSFT", 2.0, 0.0, 400.0, 5.0);
        let mut prev = HashMap::new();
        prev.insert(
            ("Stock".to_string(), "MSFT".to_string()),
            json!({"price": 390.0, "price_time": "yesterday", "trading_day": "2026-12-11"}),
        );
        use_previous(&mut l, &prev, "limit".into());
        assert!(l.stale);
        let s = build(&[l], "now", &[]);
        assert_eq!(s["totals"]["all"]["value"], json!(780.0));
        assert_eq!(s["totals"]["all"]["day_change"], Value::Null);
        assert_eq!(s["holdings"][0]["stale"], json!(true));
        assert_eq!(s["biggest_gainer_today"], Value::Null);
    }

    #[test]
    fn no_previous_price_means_missing() {
        let mut l = line("Crypto", "HBAR", 100.0, 0.0, 0.0, 0.0);
        l.price = None;
        use_previous(&mut l, &HashMap::new(), "down".into());
        assert!(!l.stale);
        assert_eq!(l.price, None);
        let s = build(&[l], "now", &[]);
        assert_eq!(s["totals"]["all"]["value"], Value::Null);
    }

    #[test]
    fn options() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let o = a(&["--update", "--out", "C:\\x.json", "--no-stocks"]).ok().unwrap();
        assert_eq!(o.out, Some(PathBuf::from("C:\\x.json")));
        assert!(!o.stocks && o.crypto);
        assert!(a(&["--update", "--bogus"]).is_err());
        assert!(a(&["--update", "--out"]).is_err());
    }
}
