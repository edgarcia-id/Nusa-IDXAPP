use std::collections::{BTreeMap, HashMap, HashSet};

pub const MIN_WINDOW_SECONDS: u64 = 60;
pub const MAX_WINDOW_SECONDS: u64 = 15 * 60;
const MAX_HISTORY_WINDOWS: usize = 12;
const KEEP_SECONDS: u64 = (MAX_HISTORY_WINDOWS as u64 + 2) * MAX_WINDOW_SECONDS;
const END_ALIGNMENT_SECONDS: u64 = 60;

#[derive(Clone, Copy, Debug)]
pub struct MarketTrade {
    pub id: u64,
    pub timestamp: u64,
    pub price: f64,
    pub quote_amount: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct DetectorConfig {
    pub window_seconds: u64,
    pub history_windows: usize,
    pub spike_multiple: f64,
    pub min_trades: usize,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            window_seconds: 5 * 60,
            history_windows: 6,
            spike_multiple: 3.0,
            min_trades: 5,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct VolumeReading {
    pub window_end: u64,
    pub quote_volume: f64,
    pub baseline_quote_volume: f64,
    pub multiple: Option<f64>,
    pub trade_count: usize,
    pub price_change_pct: Option<f64>,
    pub is_spike: bool,
}

#[derive(Clone, Copy)]
struct SecondTrades {
    quote_volume: f64,
    count: usize,
    first_id: u64,
    first_price: f64,
    last_id: u64,
    last_price: f64,
}

impl SecondTrades {
    fn new(trade: MarketTrade) -> Self {
        Self {
            quote_volume: trade.quote_amount,
            count: 1,
            first_id: trade.id,
            first_price: trade.price,
            last_id: trade.id,
            last_price: trade.price,
        }
    }

    fn add(&mut self, trade: MarketTrade) {
        self.quote_volume += trade.quote_amount;
        self.count += 1;
        if trade.id < self.first_id {
            self.first_id = trade.id;
            self.first_price = trade.price;
        }
        if trade.id > self.last_id {
            self.last_id = trade.id;
            self.last_price = trade.price;
        }
    }
}

#[derive(Default)]
struct PairHistory {
    coverage_start: u64,
    observed_at: u64,
    newest_trade: Option<(u64, u64)>,
    seconds: BTreeMap<u64, SecondTrades>,
}

#[derive(Default)]
pub struct VolumeDetector {
    history: HashMap<String, PairHistory>,
}

impl VolumeDetector {
    /// Ingests the exchange's latest executed trades as of a successful request.
    /// Pass the request start time and trade timestamps in Unix seconds.
    /// Set may_be_truncated when the snapshot could omit older trades.
    /// Returns false when the observation is invalid or older than the available data.
    pub fn ingest(
        &mut self,
        pair: &str,
        observed_at: u64,
        trades: &[MarketTrade],
        may_be_truncated: bool,
    ) -> bool {
        if trades.iter().any(|trade| {
            !trade.price.is_finite()
                || trade.price <= 0.0
                || !trade.quote_amount.is_finite()
                || trade.quote_amount < 0.0
        }) {
            return false;
        }

        let snapshot_start = if may_be_truncated {
            let Some(oldest) = trades.iter().map(|trade| trade.timestamp).min() else {
                return false;
            };
            // A page limit may cut through fills that share the oldest second.
            oldest.saturating_add(1)
        } else {
            // A page that includes the complete trade history also covers its empty intervals.
            0
        };

        let newest_trade = trades.iter().map(|trade| (trade.timestamp, trade.id)).max();
        let history = self
            .history
            .entry(pair.to_owned())
            .or_insert_with(|| PairHistory {
                coverage_start: observed_at,
                ..Default::default()
            });
        if observed_at < history.observed_at || newest_trade < history.newest_trade {
            // An older server snapshot could otherwise delete previously observed fills.
            return false;
        }

        if snapshot_start > history.observed_at {
            // The latest page cannot account for the entire interval since the last poll.
            history.seconds.clear();
            history.coverage_start = snapshot_start.min(observed_at);
        } else {
            history.coverage_start = history.coverage_start.min(snapshot_start);
        }

        let keep_after = observed_at.saturating_sub(KEEP_SECONDS);
        history.coverage_start = history.coverage_start.max(keep_after);
        history.observed_at = observed_at;
        history.newest_trade = newest_trade;
        history.seconds = history.seconds.split_off(&keep_after);
        // Replace complete overlapping seconds with the new page, so repeated fills
        // are counted once while complete seconds outside the page are retained.
        history.seconds.split_off(&snapshot_start);

        let earliest = snapshot_start.max(keep_after);
        let mut seen_trade_ids = HashSet::with_capacity(trades.len());
        for &trade in trades {
            if trade.timestamp < earliest
                || trade.timestamp >= observed_at
                || !seen_trade_ids.insert(trade.id)
            {
                continue;
            }
            history
                .seconds
                .entry(trade.timestamp)
                .and_modify(|second| second.add(trade))
                .or_insert_with(|| SecondTrades::new(trade));
        }
        true
    }

    /// Evaluates the latest fully observed minute boundary.
    pub fn evaluate(
        &self,
        pair: &str,
        config: DetectorConfig,
        min_quote_volume: f64,
    ) -> Option<VolumeReading> {
        let observed_at = self.history.get(pair)?.observed_at;
        let window_end = observed_at - observed_at % END_ALIGNMENT_SECONDS;
        self.evaluate_at(pair, config, min_quote_volume, window_end)
    }

    /// Compares a completed window with the mean of its preceding equal-length windows.
    /// With a zero baseline, the ratio is unavailable and only the absolute filters apply.
    /// Returns None if the minute boundary is outside the observation or coverage is insufficient.
    pub fn evaluate_at(
        &self,
        pair: &str,
        config: DetectorConfig,
        min_quote_volume: f64,
        window_end: u64,
    ) -> Option<VolumeReading> {
        let history = self.history.get(pair)?;
        if window_end > history.observed_at
            || !window_end.is_multiple_of(END_ALIGNMENT_SECONDS)
            || !(MIN_WINDOW_SECONDS..=MAX_WINDOW_SECONDS).contains(&config.window_seconds)
            || !(1..=MAX_HISTORY_WINDOWS).contains(&config.history_windows)
            || !config.spike_multiple.is_finite()
            || config.spike_multiple <= 1.0
            || config.min_trades == 0
            || !min_quote_volume.is_finite()
            || min_quote_volume < 0.0
        {
            return None;
        }

        let window_start = window_end.checked_sub(config.window_seconds)?;
        let baseline_start =
            window_start.checked_sub(config.window_seconds * config.history_windows as u64)?;
        if baseline_start < history.coverage_start {
            return None;
        }

        let mut baseline_sum = 0.0;
        let mut prior_price = None;
        for second in history
            .seconds
            .range(baseline_start..window_start)
            .map(|(_, second)| second)
        {
            baseline_sum += second.quote_volume;
            prior_price = Some(second.last_price);
        }

        let mut quote_volume = 0.0;
        let mut trade_count = 0;
        let mut first_price = None;
        let mut last_price = None;
        for second in history
            .seconds
            .range(window_start..window_end)
            .map(|(_, second)| second)
        {
            quote_volume += second.quote_volume;
            trade_count += second.count;
            first_price.get_or_insert(second.first_price);
            last_price = Some(second.last_price);
        }

        let baseline_quote_volume = baseline_sum / config.history_windows as f64;
        if !quote_volume.is_finite() || !baseline_quote_volume.is_finite() {
            return None;
        }
        let multiple = (baseline_quote_volume > 0.0).then(|| quote_volume / baseline_quote_volume);
        let starting_price = prior_price.or(if trade_count > 1 { first_price } else { None });
        let price_change_pct = starting_price
            .zip(last_price)
            .map(|(start, last)| (last / start - 1.0) * 100.0)
            .filter(|change| change.is_finite());
        let is_spike = trade_count >= config.min_trades
            && quote_volume > 0.0
            && quote_volume >= min_quote_volume
            && multiple.is_none_or(|multiple| multiple >= config.spike_multiple);

        Some(VolumeReading {
            window_end,
            quote_volume,
            baseline_quote_volume,
            multiple,
            trade_count,
            price_change_pct,
            is_spike,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trade(id: u64, timestamp: u64, price: f64, quote_amount: f64) -> MarketTrade {
        MarketTrade {
            id,
            timestamp,
            price,
            quote_amount,
        }
    }

    fn config() -> DetectorConfig {
        DetectorConfig {
            window_seconds: 60,
            history_windows: 2,
            min_trades: 2,
            ..Default::default()
        }
    }

    #[test]
    fn uses_closed_windows_and_counts_each_fill_once() {
        let mut detector = VolumeDetector::default();
        detector.ingest(
            "ethidr",
            179,
            &[trade(1, 60, 10.0, 30.0), trade(2, 179, 10.0, 10.0)],
            false,
        );
        let fill = trade(3, 182, 10.0, 40.0);
        detector.ingest(
            "ethidr",
            240,
            &[
                trade(5, 240, 20.0, 10_000.0),
                trade(4, 219, 12.0, 50.0),
                fill,
                fill,
                trade(2, 179, 10.0, 10.0),
                trade(1, 60, 10.0, 30.0),
            ],
            false,
        );
        let reading = detector.evaluate("ethidr", config(), 40.0).unwrap();
        assert_eq!(reading.window_end, 240);
        assert_eq!(reading.quote_volume, 90.0);
        assert_eq!(reading.baseline_quote_volume, 20.0);
        assert_eq!(reading.multiple, Some(4.5));
        assert_eq!(reading.trade_count, 2);
        assert!((reading.price_change_pct.unwrap() - 20.0).abs() < 0.00001);
        assert!(reading.is_spike);
        assert!(
            !detector
                .evaluate("ethidr", config(), 100.0)
                .unwrap()
                .is_spike
        );
    }

    #[test]
    fn merges_contiguous_pages_and_requires_warmup_after_a_gap() {
        let mut detector = VolumeDetector::default();
        detector.ingest(
            "btcidr",
            180,
            &[trade(1, 59, 1.0, 999.0), trade(2, 125, 1.0, 20.0)],
            true,
        );
        assert!(detector.evaluate("btcidr", config(), 0.0).is_none());
        detector.ingest(
            "btcidr",
            240,
            &[
                trade(2, 125, 1.0, 20.0),
                trade(3, 184, 2.0, 45.0),
                trade(4, 216, 2.0, 55.0),
            ],
            true,
        );
        let reading = detector.evaluate("btcidr", config(), 0.0).unwrap();
        assert_eq!(reading.quote_volume, 100.0);
        assert_eq!(reading.baseline_quote_volume, 10.0);
        assert_eq!(reading.trade_count, 2);

        detector.ingest("btcidr", 300, &[trade(5, 256, 2.0, 60.0)], true);
        assert!(detector.evaluate("btcidr", config(), 0.0).is_none());
    }

    #[test]
    fn quiet_baseline_requires_trade_count_and_notional_floor() {
        let mut detector = VolumeDetector::default();
        detector.ingest(
            "ethusdt",
            300,
            &[trade(8, 253, 5.0, 50.0), trade(7, 253, 4.0, 50.0)],
            false,
        );
        let reading = detector.evaluate("ethusdt", config(), 100.0).unwrap();
        assert_eq!(reading.multiple, None);
        assert_eq!(reading.price_change_pct, Some(25.0));
        assert!(reading.is_spike);
        assert!(
            !detector
                .evaluate("ethusdt", config(), 101.0)
                .unwrap()
                .is_spike
        );
        let stricter = DetectorConfig {
            min_trades: 3,
            ..config()
        };
        assert!(
            !detector
                .evaluate("ethusdt", stricter, 0.0)
                .unwrap()
                .is_spike
        );
    }

    #[test]
    fn earlier_completed_minute_captures_a_spike_between_polls() {
        let mut detector = VolumeDetector::default();
        detector.ingest(
            "ethidr",
            301,
            &[
                trade(1, 59, 1.0, 10_000.0),
                trade(2, 122, 1.0, 10.0),
                trade(3, 181, 1.0, 40.0),
                trade(4, 239, 2.0, 60.0),
            ],
            true,
        );
        assert!(
            !detector
                .evaluate("ethidr", config(), 20.0)
                .unwrap()
                .is_spike
        );
        let earlier = detector.evaluate_at("ethidr", config(), 20.0, 240).unwrap();
        assert!(earlier.is_spike);
        assert_eq!(earlier.window_end, 240);
        assert!(
            detector
                .evaluate_at("ethidr", config(), 20.0, 180)
                .is_none()
        );
        assert!(
            detector
                .evaluate_at("ethidr", config(), 20.0, 241)
                .is_none()
        );
        assert!(
            detector
                .evaluate_at("ethidr", config(), 20.0, 360)
                .is_none()
        );
    }

    #[test]
    fn stale_snapshots_cannot_erase_fills_and_quiet_snapshots_advance_coverage() {
        let mut detector = VolumeDetector::default();
        let trade_history = [
            trade(1, 122, 1.0, 10.0),
            trade(2, 239, 1.0, 40.0),
            trade(3, 239, 2.0, 60.0),
        ];
        assert!(detector.ingest("ethidr", 242, &trade_history, false));
        assert!(!detector.ingest("ethidr", 301, &trade_history[..2], false));
        assert_eq!(
            detector
                .evaluate("ethidr", config(), 20.0)
                .unwrap()
                .quote_volume,
            100.0
        );
        assert!(
            detector
                .evaluate_at("ethidr", config(), 20.0, 300)
                .is_none()
        );

        assert!(detector.ingest("ethidr", 301, &trade_history, false));
        assert_eq!(
            detector
                .evaluate_at("ethidr", config(), 20.0, 240)
                .unwrap()
                .quote_volume,
            100.0
        );
        assert_eq!(
            detector
                .evaluate("ethidr", config(), 20.0)
                .unwrap()
                .quote_volume,
            0.0
        );
    }

    #[test]
    fn maximum_supported_window_remains_available_with_bounded_storage() {
        let mut detector = VolumeDetector::default();
        let config = DetectorConfig {
            window_seconds: MAX_WINDOW_SECONDS,
            history_windows: MAX_HISTORY_WINDOWS,
            ..Default::default()
        };
        let observed_at = KEEP_SECONDS * 2;
        detector.ingest(
            "btcusdt",
            observed_at,
            &[
                trade(1, 0, 1.0, 100.0),
                trade(2, observed_at - 1, 1.0, 20.0),
            ],
            false,
        );
        let reading = detector.evaluate("btcusdt", config, 0.0).unwrap();
        assert_eq!(reading.quote_volume, 20.0);
        assert_eq!(detector.history["btcusdt"].seconds.len(), 1);
    }
}
