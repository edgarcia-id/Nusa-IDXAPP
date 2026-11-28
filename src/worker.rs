use crate::detector::{DetectorConfig, MarketTrade, VolumeDetector};
use crate::exchange::{self, Balance, Credentials, Indodax, OpenOrder, Pair, Ticker};
use crate::news::fetch_asset_news;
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

pub use crate::exchange::{ApiVersion, Side};

const PAIR_REFRESH: Duration = Duration::from_secs(600);
const SUMMARY_REFRESH: Duration = Duration::from_secs(12);
const DEPTH_REFRESH: Duration = Duration::from_secs(7);
const ACCOUNT_REFRESH: Duration = Duration::from_secs(25);
const SCAN_INTERVAL: Duration = Duration::from_millis(290);
const SCAN_LANES: usize = 4;
const SCAN_TICK: Duration = Duration::from_millis(20);

type Markets = Arc<RwLock<HashMap<String, Pair>>>;

#[derive(Clone)]
pub struct PairView {
    pub id: String,
    pub base: String,
    pub quote: String,
    pub quote_to_idr: Option<Decimal>,
    pub name: String,
    pub last: Option<f64>,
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

fn view_pair(pair: &Pair, tickers: &HashMap<String, Ticker>) -> PairView {
    let ticker = tickers.get(&pair.ticker_id);
    let last = ticker.and_then(|ticker| number(ticker.last));
    let change = last
        .zip(ticker.and_then(|ticker| number(ticker.previous_24h)))
        .filter(|(_, previous)| *previous > 0.0)
        .map(|(last, previous)| 100.0 * (last / previous - 1.0));
    PairView {
        id: pair.id.clone(),
        base: pair.traded_currency_unit.to_uppercase(),
        quote: pair.base_currency.to_uppercase(),
        quote_to_idr: quote_to_idr(&pair.base_currency, tickers),
        name: if pair.asset_name.is_empty() {
            pair.description.clone()
        } else {
            pair.asset_name.clone()
        },
        last,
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
                    market_error = None;
                    changed = true;
                }
                Err(err) => report_error(
                    &events,
                    &mut market_error,
                    "Ringkasan pasar",
                    err.to_string(),
                ),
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
                        view_pair(pair, &tickers)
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

fn balance_views(mut balances: Vec<Balance>) -> Vec<BalanceView> {
    balances.retain(|balance| !balance.free.is_zero() || !balance.locked.is_zero());
    balances.sort_by(|a, b| a.asset.cmp(&b.asset));
    balances
        .into_iter()
        .map(|balance| BalanceView {
            asset: balance.asset.to_uppercase(),
            available: decimal_text(balance.free),
            hold: decimal_text(balance.locked),
        })
        .collect()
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

    loop {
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
                }
                PrivateCommand::Refresh => refresh_at = Instant::now(),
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
                }
            }
        }

        if let Some(credentials) = credentials
            .as_ref()
            .filter(|_| Instant::now() >= refresh_at)
        {
            refresh_at = Instant::now() + ACCOUNT_REFRESH;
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
                    report_error(&events, &mut account_cache.error, "Akun", err.to_string())
                }
            }
        }
    }
}

#[derive(Default)]
struct AccountCache {
    orders: (String, Vec<OpenOrder>),
    error: Option<String>,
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
    events.emit(Event::Account {
        pair: selected.to_string(),
        balances: balance_views(balances),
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
            let view = view_pair(pair, &tickers);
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
