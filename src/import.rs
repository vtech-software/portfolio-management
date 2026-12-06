//! Read ticker symbols out of brokerage CSV exports.
//!
//! Works with any CSV that has a column named "Asset", "Symbol" or "Ticker":
//! - Coinbase statements (header row: ID,Timestamp,Transaction Type,Asset,...)
//! - Schwab positions exports (header row: "Symbol","Description",...)
//!
//! Lines before the header row (account names, titles) are skipped, and rows that
//! aren't real tickers ("Cash & Cash Investments", "Account Total", USD) are ignored.

use std::path::Path;

const SYMBOL_COLUMNS: &[&str] = &["asset", "symbol", "ticker"];
const SKIP: &[&str] = &["USD", "CASH", "--", "N/A"];

/// Returns the unique symbols in the file, in the order they first appear.
pub fn import_symbols(path: &Path) -> Result<Vec<String>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("Couldn't open the file: {e}"))?;
    let text = String::from_utf8_lossy(&bytes);
    symbols_from_text(&text)
}

pub fn symbols_from_text(text: &str) -> Result<Vec<String>, String> {
    let text = text.trim_start_matches('\u{feff}'); // Excel's byte-order mark
    let mut col: Option<usize> = None;
    let mut out: Vec<String> = Vec::new();

    for line in text.lines() {
        let fields = parse_csv_line(line);
        match col {
            None => {
                // Still looking for the header row.
                col = fields
                    .iter()
                    .position(|f| SYMBOL_COLUMNS.contains(&f.trim().to_lowercase().as_str()));
            }
            Some(c) => {
                if let Some(raw) = fields.get(c) {
                    let sym = raw.trim().to_uppercase();
                    if looks_like_ticker(&sym)
                        && !SKIP.contains(&sym.as_str())
                        && !out.contains(&sym)
                    {
                        out.push(sym);
                    }
                }
            }
        }
    }

    match col {
        None => Err("Couldn't find a Symbol or Asset column in that file.".into()),
        Some(_) => Ok(out),
    }
}

/// 1-10 characters of letters, digits, '.', '-' or '/' (e.g. BRK.B, BF-B).
pub fn looks_like_ticker(s: &str) -> bool {
    (1..=10).contains(&s.len())
        && s.chars().any(|c| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/'))
}

/// Split one CSV line, honouring "quoted, fields" and "" escapes.
fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if in_quotes && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    fields.push(cur);
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coinbase_statement() {
        let csv = "\nTransactions\nUser,Jane Doe,abc\n\
            ID,Timestamp,Transaction Type,Asset,Quantity Transacted\n\
            1,2026-11-25,Reward,USDC,0.38\n\
            2,2026-11-17,Deposit,SIRLOINUSDC,14.7\n\
            3,2026-11-17,Convert,BTC,-0.02\n\
            4,2026-11-07,Buy,XLM,2430\n\
            5,2026-11-02,Reward,BTC,0.00001\n";
        assert_eq!(symbols_from_text(csv).unwrap(), vec!["USDC", "BTC", "XLM"]);
    }

    #[test]
    fn schwab_positions() {
        let csv = "\"Positions for account Individual ...123 as of 10:00 AM ET, 2026/12/01\"\n\n\
            \"Symbol\",\"Description\",\"Qty (Quantity)\",\"Price\"\n\
            \"AAPL\",\"APPLE INC\",\"10\",\"$230.00\"\n\
            \"BRK.B\",\"BERKSHIRE HATHAWAY, CLASS B\",\"2\",\"$480.00\"\n\
            \"Cash & Cash Investments\",\"--\",\"--\",\"--\"\n\
            \"Account Total\",\"--\",\"--\",\"--\"\n";
        assert_eq!(symbols_from_text(csv).unwrap(), vec!["AAPL", "BRK.B"]);
    }

    #[test]
    fn no_symbol_column() {
        assert!(symbols_from_text("a,b,c\n1,2,3\n").is_err());
    }
}
