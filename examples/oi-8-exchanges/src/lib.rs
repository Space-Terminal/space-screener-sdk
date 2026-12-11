use std::collections::HashMap;

use space_screener::oi::{BINANCE_TOP_N, Collector, EXCHANGES, OpenInterest, Snapshot};
use space_screener::prelude::*;

const HORIZON_MS: i64 = mins(16);
const FORGET_AFTER_MS: i64 = mins(30);
const ALERT_COOLDOWN_MS: i64 = mins(15);

/// One-side open interest of USDT perpetuals on 8 exchanges and its 5/15 minute change,
/// computed from the screener's own snapshots (one per `timer_ms`).
#[derive(Default)]
struct OiScreener {
    collector: Collector,
    history: HashMap<String, Series>,
    alerted_at: HashMap<String, i64>,
}

impl OiScreener {
    fn maybe_alert(&mut self, key: &str, oi: &OpenInterest, chg5: f64, now_ms: i64) {
        if self
            .alerted_at
            .get(key)
            .is_some_and(|&t| now_ms - t < ALERT_COOLDOWN_MS)
        {
            return;
        }
        self.alerted_at.insert(key.to_string(), now_ms);
        let title = format!("OI {chg5:+.1}% · {} {}", oi.symbol, oi.exchange);
        let millions = oi.oi_usd / 1e6;
        let body = if lang() == Lang::Ru {
            format!("Открытый интерес: {millions:.1} млн $")
        } else {
            format!("Open interest {millions:.1}M$ after 5 minutes")
        };
        if let Err(e) = alert_row(AlertLevel::Warn, title, body, key) {
            warn!("alert failed: {e}");
        }
    }
}

impl Screener for OiScreener {
    fn on_timer(&mut self, now_ms: i64) -> ScreenerResult {
        let params = params();
        let min_oi = params.f64_or("min_oi", 5_000_000.0);
        let limit = params.i64_or("limit", 500).max(1) as usize;
        let alert_pct = params.f64_or("alert_pct", 0.0);
        let binance_top_n = params.i64_or("binance_top_n", BINANCE_TOP_N as i64).max(1) as usize;
        self.collector.set_binance_top_n(binance_top_n);

        let lang = lang();
        let mut incomplete = Vec::new();
        let mut rows = Vec::new();
        for snapshot in self.collector.collect(now_ms)? {
            if !snapshot.is_complete() {
                incomplete.push(summary(&snapshot, lang));
            }
            if let Some(e) = &snapshot.first_error {
                warn!(
                    "{}: {} of {} requests failed, first: {e}",
                    snapshot.exchange, snapshot.failed, snapshot.requested
                );
            }
            let items = match snapshot.result {
                Ok(items) => items,
                Err(e) => {
                    warn!("{}: {e}", snapshot.exchange);
                    continue;
                }
            };
            for oi in items {
                let key = format!("{}:{}", oi.exchange, oi.symbol);
                let series = self
                    .history
                    .entry(key.clone())
                    .or_insert_with(|| Series::new(HORIZON_MS));
                series.push(now_ms, oi.oi_usd);
                let chg5 = series.change_pct(now_ms, mins(5));
                let chg15 = series.change_pct(now_ms, mins(15));
                if oi.oi_usd < min_oi {
                    continue;
                }
                if alert_pct > 0.0
                    && let Some(chg) = chg5
                    && chg.abs() >= alert_pct
                {
                    self.maybe_alert(&key, &oi, chg, now_ms);
                }
                let row = Row::new(key)
                    .market_ref(&oi.market_ref())
                    .cell("symbol", oi.symbol.as_str())
                    .cell("exchange", oi.exchange)
                    .cell("oi", oi.oi_usd)
                    .cell("chg5", chg5.map(Cell::signed))
                    .cell("chg15", chg15.map(Cell::signed))
                    .cell("price", oi.price);
                rows.push((oi.oi_usd, row));
            }
        }
        self.history
            .retain(|_, s| s.last_ts().is_some_and(|t| now_ms - t < FORGET_AFTER_MS));
        self.alerted_at
            .retain(|_, t| now_ms - *t < ALERT_COOLDOWN_MS);

        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        rows.truncate(limit);
        let complete = EXCHANGES.len() - incomplete.len();
        let ru = lang == Lang::Ru;
        if incomplete.is_empty() {
            let text = if ru {
                format!("Бирж: {complete}/8 · строк: {}", rows.len())
            } else {
                format!("{complete}/8 exchanges · {} rows", rows.len())
            };
            set_status(StatusTone::Ok, text)?;
        } else {
            let incomplete = incomplete.join(" · ");
            let text = if ru {
                format!("Полностью: {complete}/8 · {incomplete}")
            } else {
                format!("{complete}/8 complete · {incomplete}")
            };
            set_status(StatusTone::Warn, text)?;
        }
        replace_rows(rows.into_iter().map(|(_, row)| row))?;
        Ok(())
    }
}

/// [`Snapshot::summary`] in the UI language: `okx`, `binance 180/200`, `mexc: no data`. Only the
/// last one has words.
fn summary(snapshot: &Snapshot, lang: Lang) -> String {
    match lang {
        Lang::En => snapshot.summary(),
        Lang::Ru => match (&snapshot.result, snapshot.requested) {
            (Err(_), 0) => format!("{}: нет данных", snapshot.exchange),
            _ => snapshot.summary(),
        },
    }
}

export_screener!(OiScreener);

#[cfg(test)]
mod tests {
    use space_screener::Error;

    use super::*;

    fn snapshot(
        result: space_screener::Result<Vec<OpenInterest>>,
        requested: usize,
        failed: usize,
    ) -> Snapshot {
        Snapshot {
            exchange: "mexc",
            result,
            requested,
            failed,
            first_error: None,
        }
    }

    #[test]
    fn only_the_no_data_summary_is_translated() {
        let no_data = snapshot(Err(Error::Parse("timeout".into())), 0, 0);
        assert_eq!(summary(&no_data, Lang::Ru), "mexc: нет данных");
        assert_eq!(summary(&no_data, Lang::En), "mexc: no data");
        let partial = snapshot(Ok(Vec::new()), 200, 20);
        assert_eq!(summary(&partial, Lang::Ru), "mexc 180/200");
        assert_eq!(summary(&partial, Lang::En), "mexc 180/200");
    }
}
