//! Calls to the free data APIs and number formatting helpers.
//!
//! Stocks: Alpha Vantage GLOBAL_QUOTE (free key: 25 requests/day, 5/minute).
//! Crypto: CoinGecko /coins/markets (one request covers the whole list).

use serde_json::Value;
use std::time::Duration;

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .user_agent(concat!("portfolio-management/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(429, _) => {
            "Rate limited by the data provider. Wait a minute and try again.".to_string()
        }
        ureq::Error::Status(code, resp) => {
            format!("HTTP {code}: {}", resp.into_string().unwrap_or_default())
        }
        ureq::Error::Transport(t) => format!("Network error: {t}"),
    }
}

// ---------------------------------------------------------------- stocks

#[allow(dead_code)]
pub const STOCK_HEADERS: &[&str] = &[
    "Symbol",
    "Price",
    "Change",
    "Change %",
    "Open",
    "High",
    "Low",
    "Prev Close",
    "Volume",
    "Trading Day",
];

#[derive(Clone, Default)]
pub struct StockRow {
    pub symbol: String,
    pub price: String,
    pub change: String,
    pub change_pct: String,
    pub open: String,
    pub high: String,
    pub low: String,
    pub prev_close: String,
    pub volume: String,
    pub trading_day: String,
    pub price_num: Option<f64>,
    /// Today's price change per share.
    pub change_num: Option<f64>,
    pub error: Option<String>,
}

impl StockRow {
    pub fn failed(symbol: &str, msg: &str) -> Self {
        StockRow {
            symbol: symbol.to_string(),
            error: Some(msg.to_string()),
            ..Default::default()
        }
    }

    /// Values in the same order as STOCK_HEADERS (for CSV export).
    #[allow(dead_code)]
    pub fn to_fields(&self) -> Vec<String> {
        if let Some(e) = &self.error {
            return vec![self.symbol.clone(), format!("ERROR: {e}")];
        }
        vec![
            self.symbol.clone(),
            self.price.clone(),
            self.change.clone(),
            self.change_pct.clone(),
            self.open.clone(),
            self.high.clone(),
            self.low.clone(),
            self.prev_close.clone(),
            self.volume.clone(),
            self.trading_day.clone(),
        ]
    }
}

pub enum StockError {
    /// Daily/minute limit reached or key problem: stop the whole run.
    Limit(String),
    /// Problem with just this symbol: keep going.
    Other(String),
}

pub fn fetch_stock(symbol: &str, key: &str) -> Result<StockRow, StockError> {
    let resp = agent()
        .get("https://www.alphavantage.co/query")
        .query("function", "GLOBAL_QUOTE")
        .query("symbol", symbol)
        .query("apikey", key)
        .call()
        .map_err(|e| StockError::Other(http_err(e)))?;

    let v: Value = resp
        .into_json()
        .map_err(|e| StockError::Other(format!("Bad reply: {e}")))?;

    // Alpha Vantage reports limits and key problems as a 200 reply with a message.
    if let Some(msg) = v
        .get("Note")
        .or_else(|| v.get("Information"))
        .and_then(|m| m.as_str())
    {
        return Err(StockError::Limit(msg.to_string()));
    }
    if let Some(msg) = v.get("Error Message").and_then(|m| m.as_str()) {
        return Err(StockError::Other(msg.to_string()));
    }

    let q = match v.get("Global Quote") {
        Some(q) if q.as_object().map_or(false, |o| !o.is_empty()) => q,
        _ => return Err(StockError::Other("Symbol not found".into())),
    };
    let f = |k: &str| q.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();

    Ok(StockRow {
        symbol: f("01. symbol"),
        open: num(&f("02. open"), |x| group_dec(x, 2)),
        high: num(&f("03. high"), |x| group_dec(x, 2)),
        low: num(&f("04. low"), |x| group_dec(x, 2)),
        price: num(&f("05. price"), |x| group_dec(x, 2)),
        volume: num(&f("06. volume"), |x| group_dec(x, 0)),
        trading_day: f("07. latest trading day"),
        prev_close: num(&f("08. previous close"), |x| group_dec(x, 2)),
        change: num(&f("09. change"), |x| format!("{x:+.2}")),
        change_pct: num(&f("10. change percent"), |x| format!("{x:+.2}%")),
        price_num: f("05. price").trim().parse::<f64>().ok(),
        change_num: f("09. change").trim().parse::<f64>().ok(),
        error: None,
    })
}

// ---------------------------------------------------------------- crypto

#[allow(dead_code)]
pub const CRYPTO_HEADERS: &[&str] = &[
    "Rank",
    "Symbol",
    "Name",
    "Price (USD)",
    "24h %",
    "24h High",
    "24h Low",
    "24h Volume",
    "Market Cap",
    "All-Time High",
    "Circulating Supply",
];

#[derive(Clone, Default)]
pub struct CryptoRow {
    pub rank: Option<u64>,
    pub symbol: String,
    pub name: String,
    pub price: Option<f64>,
    pub change_24h_pct: Option<f64>,
    /// Price change per coin over the last 24 hours (USD).
    pub change_24h: Option<f64>,
    pub high_24h: Option<f64>,
    pub low_24h: Option<f64>,
    pub volume_24h: Option<f64>,
    pub market_cap: Option<f64>,
    pub ath: Option<f64>,
    pub circulating: Option<f64>,
}

impl CryptoRow {
    fn from_json(c: &Value) -> Self {
        CryptoRow {
            rank: c["market_cap_rank"].as_u64(),
            symbol: c["symbol"].as_str().unwrap_or("").to_uppercase(),
            name: c["name"].as_str().unwrap_or("").to_string(),
            price: c["current_price"].as_f64(),
            change_24h_pct: c["price_change_percentage_24h"].as_f64(),
            change_24h: c["price_change_24h"].as_f64(),
            high_24h: c["high_24h"].as_f64(),
            low_24h: c["low_24h"].as_f64(),
            volume_24h: c["total_volume"].as_f64(),
            market_cap: c["market_cap"].as_f64(),
            ath: c["ath"].as_f64(),
            circulating: c["circulating_supply"].as_f64(),
        }
    }

    /// Values in the same order as CRYPTO_HEADERS.
    pub fn to_fields(&self) -> Vec<String> {
        vec![
            self.rank
                .map(|r| r.to_string())
                .unwrap_or_else(|| "—".into()),
            self.symbol.clone(),
            self.name.clone(),
            opt(self.price, price),
            opt(self.change_24h_pct, |x| format!("{x:+.2}%")),
            opt(self.high_24h, price),
            opt(self.low_24h, price),
            opt(self.volume_24h, |x| format!("${}", group_dec(x, 0))),
            opt(self.market_cap, |x| format!("${}", group_dec(x, 0))),
            opt(self.ath, price),
            opt(self.circulating, |x| group_dec(x, 0)),
        ]
    }
}

/// Returns (rows found, symbols not found).
pub fn fetch_crypto(
    symbols: &[String],
    key: &str,
) -> Result<(Vec<CryptoRow>, Vec<String>), String> {
    let list = symbols
        .iter()
        .map(|s| s.to_lowercase())
        .collect::<Vec<_>>()
        .join(",");

    let mut req = agent()
        .get("https://api.coingecko.com/api/v3/coins/markets")
        .query("vs_currency", "usd")
        .query("symbols", &list)
        .query("per_page", "250")
        .query("page", "1");
    let key = key.trim();
    if !key.is_empty() {
        // Send the Demo key both ways CoinGecko accepts: header and query parameter.
        req = req
            .set("x-cg-demo-api-key", key)
            .query("x_cg_demo_api_key", key);
    }

    let resp = req.call().map_err(|e| match e {
        ureq::Error::Status(401, r) | ureq::Error::Status(400, r) => {
            let body = r.into_string().unwrap_or_default();
            if body.contains("10011") {
                "CoinGecko rejected the key type. Make sure it's a free Demo key (not a Pro key), \
                 and copy it again from your CoinGecko developer dashboard."
                    .to_string()
            } else if body.contains("10002") {
                "CoinGecko says no API key was sent. Paste your Demo key into the CoinGecko box \
                 on the Settings tab and click Save settings."
                    .to_string()
            } else if body.contains("10001") || body.contains("10010") {
                "CoinGecko says the API key is invalid. Copy it again from your CoinGecko \
                 developer dashboard and paste it on the Settings tab."
                    .to_string()
            } else {
                format!("CoinGecko error: {body}")
            }
        }
        other => http_err(other),
    })?;
    let v: Value = resp.into_json().map_err(|e| format!("Bad reply: {e}"))?;
    let arr = v.as_array().ok_or("Unexpected reply from CoinGecko")?;

    let mut rows = Vec::new();
    let mut missing = Vec::new();
    for sym in symbols {
        // Several coins can share a ticker; keep the one with the best market-cap rank.
        let best = arr
            .iter()
            .filter(|c| {
                c["symbol"]
                    .as_str()
                    .map_or(false, |s| s.eq_ignore_ascii_case(sym))
            })
            .min_by_key(|c| c["market_cap_rank"].as_u64().unwrap_or(u64::MAX));
        match best {
            Some(c) => rows.push(CryptoRow::from_json(c)),
            None => missing.push(sym.clone()),
        }
    }
    Ok((rows, missing))
}

// ---------------------------------------------------------------- formatting

/// Parse a numeric string (allowing a trailing %) and format it; leave it as-is if not a number.
fn num(s: &str, f: impl Fn(f64) -> String) -> String {
    s.trim()
        .trim_end_matches('%')
        .parse::<f64>()
        .map(f)
        .unwrap_or_else(|_| s.to_string())
}

fn opt(x: Option<f64>, f: impl Fn(f64) -> String) -> String {
    x.map(f).unwrap_or_else(|| "—".into())
}

/// Dollar price: 2 decimals for $1 and up, 6 decimals for small coins.
fn price(x: f64) -> String {
    if x.abs() >= 1.0 {
        format!("${}", group_dec(x, 2))
    } else {
        format!("${x:.6}")
    }
}

/// 1234567.891 -> "1,234,567.89"
pub fn group_dec(x: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, x.abs());
    let (int, frac) = match s.split_once('.') {
        Some((a, b)) => (a.to_string(), Some(b.to_string())),
        None => (s.clone(), None),
    };
    let len = int.len();
    let mut out = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    if x < 0.0 {
        format!("-{out}")
    } else {
        out
    }
}

/// $1,234.56
pub fn money(x: f64) -> String {
    if x < 0.0 {
        format!("-${}", group_dec(-x, 2))
    } else {
        format!("${}", group_dec(x, 2))
    }
}

/// +$1,234.56 / -$1,234.56
pub fn signed_money(x: f64) -> String {
    if x < 0.0 {
        format!("-${}", group_dec(-x, 2))
    } else {
        format!("+${}", group_dec(x, 2))
    }
}

/// A number with up to 8 decimals, trailing zeros removed (for share/coin quantities).
pub fn qty(x: f64) -> String {
    let s = format!("{x:.8}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}
