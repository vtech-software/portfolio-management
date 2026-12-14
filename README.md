# Portfolio Management

A small desktop app (Windows, Mac or Linux) with two watchlists:

- **Stocks tab**: add ticker symbols, click **Fetch stock data**. Shows price, change, change %, open, high, low, previous close, volume and trading day (from Alpha Vantage).
- **Crypto tab**: add coin tickers (BTC, ETH, ...), click **Fetch crypto data**. Shows rank, name, price, 24h change, 24h high/low, 24h volume, market cap, all-time high and circulating supply (from CoinGecko).
- **Shares / Quantity** and **Cost Basis** can be typed right into each table (cost basis = the total you paid, not per share). The app works out **Market Value**, **Day's Gain** (24h for crypto), **Gain/Loss** and **Gain %**, with a **Total** row and a summary line (total value, today's gain, total gain) above each table. The status bar shows your combined portfolio value and today's change. These are saved automatically.
- **Import from file…** on each tab adds symbols from a brokerage CSV export: a Coinbase statement (Asset column) or a Schwab positions export (Symbol column). Cash rows, totals and USD are skipped, and symbols already in your list aren't duplicated.
- **Export CSV** on each tab asks where to save the file.
- A status bar along the bottom shows what each tab is doing right now (fetching, waiting, next auto-refresh) and the latest event. Click **Log** to see a timestamped history of recent activity.
- **Text size**: A- / A+ at the top right (or Ctrl +, Ctrl -, Ctrl 0) scales the whole window: text, buttons and tables, and the window grows or shrinks to match (capped to fit your screen). The app also remembers the window size you leave it at.
- Your symbol lists, holdings and API keys are remembered in `%APPDATA%\PortfolioManagement\portfolio_management_config.json` (your own Windows profile, not next to the program).

## 1. Get the free API keys

- Alpha Vantage (needed for stocks): https://www.alphavantage.co/support/#api-key
  Free keys allow 25 requests a day and 5 a minute. Each stock symbol uses one request, and the app waits about 13 seconds between symbols to stay under the limit.
- CoinGecko Demo key (needed for crypto): https://www.coingecko.com/en/api/pricing
  Pick the free Demo plan, then copy the key from your CoinGecko developer dashboard.

## 2. Install Rust (one time)

- **Windows**: download and run `rustup-init.exe` from https://rustup.rs. If it asks you to install the Visual Studio C++ Build Tools, accept that (it's required).
- **Mac / Linux**: run `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`.

Close and reopen your terminal afterwards.

## 3. Build and run

Open a terminal in this folder (the one with `Cargo.toml`) and run:

```
cargo run --release
```

The first build downloads the libraries and takes a few minutes. After that the program is at:

- Windows: `target\release\portfolio-management.exe`
- Mac/Linux: `target/release/portfolio-management`

You can copy that one file anywhere (for example, your Desktop) and double-click it.

## 4. First use

1. The app opens on **Settings**. Paste your keys and click **Save settings**.
2. Go to **Stocks**, add symbols and click **Fetch stock data**.
3. Go to **Crypto**, add symbols and click **Fetch crypto data**.

## Notes

- If a symbol shows "Symbol not found", check the ticker. For crypto, the app picks the highest-ranked coin with that ticker when several share it.
- If stocks stop with an Alpha Vantage message, you've hit the free daily limit. It resets the next day.
- Free stock data may be delayed and isn't meant for trading decisions.

## Personal Finance workbook link (optional)

Portfolio Management can send your holdings and prices to the V-tech **Personal Finance** workbook
(a GridCraft spreadsheet). It is **off** unless you turn it on, so people you share the app with see no change.

1. **Settings** tab → **Personal Finance workbook (optional)** → check
   **Send snapshots to my Personal Finance workbook**.
2. **Browse…** to your workbook (e.g. `Personal-Finance-2027.xlsx`).
3. The GridCraft tool defaults to `C:\Program Files\ArtCraft\GridCraft\gridcraft-cli.exe`;
   use **Browse…** only if GridCraft is installed elsewhere.
4. Leave **Sheet password** empty unless you changed the workbook's password.
5. Click **Check link**. It should say *Link OK*.
6. In the workbook, set **Settings → Price source** to **Portfolio Management**.

To send: fetch prices, then click **Send snapshot to workbook** on the Stocks or Crypto tab.
The app picks the right way automatically:

- **Workbook open in GridCraft** (GridCraft started with `gridcraft.exe --control 7979`, e.g. the
  "GridCraft (Claude)" shortcut): the workbook is updated right there in its window and then saved.
  You don't have to close it. If it has unsaved changes, the confirmation says so (saving keeps them).
- **Otherwise**: the file itself is updated, so **close the workbook in GridCraft first**.
  (If GridCraft uses a different control port, set it under Settings → GridCraft control port.)

Each send:

- copies the workbook to a `Backups` folder next to it first (the 10 newest backups are kept),
- rewrites the workbook's **Quotes** sheet with every holding that has a price and a quantity,
- adds one row to **SnapHistory** (totals) and one row per holding to **SnapDetail**.

After a successful send, the workbook opens in GridCraft and Portfolio Management closes itself
(if GridCraft isn't running yet, it's started with the workbook and `--control 7979`, so the next send
updates it live). To stay in Portfolio Management instead, untick **After a successful send, open the
workbook in GridCraft and close Portfolio Management** on the Settings tab. If a send fails, the app
stays open so you can read the message.

Results appear under the buttons and in the **Log**. The workbook layout this version writes is
*Layout Version 1* (see `templates\Personal-Finance\Docs\Workbook-Link-Spec.md`); if the workbook
reports a different version, nothing is changed.

## Project layout

- `src/main.rs`: the window, tabs, buttons and tables
- `src/api.rs`: the calls to Alpha Vantage and CoinGecko, and number formatting
- `src/config.rs`: saving and loading your lists and keys
- `src/finance_link.rs`: the optional Personal Finance workbook link (snapshots via GridCraft)
- `src/headless.rs`: the `--update` mode (no window) that writes the status snapshot for Jarvis

## Sharing the app with someone else

1. Build it: `cargo build --release`
2. Send them **only** `target\release\portfolio-management.exe`. Zip it first if your email blocks .exe files. That one file is the whole program, with nothing to install.
3. They double-click it, open **Settings**, and paste **their own** free API keys.

Your keys, lists and holdings stay on your computer in `%APPDATA%\PortfolioManagement` and are never inside the .exe.

**"Windows protected your PC" warning:** Windows shows this for any new program that isn't code-signed (signing costs money every year). They click **More info**, then **Run anyway**, once.

**Mac or Linux friends:** a Windows .exe won't run there. They'd install Rust and run `cargo build --release` from this folder on their own machine.

## Name, version and copyright

- The window title and the notice on the Settings tab come from `APP_NAME`, `COPYRIGHT_OWNER` and `COPYRIGHT_YEAR` near the top of `src/main.rs`. The owner is set in `COPYRIGHT_OWNER` (V-tech Software LLC).
- The version shown on the Settings tab comes from `version` in `Cargo.toml`.
- The built file is `portfolio-management.exe`. You can rename the file to `Portfolio Management.exe` before sharing it; the name of the file doesn't matter to Windows.
- `LICENSE.txt` is the MIT License: anyone may use, copy, change and share the program. Send it along with the .exe.

## Icon

- `assets/icon.ico` is the icon of the .exe file (File Explorer, Desktop shortcuts). `build.rs` builds it into the .exe, together with the company name, product name and copyright shown in right-click > Properties > Details.
- `assets/icon.png` is the icon shown in the title bar and taskbar while the app runs.
- `assets/logo.png` is the V-tech Software logo in the About box on the Settings tab (the same file Copy/Backup Manager uses).
- To use your own logo, replace both files (a square image, 256 x 256 pixels works best) and rebuild.
- If Windows Explorer still shows the old icon after a rebuild, that's its icon cache; renaming or moving the .exe makes it refresh.

## Update-only mode (for Jarvis or Task Scheduler)

```
portfolio-management.exe --update
portfolio-management.exe --update --out C:\vtech-software\shared\status\portfolio.json
portfolio-management.exe --update --no-stocks      crypto only (fast)
portfolio-management.exe --update --no-crypto      stocks only
```

No window opens. The program fetches prices for the symbols you **hold** (Shares / Quantity above 0),
writes a status snapshot and exits:

- The snapshot goes to `%APPDATA%\PortfolioManagement\status\portfolio.json`, plus the `--out` file.
  It has the totals (all, stocks, crypto: value, gain, today's change), the biggest gainer and loser
  today, and every holding.
- Stocks still wait about 13 seconds between symbols (free Alpha Vantage limit), so 5 held stocks take
  about a minute. Each stock is one of your 25 requests a day.
- If a price can't be fetched (limit reached, network problem), the price from the previous snapshot is
  used and marked `"stale": true`; stale prices count toward the value but not toward today's change.
- It never changes your settings, so it's safe to run while the app is open.
- A one-line JSON summary is printed, and each run is logged to `%APPDATA%\PortfolioManagement\update.log`.
- Exit codes: 0 everything updated, 1 some prices are stale or missing, 2 nothing could be fetched.
