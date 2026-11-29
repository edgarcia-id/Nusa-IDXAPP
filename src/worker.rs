use crate::detector::{DetectorConfig, MarketTrade, VolumeDetector};
use crate::exchange::{self, Balance, Credentials, Indodax, OpenOrder, Pair, Ticker};
use crate::news::fetch_asset_news;
use crate::position::{PositionFee, PositionFill, PositionInput, PositionSide, calculate_position};
use chrono::DateTime;
use eframe::egui;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use crate::exchange::{ApiVersion, Side, TradeFill};
pub use crate::position::{PositionStatus, PositionUnavailable};

const PAIR_REFRESH: Duration = Duration::from_secs(600);
const SUMMARY_REFRESH: Duration = Duration::from_secs(12);
const DEPTH_REFRESH: Duration = Duration::from_secs(7);
const ACCOUNT_REFRESH: Duration = Duration::from_secs(25);
const HISTORY_REFRESH: Duration = Duration::from_secs(60);
const HISTORY_WINDOW_MS: u64 = exchange::TRADE_HISTORY_WINDOW_MS - 1000;
const HISTORY_LOOKBACK_MS: u64 = 364 * 24 * 60 * 60 * 1000;
const HISTORY_OVERLAP_MS: u64 = 1000;
const HISTORY_CACHE_PAIRS: usize = 8;
const SCAN_INTERVAL: Duration = Duration::from_millis(290);
const SCAN_LANES: usize = 4;
const SCAN_TICK: Duration = Duration::from_millis(20);

type Markets = Arc<RwLock<HashMap<String, Pair>>>;

#[derive(Clone)]
pub struct PairView {
    pub id: String,
    pub base: String,
    pub account_asset: String,
    pub quote: String,
    pub quote_to_idr: Option<Decimal>,
    pub name: String,
    pub last: Option<f64>,
    pub last_decimal: Option<Decimal>,
    pub change: Option<f64>,
    pub volume: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub active: bool,
    pub min_notional: String,
    pub price_increment: String,
    pub quantity_increment: String,
}

pub struct MarketView {
    pub id: String,
    pub bids: Vec<(Decimal, Decimal)>,
    pub asks: Vec<(Decimal, Decimal)>,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Timeframe {
    #[default]
    H1,
    H4,
    D1,
    W1,
}

pub struct CandleView {
    pub time: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

#[derive(Clone)]
pub struct NewsView {
    pub title: String,
    pub source: String,
    pub url: String,
    pub published_at: Option<String>,
}

pub struct BalanceView {
    pub asset: String,
    pub available: String,
    pub hold: String,
}

#[derive(Clone)]
pub struct OrderView {
    pub pair: String,
    pub id: String,
    pub side: String,
    pub price: String,
    pub amount: String,
    pub kind: String,
}

#[derive(Clone)]
pub struct AccountHistoryState {
    pub fills: Arc<Vec<TradeFill>>,
    pub position: PositionStatus,
    pub from_ms: Option<u64>,
    pub loading: bool,
    pub warning: Option<String>,
}

impl Default for AccountHistoryState {
    fn default() -> Self {
        Self {
            fills: Arc::default(),
            position: PositionStatus::Unavailable(PositionUnavailable::IncompleteHistory),
            from_ms: None,
            loading: false,
            warning: None,
        }
    }
}

pub struct SpikeView {
    pub pair: String,
    pub ratio: Option<f64>,
    pub volume: f64,
    pub baseline: f64,
    pub change: Option<f64>,
    pub count: usize,
    pub window_end: u64,
}

#[derive(Clone, Copy)]
pub struct ScanConfig {
    pub enabled: bool,
    pub multiple: f64,
    pub min_trades: usize,
    pub min_idr_volume: f64,
    pub min_usdt_volume: f64,
    pub window_minutes: u64,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            multiple: 3.0,
            min_trades: 5,
            min_idr_volume: 1_000_000.0,
            min_usdt_volume: 65.0,
            window_minutes: 5,
        }
    }
}

#[derive(Clone)]
pub struct OrderDraft {
    pub pair: String,
    pub side: Side,
    pub price: String,
    pub amount: String,
}

pub enum Command {
    RefreshMarkets,
    SelectMarket(String),
    SelectTimeframe(Timeframe),
    RequestNews,
    RefreshNews,
    Connect {
        version: ApiVersion,
        key: String,
        secret: String,
    },
    Disconnect,
    RefreshAccount,
    WatchAccountHistory(bool),
    Submit(OrderDraft),
    Cancel(OrderView),
    SetScan(ScanConfig),
}

pub enum Event {
    Markets(Vec<PairView>),
    Market(MarketView),
    Candles {
        pair: String,
        timeframe: Timeframe,
        result: Result<Vec<CandleView>, String>,
    },
    News {
        pair: String,
        result: Result<Vec<NewsView>, String>,
    },
    Account {
        pair: String,
        balances: Vec<BalanceView>,
        orders: Vec<OrderView>,
        orders_current: bool,
    },
    AccountHistory {
        pair: String,
        state: AccountHistoryState,
    },
    Connected,
    Disconnected,
    ConnectionFailed(String),
    Spikes(Vec<SpikeView>),
    ScanStatus(String),
    Notice(String),
    Error(String),
    ActionFinished {
        message: String,
        error: bool,
    },
}

#[derive(Clone)]
struct Events {
    sender: Sender<Event>,
    context: egui::Context,
}

impl Events {
    fn emit(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            self.context.request_repaint();
        }
    }
}

enum PublicCommand {
    Refresh,
    Select(String),
}

enum PrivateCommand {
    Connect(Credentials),
    Disconnect,
    Select(String),
    Refresh,
    WatchHistory(bool),
    Submit(OrderDraft),
    Cancel(OrderView),
}

enum ChartCommand {
    Select(String),
    Timeframe(Timeframe),
}

struct NewsRequest {
    pair: String,
    force: bool,
}

pub struct Worker {
    market: Sender<PublicCommand>,
    private: Sender<PrivateCommand>,
    scan: Sender<ScanConfig>,
    chart: Sender<ChartCommand>,
    news: Sender<NewsRequest>,
    selection: RefCell<String>,
    events: Receiver<Event>,
    pairs: Markets,
}

impl Worker {
    pub fn start(exchange: Indodax, context: egui::Context) -> Self {
        let exchange = Arc::new(exchange);
        let pairs = Markets::default();
        let (sender, events) = mpsc::channel();
        let events_sink = Events { sender, context };
        let (market, market_rx) = mpsc::channel();
        let (private, private_rx) = mpsc::channel();
        let (scan, scan_rx) = mpsc::channel();
        let (chart, chart_rx) = mpsc::channel();
        let (news, news_rx) = mpsc::channel();

        let market_api = exchange.clone();
        let market_pairs = pairs.clone();
        let market_events = events_sink.clone();
        thread::spawn(move || public_loop(market_api, market_pairs, market_rx, market_events));

        let private_api = exchange.clone();
        let private_pairs = pairs.clone();
        let private_events = events_sink.clone();
        thread::spawn(move || private_loop(private_api, private_pairs, private_rx, private_events));

        let chart_api = exchange.clone();
        let chart_pairs = pairs.clone();
        let chart_events = events_sink.clone();
        thread::spawn(move || chart_loop(chart_api, chart_pairs, chart_rx, chart_events));

        let news_pairs = pairs.clone();
        let news_events = events_sink.clone();
        thread::spawn(move || news_loop(news_pairs, news_rx, news_events));

        let scan_pairs = pairs.clone();
        thread::spawn(move || scan_loop(exchange, scan_pairs, scan_rx, events_sink));

        Self {
            market,
            private,
            scan,
            chart,
            news,
            selection: RefCell::new(String::new()),
            events,
            pairs,
        }
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        let failed = match command {
            Command::RefreshMarkets => self.market.send(PublicCommand::Refresh).is_err(),
            Command::SelectMarket(id) => {
                let market = self.market.send(PublicCommand::Select(id.clone()));
                let private = self.private.send(PrivateCommand::Select(id.clone()));
                let chart = self.chart.send(ChartCommand::Select(id.clone()));
                self.selection.replace(id);
                market.is_err() || private.is_err() || chart.is_err()
            }
            Command::SelectTimeframe(timeframe) => {
                self.chart.send(ChartCommand::Timeframe(timeframe)).is_err()
            }
            request @ (Command::RequestNews | Command::RefreshNews) => self
                .news
                .send(NewsRequest {
                    pair: self.selection.borrow().clone(),
                    force: matches!(request, Command::RefreshNews),
                })
                .is_err(),
            Command::Connect {
                version,
                key,
                secret,
            } => self
                .private
                .send(PrivateCommand::Connect(Credentials::new(
                    version, key, secret,
                )))
                .is_err(),
            Command::Disconnect => self.private.send(PrivateCommand::Disconnect).is_err(),
            Command::RefreshAccount => self.private.send(PrivateCommand::Refresh).is_err(),
            Command::WatchAccountHistory(watching) => self
                .private
                .send(PrivateCommand::WatchHistory(watching))
                .is_err(),
            Command::Submit(draft) => self.private.send(PrivateCommand::Submit(draft)).is_err(),
            Command::Cancel(order) => self.private.send(PrivateCommand::Cancel(order)).is_err(),
            Command::SetScan(config) => self.scan.send(config).is_err(),
        };
        if failed {
            return Err("Layanan latar belakang berhenti. Buka ulang Nusa IDXAPP.".into());
        }
        Ok(())
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn review(&self, draft: &OrderDraft) -> Result<String, String> {
        let pair = pair_by_id(&self.pairs, &draft.pair)?;
        let order = exchange::validate_order(&pair, &draft.price, &draft.amount)
            .map_err(|err| err.to_string())?;
        Ok(format!(
            "{} {}",
            decimal_text(order.notional),
            pair.base_currency.to_uppercase()
        ))
    }
}

fn pair_by_id(markets: &Markets, id: &str) -> Result<Pair, String> {
    markets
        .read()
        .unwrap()
        .get(id)
        .cloned()
        .ok_or_else(|| "Pair tidak ditemukan pada daftar pasar Indodax.".into())
}

fn decimal_text(value: Decimal) -> String {
    value.normalize().to_string()
}

fn number(value: Option<Decimal>) -> Option<f64> {
    value.and_then(|value| value.to_f64())
}

fn quote_to_idr(quote: &str, tickers: &HashMap<String, Ticker>) -> Option<Decimal> {
    if quote.eq_ignore_ascii_case("idr") {
        return Some(Decimal::ONE);
    }
    tickers
        .get(&format!("{}_idr", quote.to_ascii_lowercase()))
        .and_then(|ticker| ticker.last)
        .filter(|rate| *rate > Decimal::ZERO)
}

pub fn order_book_total_idr(
    price: Decimal,
    quantity: Decimal,
    quote_to_idr: Option<Decimal>,
) -> Option<Decimal> {
    price.checked_mul(quantity)?.checked_mul(quote_to_idr?)
}

fn view_pair(pair: &Pair, tickers: &HashMap<String, Ticker>, mark_fresh: bool) -> PairView {
    let ticker = tickers.get(&pair.ticker_id);
    let last = ticker.and_then(|ticker| number(ticker.last));
    let change = last
        .zip(ticker.and_then(|ticker| number(ticker.previous_24h)))
        .filter(|(_, previous)| *previous > 0.0)
        .map(|(last, previous)| 100.0 * (last / previous - 1.0));
    PairView {
        id: pair.id.clone(),
        base: pair.traded_currency_unit.to_uppercase(),
        account_asset: pair.traded_currency.to_uppercase(),
        quote: pair.base_currency.to_uppercase(),
        quote_to_idr: quote_to_idr(&pair.base_currency, tickers),
        name: if pair.asset_name.is_empty() {
            pair.description.clone()
        } else {
            pair.asset_name.clone()
        },
        last,
        last_decimal: ticker.filter(|_| mark_fresh).and_then(|ticker| ticker.last),
        change,
        volume: ticker.and_then(|ticker| number(ticker.volume_quote)),
        high: ticker.and_then(|ticker| number(ticker.high)),
        low: ticker.and_then(|ticker| number(ticker.low)),
        active: pair.is_active(),
        min_notional: decimal_text(pair.trade_min_base_currency),
        price_increment: decimal_text(pair.price_increment),
        quantity_increment: decimal_text(pair.quantity_increment),
    }
}

fn public_loop(api: Arc<Indodax>, markets: Markets, rx: Receiver<PublicCommand>, events: Events) {
    let mut selected = String::new();
    let mut pairs_at = Instant::now();
    let mut summary_at = pairs_at;
    let mut depth_at = pairs_at;
    let mut tickers = HashMap::new();
    let mut mark_fresh = false;
    let mut market_error = None;
    let mut pair_error = None;
    let mut depth_error = None;
    let mut manual_refresh = false;

    loop {
        let command = match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        for command in command.into_iter().chain(rx.try_iter()) {
            match command {
                PublicCommand::Refresh => {
                    manual_refresh = true;
                    pairs_at = Instant::now();
                    summary_at = pairs_at;
                    depth_at = pairs_at;
                }
                PublicCommand::Select(id) => {
                    selected = id;
                    depth_at = Instant::now();
                    depth_error = None;
                }
            }
        }

        let mut changed = false;
        if Instant::now() >= pairs_at {
            match api.pairs() {
                Ok(pairs) if !pairs.is_empty() => {
                    *markets.write().unwrap() = pairs
                        .into_iter()
                        .map(|pair| (pair.id.clone(), pair))
                        .collect();
                    pair_error = None;
                    changed = true;
                    pairs_at = Instant::now() + PAIR_REFRESH;
                }
                result => {
                    let error = result
                        .err()
                        .map(|err| err.to_string())
                        .unwrap_or_else(|| "Daftar pair kosong.".into());
                    report_error(&events, &mut pair_error, "Daftar pasar", error);
                    pairs_at = Instant::now() + SUMMARY_REFRESH;
                }
            }
        }

        if Instant::now() >= summary_at {
            summary_at = Instant::now() + SUMMARY_REFRESH;
            match api.summaries() {
                Ok(values) => {
                    tickers = values;
                    mark_fresh = true;
                    market_error = None;
                    changed = true;
                }
                Err(err) => {
                    changed |= mark_fresh;
                    mark_fresh = false;
                    report_error(
                        &events,
                        &mut market_error,
                        "Ringkasan pasar",
                        err.to_string(),
                    );
                }
            }
        }
        if changed {
            let mut views: Vec<_> = {
                let mut available = markets.write().unwrap();
                available
                    .values_mut()
                    .map(|pair| {
                        if let Some(ticker) = tickers.get(&pair.ticker_id) {
                            pair.asset_name.clone_from(&ticker.name);
                        }
                        view_pair(pair, &tickers, mark_fresh)
                    })
                    .collect()
            };
            views.sort_by(|a, b| a.base.cmp(&b.base).then(a.quote.cmp(&b.quote)));
            events.emit(Event::Markets(views));
            if manual_refresh && pair_error.is_none() && market_error.is_none() {
                events.emit(Event::Notice("Data pasar diperbarui.".into()));
            }
        }

        manual_refresh = false;
        if !selected.is_empty() && Instant::now() >= depth_at {
            depth_at = Instant::now() + DEPTH_REFRESH;
            if let Ok(pair) = pair_by_id(&markets, &selected) {
                if !pair.is_active() {
                    events.emit(Event::Market(MarketView {
                        id: pair.id,
                        bids: vec![],
                        asks: vec![],
                        updated_at: unix_now(),
                    }));
                    continue;
                }
                match api.depth(&pair) {
                    Ok((bids, asks)) => {
                        depth_error = None;
                        events.emit(Event::Market(MarketView {
                            id: pair.id,
                            bids,
                            asks,
                            updated_at: unix_now(),
                        }));
                    }
                    Err(err) => {
                        report_error(&events, &mut depth_error, "Buku order", err.to_string())
                    }
                }
            }
        }
    }
}

fn report_error(events: &Events, previous: &mut Option<String>, context: &str, error: String) {
    if previous.as_ref() != Some(&error) {
        events.emit(Event::Error(format!("{context} · {error}")));
        *previous = Some(error);
    }
}

fn chart_loop(api: Arc<Indodax>, markets: Markets, rx: Receiver<ChartCommand>, events: Events) {
    use exchange::CandleRange;

    let mut pair_id = String::new();
    let mut timeframe = Timeframe::default();
    let mut due = Instant::now();

    loop {
        let wait = if pair_id.is_empty() {
            Duration::from_secs(60)
        } else {
            due.saturating_duration_since(Instant::now())
        };
        let first = match rx.recv_timeout(wait) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let mut changed = false;
        for command in first.into_iter().chain(rx.try_iter()) {
            match command {
                ChartCommand::Select(id) => pair_id = id,
                ChartCommand::Timeframe(range) => timeframe = range,
            }
            changed = true;
        }
        if changed {
            // Coalesce navigation while the user moves through the market list.
            due = Instant::now() + Duration::from_millis(140);
        }
        if pair_id.is_empty() || Instant::now() < due {
            continue;
        }

        let (range, refresh) = match timeframe {
            Timeframe::H1 => (CandleRange::Hour1, 20),
            Timeframe::H4 => (CandleRange::Hour4, 35),
            Timeframe::D1 => (CandleRange::Day1, 60),
            Timeframe::W1 => (CandleRange::Week1, 90),
        };
        let result = pair_by_id(&markets, &pair_id).and_then(|pair| {
            api.candles(&pair, range)
                .map(|candles| {
                    candles
                        .into_iter()
                        .map(|candle| CandleView {
                            time: candle.timestamp_secs,
                            open: candle.open,
                            high: candle.high,
                            low: candle.low,
                            close: candle.close,
                            volume: candle.volume,
                        })
                        .collect()
                })
                .map_err(|err| format!("Grafik {} · {err}", range.label()))
        });
        events.emit(Event::Candles {
            pair: pair_id.clone(),
            timeframe,
            result,
        });
        due = Instant::now() + Duration::from_secs(refresh);
    }
}

fn news_loop(markets: Markets, rx: Receiver<NewsRequest>, events: Events) {
    const CACHE_DURATION: Duration = Duration::from_secs(300);
    let mut cache: HashMap<String, (Instant, Vec<NewsView>)> = HashMap::new();
    while let Ok(request) = rx.recv() {
        let request = rx.try_iter().last().unwrap_or(request);
        if request.pair.is_empty() {
            continue;
        }

        cache.retain(|_, (time, _)| time.elapsed() < CACHE_DURATION);
        let result = pair_by_id(&markets, &request.pair).and_then(|pair| {
            let symbol = pair.traded_currency_unit;
            let asset = if pair.asset_name.is_empty() {
                pair.coingecko_id.replace('-', " ")
            } else {
                pair.asset_name
            };
            let cache_key = if pair.coingecko_id.is_empty() {
                symbol.to_uppercase()
            } else {
                pair.coingecko_id
            };
            if !request.force
                && let Some((_, items)) = cache.get(&cache_key)
            {
                return Ok(items.clone());
            }
            let articles = fetch_asset_news(&symbol, &asset)?;
            let items: Vec<_> = articles
                .into_iter()
                .map(|article| {
                    let published_at = article
                        .published_at
                        .and_then(|time| time.checked_add(7 * 3600))
                        .and_then(|time| DateTime::from_timestamp(time, 0))
                        .map(|time| time.format("%d/%m/%Y %H:%M WIB").to_string());
                    NewsView {
                        title: article.title,
                        source: if article.via_google_news {
                            format!("{} via Google News", article.publisher)
                        } else {
                            article.publisher
                        },
                        url: article.url,
                        published_at,
                    }
                })
                .collect();
            cache.insert(cache_key, (Instant::now(), items.clone()));
            Ok(items)
        });
        events.emit(Event::News {
            pair: request.pair,
            result,
        });
    }
}

fn balance_views(balances: &[Balance]) -> Vec<BalanceView> {
    let mut views: Vec<_> = balances
        .iter()
        .filter(|balance| !balance.free.is_zero() || !balance.locked.is_zero())
        .map(|balance| BalanceView {
            asset: balance.asset.to_uppercase(),
            available: decimal_text(balance.free),
            hold: decimal_text(balance.locked),
        })
        .collect();
    views.sort_unstable_by(|a, b| a.asset.cmp(&b.asset));
    views
}

fn order_views(pair: &str, orders: &[OpenOrder]) -> Vec<OrderView> {
    orders
        .iter()
        .map(|order| OrderView {
            pair: pair.to_string(),
            id: order.id.clone(),
            side: order.side.label().to_string(),
            price: order.price.map(decimal_text).unwrap_or_else(|| "—".into()),
            amount: order
                .remaining
                .map(|remaining| {
                    format!(
                        "{} {}",
                        decimal_text(remaining),
                        order.remaining_asset.to_uppercase()
                    )
                })
                .unwrap_or_else(|| "—".into()),
            kind: order.kind.to_uppercase(),
        })
        .collect()
}

fn private_loop(api: Arc<Indodax>, markets: Markets, rx: Receiver<PrivateCommand>, events: Events) {
    let mut credentials: Option<Credentials> = None;
    let mut selected = String::new();
    let mut account_cache = AccountCache::default();
    let mut refresh_at = Instant::now();
    let mut watching_history = false;

    loop {
        let mut history_changed = false;
        let mut retry_history = false;
        let command = match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        for command in command.into_iter().chain(rx.try_iter()) {
            match command {
                PrivateCommand::Connect(new_credentials) => {
                    credentials = None;
                    account_cache = AccountCache::default();
                    match api.account(&new_credentials) {
                        Ok(balances) => {
                            events.emit(Event::Connected);
                            emit_account(
                                &api,
                                &new_credentials,
                                &markets,
                                &selected,
                                &events,
                                &mut account_cache,
                                balances,
                            );
                            credentials = Some(new_credentials);
                            refresh_at = Instant::now() + ACCOUNT_REFRESH;
                            history_changed = true;
                        }
                        Err(err) => events.emit(Event::ConnectionFailed(err.to_string())),
                    }
                }
                PrivateCommand::Disconnect => {
                    credentials = None;
                    account_cache = AccountCache::default();
                    events.emit(Event::Disconnected);
                }
                PrivateCommand::Select(pair) => {
                    selected = pair;
                    refresh_at = Instant::now();
                    history_changed = true;
                }
                PrivateCommand::Refresh => {
                    refresh_at = Instant::now();
                    retry_history = true;
                }
                PrivateCommand::WatchHistory(watching) => {
                    if watching && !watching_history {
                        history_changed = true;
                    }
                    watching_history = watching;
                }
                PrivateCommand::Submit(draft) => {
                    let result = (|| {
                        let credentials = credentials
                            .as_ref()
                            .ok_or("Sambungkan akun terlebih dahulu.")?;
                        let pair = pair_by_id(&markets, &draft.pair)?;
                        api.place_order(credentials, &pair, draft.side, &draft.price, &draft.amount)
                            .map(|receipt| {
                                format!(
                                    "Order diterima Indodax · ID {} · Ref {}",
                                    receipt.order_id, receipt.client_order_id
                                )
                            })
                            .map_err(action_error)
                    })();
                    finish_action(&events, result);
                    refresh_at = Instant::now();
                    retry_history = true;
                }
                PrivateCommand::Cancel(view) => {
                    let result = (|| {
                        let credentials = credentials
                            .as_ref()
                            .ok_or("Sambungkan akun terlebih dahulu.")?;
                        let pair = pair_by_id(&markets, &view.pair)?;
                        let cached = (account_cache.orders.0 == view.pair)
                            .then_some(&account_cache.orders.1)
                            .and_then(|orders| orders.iter().find(|order| order.id == view.id));
                        let fresh;
                        let order = if let Some(cached) = cached {
                            cached
                        } else {
                            fresh = api
                                .open_orders(credentials, &pair)
                                .map_err(|err| err.to_string())?;
                            fresh
                                .iter()
                                .find(|order| order.id == view.id)
                                .ok_or("Order sudah tidak tercantum di daftar order terbuka.")?
                        };
                        api.cancel_order(credentials, &pair, order)
                            .map(|()| format!("Order {} dibatalkan.", order.id))
                            .map_err(action_error)
                    })();
                    finish_action(&events, result);
                    refresh_at = Instant::now();
                    retry_history = true;
                }
            }
        }

        if let Some(credentials) = credentials
            .as_ref()
            .filter(|_| Instant::now() >= refresh_at)
        {
            refresh_at = Instant::now() + ACCOUNT_REFRESH;
            history_changed = true;
            match api.account(credentials) {
                Ok(balances) => emit_account(
                    &api,
                    credentials,
                    &markets,
                    &selected,
                    &events,
                    &mut account_cache,
                    balances,
                ),
                Err(err) => {
                    account_cache.balances = None;
                    report_error(&events, &mut account_cache.error, "Akun", err.to_string())
                }
            }
        }
        if watching_history
            && let Some(credentials) = credentials.as_ref()
            && let Ok(pair) = pair_by_id(&markets, &selected)
        {
            let now = api.history_now_ms().unwrap_or_else(|_| unix_ms());
            let history = cached_history(&mut account_cache.histories, &selected, now);
            if retry_history {
                history.warning = None;
                history.refresh_at = Instant::now();
                history_changed = true;
            }
            let pending_window = history.pending_window(now);
            if let Some((from, to)) = pending_window {
                let result = api.trade_history(credentials, &pair, from, to);
                history.accept_window(result);
                history_changed = true;
            }
            if history_changed {
                let wallet_quote = markets.read().unwrap().values().any(|market| {
                    market
                        .base_currency
                        .eq_ignore_ascii_case(&pair.traded_currency)
                        || market
                            .base_currency
                            .eq_ignore_ascii_case(&pair.traded_currency_unit)
                });
                events.emit(Event::AccountHistory {
                    pair: selected.clone(),
                    state: history.view(&pair, account_cache.balances.as_deref(), wallet_quote),
                });
            }
        }
    }
}

#[derive(Default)]
struct AccountCache {
    orders: (String, Vec<OpenOrder>),
    error: Option<String>,
    balances: Option<Vec<Balance>>,
    histories: HashMap<String, HistoryEntry>,
}

struct HistoryEntry {
    fills: Arc<Vec<TradeFill>>,
    lower_limit: u64,
    initial_end: u64,
    covered_from: Option<u64>,
    warning: Option<String>,
    refresh_at: Instant,
    used_at: Instant,
}

impl HistoryEntry {
    fn new(now: u64) -> Self {
        Self {
            fills: Arc::default(),
            lower_limit: now.saturating_sub(HISTORY_LOOKBACK_MS),
            initial_end: now,
            covered_from: None,
            warning: None,
            refresh_at: Instant::now(),
            used_at: Instant::now(),
        }
    }

    fn complete(&self) -> bool {
        self.covered_from == Some(self.lower_limit)
    }

    fn pending_window(&mut self, now: u64) -> Option<(u64, u64)> {
        if self.warning.is_some() {
            return None;
        }
        if !self.complete() {
            // Small overlap protects both inclusive boundaries and legacy second granularity.
            let to = self.covered_from.map_or(self.initial_end, |from| {
                (from + HISTORY_OVERLAP_MS).min(self.initial_end)
            });
            return Some((
                to.saturating_sub(HISTORY_WINDOW_MS).max(self.lower_limit),
                to,
            ));
        }
        if Instant::now() < self.refresh_at || now <= self.initial_end {
            return None;
        }
        if now - self.initial_end > HISTORY_WINDOW_MS - HISTORY_OVERLAP_MS {
            *self = Self::new(now);
            return self.pending_window(now);
        }
        Some((self.initial_end.saturating_sub(HISTORY_OVERLAP_MS), now))
    }

    fn accept_window(&mut self, result: Result<exchange::TradeHistory, exchange::ApiError>) {
        let window = match result {
            Ok(window) => window,
            Err(err) => {
                self.warning = Some(err.to_string());
                return;
            }
        };
        if !window.fills.is_empty() {
            let fills = Arc::make_mut(&mut self.fills);
            fills.extend(window.fills);
            fills.sort_unstable_by(|a, b| {
                b.timestamp_ms
                    .cmp(&a.timestamp_ms)
                    .then_with(|| {
                        b.trade_id
                            .parse::<u64>()
                            .ok()
                            .cmp(&a.trade_id.parse::<u64>().ok())
                    })
                    .then_with(|| b.trade_id.cmp(&a.trade_id))
                    .then_with(|| b.order_id.cmp(&a.order_id))
                    .then_with(|| (b.side == Side::Buy).cmp(&(a.side == Side::Buy)))
            });
            fills.dedup_by(|a, b| {
                a.trade_id == b.trade_id && a.order_id == b.order_id && a.side == b.side
            });
        }
        if !window.complete {
            self.warning = window
                .warning
                .or_else(|| Some("Sebagian transaksi tidak dikembalikan oleh Indodax.".into()));
            return;
        }
        if !self.complete() {
            self.covered_from = Some(window.from_ms);
        }
        if self.complete() {
            self.initial_end = window.to_ms.max(self.initial_end);
            self.refresh_at = Instant::now() + HISTORY_REFRESH;
        }
    }

    fn view(
        &self,
        pair: &Pair,
        balances: Option<&[Balance]>,
        used_as_quote: bool,
    ) -> AccountHistoryState {
        let base = &pair.traded_currency;
        let symbol = &pair.traded_currency_unit;
        let balance = balances.and_then(|balances| {
            balances
                .iter()
                .find(|item| item.asset.eq_ignore_ascii_case(base))
                .or_else(|| {
                    balances
                        .iter()
                        .find(|item| item.asset.eq_ignore_ascii_case(symbol))
                })
                .map_or(Some(Decimal::ZERO), |item| {
                    item.free.checked_add(item.locked)
                })
        });
        let loading = !self.complete() && self.warning.is_none();
        let position = match balance {
            None => PositionStatus::Unavailable(PositionUnavailable::InvalidBalance),
            Some(balance) => {
                let complete = self.complete() && self.warning.is_none();
                let fills: Vec<_> = if complete && balance > Decimal::ZERO && !used_as_quote {
                    self.fills
                        .iter()
                        .rev()
                        .map(|fill| position_fill(fill, pair))
                        .collect()
                } else {
                    Vec::new()
                };
                calculate_position(PositionInput {
                    fills: &fills,
                    history_complete: complete,
                    other_pair_activity: used_as_quote,
                    asset_balance: balance,
                    balance_tolerance: Decimal::ZERO,
                    mark_price: None,
                })
            }
        };
        AccountHistoryState {
            fills: Arc::clone(&self.fills),
            position,
            from_ms: self.covered_from,
            loading,
            warning: self.warning.clone(),
        }
    }
}

fn cached_history<'a>(
    histories: &'a mut HashMap<String, HistoryEntry>,
    selected: &str,
    now: u64,
) -> &'a mut HistoryEntry {
    if !histories.contains_key(selected)
        && histories.len() >= HISTORY_CACHE_PAIRS
        && let Some(oldest) = histories.iter().min_by_key(|(_, entry)| entry.used_at)
    {
        let oldest = oldest.0.clone();
        histories.remove(&oldest);
    }
    let history = histories
        .entry(selected.to_string())
        .or_insert_with(|| HistoryEntry::new(now));
    history.used_at = Instant::now();
    history
}

fn position_fill(fill: &TradeFill, pair: &Pair) -> PositionFill {
    let fee = match &fill.commission {
        None => PositionFee::Unknown,
        Some(fee) if fee.amount.is_zero() => PositionFee::Zero,
        Some(fee) => match fee.asset.as_deref() {
            Some(asset)
                if asset.eq_ignore_ascii_case(&pair.traded_currency)
                    || asset.eq_ignore_ascii_case(&pair.traded_currency_unit) =>
            {
                PositionFee::Base(fee.amount)
            }
            Some(asset) if asset.eq_ignore_ascii_case(&pair.base_currency) => {
                PositionFee::Quote(fee.amount)
            }
            Some(_) => PositionFee::Other,
            None => PositionFee::Unknown,
        },
    };
    PositionFill {
        side: match fill.side {
            Side::Buy => PositionSide::Buy,
            Side::Sell => PositionSide::Sell,
        },
        base_quantity: fill.quantity,
        quote_quantity: fill.quote_quantity,
        quote_quantity_estimated: !fill.quote_quantity_exact,
        fee,
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn emit_account(
    api: &Indodax,
    credentials: &Credentials,
    markets: &Markets,
    selected: &str,
    events: &Events,
    cache: &mut AccountCache,
    balances: Vec<Balance>,
) {
    let mut orders = Vec::new();
    let mut orders_current = false;
    if let Ok(pair) = pair_by_id(markets, selected) {
        match api.open_orders(credentials, &pair) {
            Ok(values) => {
                orders = order_views(selected, &values);
                cache.orders = (selected.to_string(), values);
                orders_current = true;
                cache.error = None;
            }
            Err(err) => {
                // Keep known orders visible during a temporary read failure.
                if cache.orders.0 == selected {
                    orders = order_views(selected, &cache.orders.1);
                }
                report_error(events, &mut cache.error, "Order terbuka", err.to_string());
            }
        }
    }
    let views = balance_views(&balances);
    cache.balances = Some(balances);
    events.emit(Event::Account {
        pair: selected.to_string(),
        balances: views,
        orders,
        orders_current,
    });
}

fn action_error(err: exchange::ApiError) -> String {
    if err.outcome_uncertain() {
        return format!("Status perlu diperiksa · {err}");
    }
    err.to_string()
}

fn finish_action(events: &Events, result: Result<String, String>) {
    let (message, error) = match result {
        Ok(message) => (message, false),
        Err(message) => (message, true),
    };
    events.emit(Event::ActionFinished { message, error });
}

struct ScanResult {
    id: String,
    observed_at: u64,
    snapshot: Result<Vec<MarketTrade>, bool>,
}

fn scan_fetch(api: Arc<Indodax>, jobs: Arc<Mutex<Receiver<Pair>>>, results: Sender<ScanResult>) {
    loop {
        let job = jobs.lock().unwrap().recv();
        let Ok(pair) = job else { break };
        let observed_at = unix_now();
        let snapshot = api
            .trades(&pair)
            .map_err(|err| err.is_rate_limited())
            .and_then(|trades| {
                trades
                    .into_iter()
                    .map(|trade| {
                        let id = trade.id.parse().map_err(|_| false)?;
                        let price = trade.price.to_f64().ok_or(false)?;
                        let quote_amount = trade.quote_quantity.to_f64().ok_or(false)?;
                        Ok(MarketTrade {
                            id,
                            timestamp: trade.timestamp_secs,
                            price,
                            quote_amount,
                        })
                    })
                    .collect()
            });
        if results
            .send(ScanResult {
                id: pair.id,
                observed_at,
                snapshot,
            })
            .is_err()
        {
            break;
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn scan_loop(api: Arc<Indodax>, markets: Markets, controls: Receiver<ScanConfig>, events: Events) {
    let (jobs_tx, jobs_rx) = mpsc::channel();
    let jobs_rx = Arc::new(Mutex::new(jobs_rx));
    let (results_tx, results_rx) = mpsc::channel();
    for _ in 0..SCAN_LANES {
        let (api, jobs, results) = (api.clone(), jobs_rx.clone(), results_tx.clone());
        thread::spawn(move || scan_fetch(api, jobs, results));
    }
    drop(jobs_rx);
    drop(results_tx);

    let mut config = ScanConfig::default();
    let mut detector = VolumeDetector::default();
    let mut in_flight = HashSet::new();
    let mut failed = HashSet::new();
    let mut observations = HashMap::new();
    let mut pairs = Vec::new();
    let mut next_index = 0;
    let mut next_scan = Instant::now();
    let mut publish_at = next_scan;
    let mut reload_at = next_scan;
    let mut cooldown = next_scan;

    loop {
        match controls.recv_timeout(SCAN_TICK) {
            Ok(update) => {
                config = controls.try_iter().last().unwrap_or(update);
                publish_at = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        let now = Instant::now();
        if now >= reload_at {
            let mut fresh: Vec<_> = markets
                .read()
                .unwrap()
                .values()
                .filter(|pair| pair.is_active())
                .cloned()
                .collect();
            fresh.sort_by(|a, b| a.id.cmp(&b.id));
            let resume = pairs.get(next_index).map(|pair: &Pair| pair.id.as_str());
            next_index = resume
                .and_then(|id| fresh.binary_search_by(|p| p.id.as_str().cmp(id)).ok())
                .unwrap_or_default();
            pairs = fresh;
            reload_at = now + Duration::from_secs(5);
        }

        for result in results_rx.try_iter() {
            in_flight.remove(&result.id);
            match result.snapshot {
                Ok(trades) if config.enabled => {
                    let has_more = trades.len() >= exchange::RECENT_TRADE_LIMIT;
                    if detector.ingest(&result.id, result.observed_at, &trades, has_more) {
                        observations.insert(result.id.clone(), result.observed_at);
                        failed.remove(&result.id);
                    } else {
                        failed.insert(result.id);
                    }
                }
                Err(rate_limited) => {
                    failed.insert(result.id);
                    if rate_limited {
                        cooldown = now + Duration::from_secs(60);
                    }
                }
                Ok(_) => {}
            }
        }

        if config.enabled
            && now >= cooldown
            && now >= next_scan
            && in_flight.len() < SCAN_LANES
            && !pairs.is_empty()
        {
            let pair = &pairs[next_index];
            next_index = (next_index + 1) % pairs.len();
            if in_flight.insert(pair.id.clone()) && jobs_tx.send(pair.clone()).is_err() {
                events.emit(Event::ScanStatus(
                    "Pemindai berhenti. Buka ulang Nusa IDXAPP.".into(),
                ));
                break;
            }
            next_scan = now + SCAN_INTERVAL;
        }

        if now >= publish_at {
            publish_at = now + Duration::from_secs(2);
            publish_scan(
                &events,
                &pairs,
                &detector,
                &observations,
                &failed,
                config,
                now < cooldown,
            );
        }
    }
}

fn publish_scan(
    events: &Events,
    pairs: &[Pair],
    detector: &VolumeDetector,
    observations: &HashMap<String, u64>,
    failed: &HashSet<String>,
    config: ScanConfig,
    cooling_down: bool,
) {
    if !config.enabled {
        events.emit(Event::Spikes(vec![]));
        events.emit(Event::ScanStatus("Pemindaian dijeda.".into()));
        return;
    }

    let now = unix_now();
    let mut sampled = 0;
    let mut ready = 0;
    let mut failures = 0;
    let mut spikes = Vec::new();
    let scan_seconds = (pairs.len() as u128 * SCAN_INTERVAL.as_millis()).div_ceil(1_000) as u64;
    let max_age = (scan_seconds * 2).max(90);
    let settings = DetectorConfig {
        window_seconds: config.window_minutes.clamp(1, 15) * 60,
        spike_multiple: config.multiple.max(1.01),
        min_trades: config.min_trades.max(1),
        ..DetectorConfig::default()
    };

    for pair in pairs {
        if failed.contains(&pair.id) {
            failures += 1;
            continue;
        }
        let Some(observed_at) = observations.get(&pair.id) else {
            continue;
        };
        if now.saturating_sub(*observed_at) > max_age {
            continue;
        }
        sampled += 1;
        let minimum = match pair.base_currency.as_str() {
            "idr" => config.min_idr_volume,
            "usdt" => config.min_usdt_volume,
            _ => 0.0,
        };
        let minimum = minimum.max(0.0);
        let Some(latest) = detector.evaluate(&pair.id, settings, minimum) else {
            continue;
        };
        ready += 1;
        let cutoff = now.saturating_sub(max_age + 60);
        let recent = (cutoff..=latest.window_end).rev().step_by(60);
        let reading = if latest.is_spike {
            Some(latest)
        } else {
            recent.skip(1).find_map(|end| {
                detector
                    .evaluate_at(&pair.id, settings, minimum, end)
                    .filter(|reading| reading.is_spike)
            })
        };
        if let Some(reading) = reading {
            spikes.push(SpikeView {
                pair: pair.id.clone(),
                ratio: reading.multiple,
                volume: reading.quote_volume,
                baseline: reading.baseline_quote_volume,
                change: reading.price_change_pct,
                count: reading.trade_count,
                window_end: reading.window_end,
            });
        }
    }
    spikes.sort_by(|a, b| {
        b.ratio
            .unwrap_or(0.0)
            .total_cmp(&a.ratio.unwrap_or(0.0))
            .then(a.pair.cmp(&b.pair))
    });
    let status = if pairs.is_empty() {
        "Menunggu daftar pair dari Indodax.".into()
    } else {
        let progress = format!(
            "{sampled}/{} pair terpantau · {ready} dengan riwayat cukup",
            pairs.len()
        );
        if cooling_down {
            format!("{progress} · Menunggu batas permintaan API")
        } else if failures > 0 {
            format!("{progress} · {failures} gagal dibaca pada pemindaian terakhir")
        } else {
            progress
        }
    };
    events.emit(Event::Spikes(spikes));
    events.emit(Event::ScanStatus(status));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_windows_cover_the_lookback_and_keep_refresh_incremental() {
        let now = 1_790_000_000_123;
        let mut history = HistoryEntry::new(now);
        let mut previous_start = None;
        let mut windows = 0;
        while !history.complete() {
            let (from, to) = history.pending_window(now).unwrap();
            assert!(from < to && to - from <= exchange::TRADE_HISTORY_WINDOW_MS);
            assert!(previous_start.is_none_or(|previous| from < previous && to > previous));
            history.accept_window(Ok(exchange::TradeHistory {
                fills: Vec::new(),
                complete: true,
                from_ms: from,
                to_ms: to,
                warning: None,
            }));
            windows += 1;
            previous_start = Some(from);
        }
        assert_eq!(windows, 53);
        assert_eq!(previous_start, Some(now - HISTORY_LOOKBACK_MS));
        assert_eq!(history.pending_window(now + 1000), None);
        history.refresh_at = Instant::now();
        assert_eq!(
            history.pending_window(now + 60_000),
            Some((now - HISTORY_OVERLAP_MS, now + 60_000))
        );
    }

    #[test]
    fn book_total_uses_the_level_price_and_quantity_in_rupiah() {
        let price = Decimal::from(1_097_492_000);
        let quantity = Decimal::new(72_264_291, 8);
        assert_eq!(
            order_book_total_idr(price, quantity, Some(Decimal::ONE)),
            Some(Decimal::new(79_309_481_258_172, 5))
        );
    }

    #[test]
    fn usdt_book_total_requires_a_valid_conversion_rate() {
        let price = Decimal::new(10_125, 3);
        let quantity = Decimal::new(25, 1);
        let mut tickers = HashMap::new();
        assert_eq!(quote_to_idr("IDR", &tickers), Some(Decimal::ONE));
        assert_eq!(
            order_book_total_idr(price, quantity, quote_to_idr("USDT", &tickers)),
            None
        );
        let usdt = Ticker {
            last: Some(Decimal::from(16_000)),
            volume_quote: None,
            previous_24h: None,
            high: None,
            low: None,
            name: String::new(),
        };
        tickers.insert("usdt_idr".into(), usdt);
        assert_eq!(
            order_book_total_idr(price, quantity, quote_to_idr("USDT", &tickers)),
            Some(Decimal::from(405_000))
        );
        tickers.get_mut("usdt_idr").unwrap().last = Some(Decimal::ZERO);
        assert_eq!(quote_to_idr("USDT", &tickers), None);
    }

    #[test]
    #[ignore = "requires read-only access to the live Indodax public API"]
    fn public_indodax_smoke() {
        let api = Indodax::new().unwrap();
        let pairs = api.pairs().unwrap();
        let tickers = api.summaries().unwrap();
        assert!(pairs.len() > 100);
        assert!(
            pairs
                .iter()
                .filter(|pair| pair.is_active())
                .filter(|pair| tickers.contains_key(&pair.ticker_id))
                .count()
                > 100
        );
        for id in ["btcidr", "btcusdt"] {
            let pair = pairs.iter().find(|pair| pair.id == id).unwrap();
            assert!(pair.is_active());
            let view = view_pair(pair, &tickers, true);
            assert!(view.last.is_some_and(|price| price > 0.0));
            assert!(view.quote_to_idr.is_some_and(|rate| rate > Decimal::ZERO));
            assert!(view.volume.is_some_and(|volume| volume > 0.0));
            let trades = api.trades(pair).unwrap();
            assert!(!trades.is_empty());
            assert!(trades.iter().all(|trade| trade.id.parse::<u64>().is_ok()));
            let (bids, asks) = api.depth(pair).unwrap();
            assert!(!bids.is_empty() && !asks.is_empty());
        }
        println!(
            "{} pair ditemukan, {} aktif",
            pairs.len(),
            pairs.iter().filter(|pair| pair.is_active()).count()
        );
    }
}
