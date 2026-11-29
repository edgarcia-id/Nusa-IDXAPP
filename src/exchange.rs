use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header::{ACCEPT, AGE, CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use reqwest::{Method, StatusCode};
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Sha256, Sha512};
use url::form_urlencoded;
use zeroize::Zeroize;

const PUBLIC_V1: &str = "https://indodax.com";
const API_V2: &str = "https://api.indodax.com";
const PRIVATE_V1: &str = "https://indodax.com/tapi";
const FORM: &str = "application/x-www-form-urlencoded";
const RECEIVE_WINDOW: &str = "5000";
const FALLBACK_RECEIVE_WINDOW: &str = "10000";
const CLOCK_TTL: Duration = Duration::from_secs(300);
const CLOCK_RETRY_INTERVAL: Duration = Duration::from_secs(30);
const CLOCK_MAX_RTT: Duration = Duration::from_secs(2);
const CLOCK_MAX_SKEW: Duration = Duration::from_secs(600);
const TIMESTAMP_MARGIN_MS: u128 = 350;
pub const RECENT_TRADE_LIMIT: usize = 500;
pub const TRADE_HISTORY_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const TRADE_HISTORY_PAGE_LIMIT: usize = 1000;
const TRADE_HISTORY_MAX_PAGES: usize = 7;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApiVersion {
    V1,
    V2,
}

#[derive(Clone)]
pub struct Credentials {
    version: ApiVersion,
    key: String,
    secret: String,
}

impl Credentials {
    pub fn new(version: ApiVersion, key: String, secret: String) -> Self {
        Self {
            version,
            key,
            secret,
        }
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.key.zeroize();
        self.secret.zeroize();
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Pair {
    pub id: String,
    pub ticker_id: String,
    pub description: String,
    // Indodax's legacy API calls the quote currency "base_currency".
    pub base_currency: String,
    pub traded_currency: String,
    pub traded_currency_unit: String,
    #[serde(default, deserialize_with = "deserialize_optional_string")]
    pub coingecko_id: String,
    #[serde(skip)]
    pub asset_name: String,
    #[serde(skip)]
    pub price_increment: Decimal,
    #[serde(deserialize_with = "deserialize_decimal")]
    pub quantity_increment: Decimal,
    #[serde(deserialize_with = "deserialize_decimal")]
    pub trade_min_base_currency: Decimal,
    #[serde(default, deserialize_with = "deserialize_flag")]
    pub is_maintenance: bool,
    #[serde(default, deserialize_with = "deserialize_flag")]
    pub is_market_suspended: bool,
}

impl Pair {
    pub fn is_active(&self) -> bool {
        !self.is_maintenance && !self.is_market_suspended
    }

    fn api_symbol(&self) -> String {
        // Display symbols such as IDRXIDR and ALTIDR differ from their API IDs.
        self.id.to_ascii_uppercase()
    }
}

#[derive(Clone, Debug)]
pub struct Ticker {
    pub last: Option<Decimal>,
    pub volume_quote: Option<Decimal>,
    pub previous_24h: Option<Decimal>,
    pub high: Option<Decimal>,
    pub low: Option<Decimal>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CandleRange {
    #[default]
    Hour1,
    Hour4,
    Day1,
    Week1,
}

impl CandleRange {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hour1 => "1H",
            Self::Hour4 => "4H",
            Self::Day1 => "1D",
            Self::Week1 => "1W",
        }
    }

    pub fn bucket_seconds(self) -> u64 {
        match self {
            Self::Hour1 => 60,
            Self::Hour4 => 5 * 60,
            Self::Day1 => 30 * 60,
            Self::Week1 => 60 * 60,
        }
    }

    fn span_seconds(self) -> u64 {
        match self {
            Self::Hour1 => 60 * 60,
            Self::Hour4 => 4 * 60 * 60,
            Self::Day1 => 24 * 60 * 60,
            Self::Week1 => 7 * 24 * 60 * 60,
        }
    }

    fn api_resolution(self) -> &'static str {
        match self {
            Self::Hour1 | Self::Hour4 => "1",
            Self::Day1 => "30",
            Self::Week1 => "60",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Candle {
    pub timestamp_secs: u64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    /// The amount of the traded asset, such as BTC in BTC/IDR.
    pub volume: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    pub fn label(self) -> &'static str {
        match self {
            Self::Buy => "Beli",
            Self::Sell => "Jual",
        }
    }

    fn v1(self) -> &'static str {
        match self {
            Self::Buy => "buy",
            Self::Sell => "sell",
        }
    }

    fn v2(self) -> &'static str {
        match self {
            Self::Buy => "BUY",
            Self::Sell => "SELL",
        }
    }

    fn parse(value: &Value) -> ApiResult<Self> {
        match value.as_str().map(str::to_ascii_lowercase).as_deref() {
            Some("buy") => Ok(Self::Buy),
            Some("sell") => Ok(Self::Sell),
            _ => Err(ApiError::new(
                "Sisi order tidak dikenal dalam respons Indodax.",
            )),
        }
    }
}

#[derive(Clone, Debug)]
pub struct PublicTrade {
    pub id: String,
    pub timestamp_secs: u64,
    pub price: Decimal,
    pub quote_quantity: Decimal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TradeCommission {
    pub amount: Decimal,
    /// Legacy fills report a fee without identifying the asset.
    pub asset: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TradeFill {
    pub trade_id: String,
    pub order_id: String,
    pub timestamp_ms: u64,
    pub side: Side,
    pub price: Decimal,
    pub quantity: Decimal,
    pub quote_quantity: Decimal,
    /// V2 reports the gross quote amount, with the exchange's rounding.
    pub quote_quantity_exact: bool,
    pub commission: Option<TradeCommission>,
}

#[derive(Clone, Debug)]
pub struct TradeHistory {
    pub fills: Vec<TradeFill>,
    /// True when the requested window was paginated fully. Exchange retention may still apply.
    pub complete: bool,
    pub from_ms: u64,
    pub to_ms: u64,
    pub warning: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Balance {
    pub asset: String,
    pub free: Decimal,
    pub locked: Decimal,
}

#[derive(Clone, Debug)]
pub struct OpenOrder {
    pub id: String,
    pub side: Side,
    pub kind: String,
    pub price: Option<Decimal>,
    pub remaining: Option<Decimal>,
    pub remaining_asset: String,
    pair_id: String,
}

#[derive(Clone, Debug)]
pub struct OrderReceipt {
    pub order_id: String,
    pub client_order_id: String,
}

#[derive(Clone, Copy, Debug)]
pub struct ValidatedOrder {
    pub price: Decimal,
    pub quantity: Decimal,
    pub notional: Decimal,
}

#[derive(Clone, Debug)]
pub struct ApiError {
    message: String,
    kind: ErrorKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ErrorKind {
    Ordinary,
    OutcomeUncertain,
    RateLimited,
}

impl ApiError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: ErrorKind::Ordinary,
        }
    }

    fn unknown(reference: &str) -> Self {
        Self {
            message: format!("Status permintaan belum diketahui. Referensi {reference}."),
            kind: ErrorKind::OutcomeUncertain,
        }
    }

    fn rate_limited() -> Self {
        Self {
            message: "Batas permintaan Indodax tercapai. Coba lagi setelah jeda.".to_owned(),
            kind: ErrorKind::RateLimited,
        }
    }

    pub fn is_rate_limited(&self) -> bool {
        self.kind == ErrorKind::RateLimited
    }

    pub fn outcome_uncertain(&self) -> bool {
        self.kind == ErrorKind::OutcomeUncertain
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;
pub type Depth = (Vec<(Decimal, Decimal)>, Vec<(Decimal, Decimal)>);

#[derive(Clone)]
pub struct Indodax {
    http: Client,
    clock: Arc<Mutex<ClockSync>>,
}

impl Indodax {
    pub fn new() -> ApiResult<Self> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .https_only(true)
            .user_agent(concat!("idxapi/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|_| ApiError::new("Klien HTTPS tidak dapat dimulai."))?;
        Ok(Self {
            http,
            clock: Arc::default(),
        })
    }

    pub fn pairs(&self) -> ApiResult<Vec<Pair>> {
        let payload = self.public_v1("/api/pairs")?;
        let mut pairs: Vec<Pair> = serde_json::from_value(payload)
            .map_err(|_| ApiError::new("Format daftar pair Indodax berubah."))?;
        let increments = self.public_v1("/api/price_increments")?;
        // Pair metadata's price_precision is 1 on USDT markets even when ticks are fractional.
        for pair in &mut pairs {
            pair.price_increment =
                decimal(&increments["increments"][&pair.ticker_id]).unwrap_or_default();
        }
        pairs.sort_unstable_by(|left, right| left.description.cmp(&right.description));
        Ok(pairs)
    }

    pub fn summaries(&self) -> ApiResult<HashMap<String, Ticker>> {
        let payload = self.public_v1("/api/summaries")?;
        let tickers = payload["tickers"]
            .as_object()
            .ok_or_else(|| ApiError::new("Ringkasan pasar Indodax tidak tersedia."))?;
        let prices = &payload["prices_24h"];
        Ok(tickers
            .iter()
            .filter_map(|(id, value)| {
                let (_, quote) = id.rsplit_once('_')?;
                Some((
                    id.clone(),
                    Ticker {
                        last: decimal(&value["last"]),
                        volume_quote: decimal(&value[format!("vol_{quote}")]),
                        previous_24h: decimal(&prices[id.replace('_', "")]),
                        high: decimal(&value["high"]),
                        low: decimal(&value["low"]),
                        name: value["name"].as_str().unwrap_or_default().to_owned(),
                    },
                ))
            })
            .collect())
    }

    /// Returns candle starts in Unix seconds. The last bucket may still be in progress.
    pub fn candles(&self, pair: &Pair, range: CandleRange) -> ApiResult<Vec<Candle>> {
        let now = epoch_duration()?.as_secs();
        let bucket_seconds = range.bucket_seconds();
        let from = now.saturating_sub(range.span_seconds());
        let from = from - from % bucket_seconds;
        let response = read_response(
            self.http
                .get(format!("{PUBLIC_V1}/tradingview/history_v2"))
                .query(&[
                    ("from", from.to_string().as_str()),
                    ("symbol", pair.api_symbol().as_str()),
                    ("tf", range.api_resolution()),
                    ("to", now.to_string().as_str()),
                ]),
            None,
            None,
        )?;
        let candles = parse_candles(&response, from, now)?;
        if range == CandleRange::Hour4 {
            // Use the documented one-minute endpoint to make five-minute chart buckets.
            return Ok(aggregate_candles(candles, bucket_seconds));
        }
        Ok(candles)
    }

    pub fn trades(&self, pair: &Pair) -> ApiResult<Vec<PublicTrade>> {
        let response = self.public_v2(
            "/api/v2/trades",
            &[
                ("symbol", &pair.api_symbol()),
                ("limit", &RECENT_TRADE_LIMIT.to_string()),
            ],
        )?;
        let trades = response
            .as_array()
            .ok_or_else(|| ApiError::new("Format transaksi publik Indodax berubah."))?;
        trades
            .iter()
            .map(|trade| {
                Ok(PublicTrade {
                    id: required_id(&trade["id"], "ID transaksi")?,
                    timestamp_secs: trade["time"]
                        .as_u64()
                        .ok_or_else(|| ApiError::new("Waktu transaksi Indodax tidak terbaca."))?
                        / 1000,
                    price: required_decimal(&trade["price"], "harga transaksi")?,
                    quote_quantity: required_decimal(&trade["quoteQty"], "nilai transaksi")?,
                })
            })
            .collect()
    }

    pub fn depth(&self, pair: &Pair) -> ApiResult<Depth> {
        let value = self.public_v2(
            "/api/v2/depth",
            &[("symbol", &pair.api_symbol()), ("limit", "10")],
        )?;
        Ok((parse_depth(&value["bids"])?, parse_depth(&value["asks"])?))
    }

    pub fn history_now_ms(&self) -> ApiResult<u64> {
        let (timestamp, _) = self.signed_time()?;
        timestamp
            .parse()
            .map_err(|_| ApiError::new("Waktu server Indodax tidak terbaca."))
    }

    pub fn trade_history(
        &self,
        credentials: &Credentials,
        pair: &Pair,
        from_ms: u64,
        to_ms: u64,
    ) -> ApiResult<TradeHistory> {
        if from_ms >= to_ms || to_ms > i64::MAX as u64 || to_ms - from_ms > TRADE_HISTORY_WINDOW_MS
        {
            return Err(ApiError::new(
                "Rentang permintaan riwayat transaksi harus lebih dari nol dan maksimal tujuh hari.",
            ));
        }
        let resolution_ms = match credentials.version {
            ApiVersion::V1 => 1000,
            ApiVersion::V2 => 1,
        };
        collect_trade_history(
            from_ms,
            to_ms,
            resolution_ms,
            TRADE_HISTORY_PAGE_LIMIT,
            TRADE_HISTORY_MAX_PAGES,
            |start, end| self.trade_history_page(credentials, pair, start, end),
        )
    }

    fn trade_history_page(
        &self,
        credentials: &Credentials,
        pair: &Pair,
        from_ms: u64,
        to_ms: u64,
    ) -> ApiResult<Vec<TradeFill>> {
        let limit = TRADE_HISTORY_PAGE_LIMIT.to_string();
        let data = match credentials.version {
            ApiVersion::V1 => self
                .private_v1(
                    credentials,
                    "tradeHistory",
                    &[
                        ("pair", &pair.ticker_id),
                        ("since", &(from_ms / 1000).to_string()),
                        ("end", &to_ms.div_ceil(1000).to_string()),
                        ("count", &limit),
                        ("order", "desc"),
                    ],
                    None,
                )
                .map_err(|mut error| {
                    if !error.is_rate_limited() {
                        error.message.push_str(
                            " Indodax menjadwalkan penghentian riwayat V1 pada 7 April 2026. Gunakan API Key V2 dengan izin Reading untuk riwayat.",
                        );
                    }
                    error
                })?,
            ApiVersion::V2 => self.private_v2(
                credentials,
                Method::GET,
                "/api/v2/myTrades",
                &[
                    ("symbol", &pair.id),
                    ("startTime", &from_ms.to_string()),
                    ("endTime", &to_ms.to_string()),
                    ("limit", &limit),
                    ("sort", "desc"),
                ],
                None,
            )?,
        };
        parse_history_page(&data, pair, credentials.version)
    }

    pub fn account(&self, credentials: &Credentials) -> ApiResult<Vec<Balance>> {
        let mut balances = match credentials.version {
            ApiVersion::V1 => {
                let account = self.private_v1(credentials, "getInfo", &[], None)?;
                parse_v1_balances(&account)?
            }
            ApiVersion::V2 => {
                let account = self.private_v2(
                    credentials,
                    Method::GET,
                    "/api/v2/account",
                    &[("omitZeroBalances", "true")],
                    None,
                )?;
                let balances = account["balances"]
                    .as_array()
                    .ok_or_else(|| ApiError::new("Format saldo Indodax tidak dikenal."))?;
                balances
                    .iter()
                    .map(|balance| {
                        Ok(Balance {
                            asset: required_id(&balance["asset"], "kode aset")?
                                .to_ascii_uppercase(),
                            free: required_decimal(&balance["free"], "saldo tersedia")?,
                            locked: required_decimal(&balance["locked"], "saldo tertahan")?,
                        })
                    })
                    .collect::<ApiResult<Vec<_>>>()?
            }
        };
        balances.sort_unstable_by(|left, right| left.asset.cmp(&right.asset));
        Ok(balances)
    }

    pub fn open_orders(&self, credentials: &Credentials, pair: &Pair) -> ApiResult<Vec<OpenOrder>> {
        let orders = match credentials.version {
            ApiVersion::V1 => self.private_v1(
                credentials,
                "openOrders",
                &[("pair", &pair.ticker_id)],
                None,
            )?["orders"]
                .take(),
            ApiVersion::V2 => self.private_v2(
                credentials,
                Method::GET,
                "/api/v2/openOrders",
                &[("symbol", &pair.api_symbol())],
                None,
            )?,
        };
        let items = orders
            .as_array()
            .ok_or_else(|| ApiError::new("Format order terbuka Indodax tidak dikenal."))?;
        items
            .iter()
            .map(|order| parse_open_order(order, pair, credentials.version))
            .collect()
    }

    pub fn place_order(
        &self,
        credentials: &Credentials,
        pair: &Pair,
        side: Side,
        price: &str,
        quantity: &str,
    ) -> ApiResult<OrderReceipt> {
        let order = validate_order(pair, price, quantity)?;
        let price = order.price.normalize().to_string();
        let quantity = order.quantity.normalize().to_string();
        let client_order_id = new_order_id()?;
        let (result, id_field) = match credentials.version {
            ApiVersion::V1 => (
                self.private_v1(
                    credentials,
                    "trade",
                    &[
                        ("pair", &pair.ticker_id),
                        ("type", side.v1()),
                        ("order_type", "limit"),
                        ("price", &price),
                        (&pair.traded_currency, &quantity),
                        ("client_order_id", &client_order_id),
                    ],
                    Some(&client_order_id),
                )?,
                "order_id",
            ),
            ApiVersion::V2 => (
                self.private_v2(
                    credentials,
                    Method::POST,
                    "/api/v2/order",
                    &[
                        ("symbol", &pair.api_symbol()),
                        ("side", side.v2()),
                        ("type", "LIMIT"),
                        ("timeInForce", "GTC"),
                        ("price", &price),
                        ("quantity", &quantity),
                        ("newClientOrderId", &client_order_id),
                    ],
                    Some(&client_order_id),
                )?,
                "orderId",
            ),
        };
        Ok(OrderReceipt {
            order_id: required_id(&result[id_field], "ID order")
                .map_err(|_| ApiError::unknown(&client_order_id))?,
            client_order_id,
        })
    }

    pub fn cancel_order(
        &self,
        credentials: &Credentials,
        pair: &Pair,
        order: &OpenOrder,
    ) -> ApiResult<()> {
        if pair.id != order.pair_id {
            return Err(ApiError::new(
                "Order yang akan dibatalkan berasal dari pair lain.",
            ));
        }
        let (result, id_field) = match credentials.version {
            ApiVersion::V1 => (
                self.private_v1(
                    credentials,
                    "cancelOrder",
                    &[
                        ("pair", &pair.ticker_id),
                        ("order_id", &order.id),
                        ("type", order.side.v1()),
                        ("order_type", &order.kind),
                    ],
                    Some(&order.id),
                )?,
                "order_id",
            ),
            ApiVersion::V2 => (
                self.private_v2(
                    credentials,
                    Method::DELETE,
                    "/api/v2/order",
                    &[("symbol", &pair.api_symbol()), ("orderId", &order.id)],
                    Some(&order.id),
                )?,
                "orderId",
            ),
        };
        if required_id(&result[id_field], "ID order").ok().as_deref() != Some(&order.id) {
            return Err(ApiError::unknown(&order.id));
        }
        Ok(())
    }

    fn public_v1(&self, path: &str) -> ApiResult<Value> {
        read_response(self.http.get(format!("{PUBLIC_V1}{path}")), None, None)
    }

    fn public_v2(&self, path: &str, parameters: &[(&str, &str)]) -> ApiResult<Value> {
        read_response(
            self.http.get(format!("{API_V2}{path}")).query(parameters),
            None,
            None,
        )
    }

    fn signed_time(&self) -> ApiResult<(String, &'static str)> {
        let needs_sync = if let Ok(mut clock) = self.clock.lock() {
            if let Some(sample) = clock
                .sample
                .filter(|sample| sample.midpoint.elapsed() < CLOCK_TTL)
            {
                return Ok((sample.timestamp(), RECEIVE_WINDOW));
            }
            let needs_sync = clock
                .attempted_at
                .is_none_or(|last| last.elapsed() >= CLOCK_RETRY_INTERVAL);
            if needs_sync {
                clock.attempted_at = Some(Instant::now());
            }
            needs_sync
        } else {
            false
        };

        if needs_sync && let Some(sample) = self.fetch_server_clock() {
            if let Ok(mut clock) = self.clock.lock() {
                clock.sample = Some(sample);
            }
            return Ok((sample.timestamp(), RECEIVE_WINDOW));
        }

        let timestamp = epoch_duration()?
            .as_millis()
            .saturating_sub(TIMESTAMP_MARGIN_MS);
        Ok((timestamp.to_string(), FALLBACK_RECEIVE_WINDOW))
    }

    fn fetch_server_clock(&self) -> Option<ClockSample> {
        let started_at = Instant::now();
        let local_time = epoch_duration().ok()?;
        // This public endpoint has a 30-second cache. A unique query bypasses that cache.
        let response = self
            .http
            .get(format!("{PUBLIC_V1}/api/server_time"))
            .query(&[("_", local_time.as_nanos().to_string())])
            .header(CACHE_CONTROL, "no-cache, no-store")
            .timeout(CLOCK_MAX_RTT)
            .send()
            .ok()?;
        if !response.status().is_success() {
            return None;
        }
        if let Some(age) = response.headers().get(AGE)
            && age.to_str().ok()?.parse::<u64>().ok()? > 0
        {
            return None;
        }

        let response = response.json::<Value>().ok()?;
        let server_ms = response["server_time"].as_u64()?;
        ClockSample::from_response(started_at, local_time, started_at.elapsed(), server_ms)
    }

    fn private_v1(
        &self,
        credentials: &Credentials,
        action: &str,
        parameters: &[(&str, &str)],
        mutation_id: Option<&str>,
    ) -> ApiResult<Value> {
        let (timestamp, receive_window) = self.signed_time()?;
        let params = form_urlencoded::Serializer::new(String::new())
            .append_pair("method", action)
            .append_pair("timestamp", &timestamp)
            .append_pair("recvWindow", receive_window)
            .extend_pairs(parameters.iter().copied())
            .finish();
        let signature = sign(credentials.version, credentials.secret.trim(), &params);
        let request = self
            .http
            .post(PRIVATE_V1)
            .header("Key", sensitive_header(credentials.key.trim())?)
            .header("Sign", sensitive_header(&signature)?)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, FORM)
            .body(params);
        let mut data = read_response(request, Some(credentials), mutation_id)?;
        if data["success"].as_u64() == Some(1) && data["return"].is_object() {
            Ok(data["return"].take())
        } else {
            Err(response_error(
                mutation_id,
                "Format respons Indodax V1 tidak dikenal.",
            ))
        }
    }

    fn private_v2(
        &self,
        credentials: &Credentials,
        method: Method,
        path: &str,
        parameters: &[(&str, &str)],
        mutation_id: Option<&str>,
    ) -> ApiResult<Value> {
        let (timestamp, receive_window) = self.signed_time()?;
        let params = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(parameters.iter().copied())
            .append_pair("timestamp", &timestamp)
            .append_pair("recvWindow", receive_window)
            .finish();
        let signature = sign(credentials.version, credentials.secret.trim(), &params);
        let url = format!("{API_V2}{path}");
        let request = if method == Method::POST {
            self.http.post(url).header(CONTENT_TYPE, FORM).body(params)
        } else {
            self.http.request(method, format!("{url}?{params}"))
        };
        let request = request
            .header("X-APIKEY", sensitive_header(credentials.key.trim())?)
            .header("Sign", sensitive_header(&signature)?)
            .header(ACCEPT, "application/json");
        read_response(request, Some(credentials), mutation_id)
    }
}

pub fn validate_order(pair: &Pair, price: &str, quantity: &str) -> ApiResult<ValidatedOrder> {
    if !pair.is_active() {
        return Err(ApiError::new(
            "Perdagangan untuk pair ini sedang tidak aktif.",
        ));
    }
    let price = parse_order_input(price, "Harga")?;
    let quantity = parse_order_input(quantity, "Jumlah koin")?;
    require_increment(price, pair.price_increment, "Harga")?;
    require_increment(quantity, pair.quantity_increment, "Jumlah koin")?;
    let notional = price
        .checked_mul(quantity)
        .ok_or_else(|| ApiError::new("Nilai order terlalu besar."))?;
    if notional < pair.trade_min_base_currency {
        return Err(ApiError::new(format!(
            "Nilai minimum order {} {}.",
            pair.trade_min_base_currency.normalize(),
            pair.base_currency.to_ascii_uppercase()
        )));
    }
    Ok(ValidatedOrder {
        price,
        quantity,
        notional,
    })
}

fn parse_order_input(input: &str, field: &str) -> ApiResult<Decimal> {
    let input = input.trim();
    if !input
        .bytes()
        .all(|character| character.is_ascii_digit() || character == b'.')
    {
        return Err(ApiError::new(format!(
            "{field} harus berupa angka. Gunakan titik untuk desimal."
        )));
    }
    Decimal::from_str_exact(input)
        .ok()
        .filter(|value| *value > Decimal::ZERO)
        .ok_or_else(|| {
            ApiError::new(format!(
                "{field} harus berupa angka yang lebih besar dari nol."
            ))
        })
}

fn require_increment(value: Decimal, increment: Decimal, field: &str) -> ApiResult<()> {
    if increment <= Decimal::ZERO {
        return Err(ApiError::new(format!(
            "Kelipatan {field} untuk pair ini belum tersedia."
        )));
    }
    if value.checked_rem(increment) != Some(Decimal::ZERO) {
        return Err(ApiError::new(format!(
            "{field} harus kelipatan {}.",
            increment.normalize()
        )));
    }
    Ok(())
}

fn parse_candles(value: &Value, from: u64, to: u64) -> ApiResult<Vec<Candle>> {
    let rows = value
        .as_array()
        .ok_or_else(|| ApiError::new("Format riwayat harga Indodax tidak dikenal."))?;
    let mut candles = BTreeMap::new();
    for row in rows {
        let timestamp = &row["Time"];
        let timestamp_secs = timestamp
            .as_u64()
            .or_else(|| timestamp.as_str()?.parse().ok())
            .ok_or_else(|| ApiError::new("Waktu candle Indodax tidak terbaca."))?;
        if !(from..=to).contains(&timestamp_secs) {
            continue;
        }
        let candle = Candle {
            timestamp_secs,
            open: candle_number(&row["Open"], "harga pembukaan")?,
            high: candle_number(&row["High"], "harga tertinggi")?,
            low: candle_number(&row["Low"], "harga terendah")?,
            close: candle_number(&row["Close"], "harga penutupan")?,
            volume: candle_number(&row["Volume"], "volume candle")?,
        };
        if candle.volume == 0.0 && [candle.open, candle.high, candle.low, candle.close] == [0.0; 4]
        {
            continue;
        }
        if candle.low <= 0.0
            || candle.high < candle.open.max(candle.close)
            || candle.low > candle.open.min(candle.close)
            || candle.volume < 0.0
        {
            return Err(ApiError::new("Nilai candle Indodax tidak konsisten."));
        }
        candles.insert(timestamp_secs, candle);
    }
    Ok(candles.into_values().collect())
}

fn candle_number(value: &Value, field: &str) -> ApiResult<f64> {
    required_decimal(value, field)?
        .to_f64()
        .ok_or_else(|| ApiError::new(format!("Data {field} Indodax tidak terbaca.")))
}

fn aggregate_candles(candles: Vec<Candle>, bucket_seconds: u64) -> Vec<Candle> {
    let mut result = Vec::<Candle>::new();
    for candle in candles {
        let timestamp_secs = candle.timestamp_secs - candle.timestamp_secs % bucket_seconds;
        let candle = Candle {
            timestamp_secs,
            ..candle
        };
        let Some(current) = result
            .last_mut()
            .filter(|current| current.timestamp_secs == timestamp_secs)
        else {
            result.push(candle);
            continue;
        };

        // Zero-volume bars carry the last price forward. Exclude their prices
        // from buckets with actual fills, and retain the latest carry price otherwise.
        if current.volume == 0.0 {
            *current = candle;
        } else if candle.volume > 0.0 {
            current.high = current.high.max(candle.high);
            current.low = current.low.min(candle.low);
            current.close = candle.close;
            current.volume += candle.volume;
        }
    }
    result
}

fn collect_trade_history(
    from_ms: u64,
    to_ms: u64,
    resolution_ms: u64,
    page_limit: usize,
    max_pages: usize,
    mut fetch: impl FnMut(u64, u64) -> ApiResult<Vec<TradeFill>>,
) -> ApiResult<TradeHistory> {
    let mut pending = vec![(from_ms, to_ms)];
    let mut fills = HashMap::<(String, String), TradeFill>::new();
    let mut warning = None;
    for request in 0..max_pages {
        let Some((start, end)) = pending.pop() else {
            break;
        };
        let page = match fetch(start, end) {
            Ok(page) => page,
            Err(error) if request == 0 => return Err(error),
            Err(error) => {
                warning = Some(error.to_string());
                break;
            }
        };
        let saturated = page.len() >= page_limit;
        let request_start = start - start % resolution_ms;
        let request_end = end.div_ceil(resolution_ms) * resolution_ms;
        for fill in page {
            if !(request_start..=request_end).contains(&fill.timestamp_ms) {
                warning.get_or_insert_with(|| {
                    "Indodax mengembalikan transaksi di luar rentang permintaan.".to_owned()
                });
                continue;
            }
            // V1 query boundaries are rounded to seconds. Keep the requested outer bounds.
            if (from_ms..=to_ms).contains(&fill.timestamp_ms) {
                let key = (fill.trade_id.clone(), fill.order_id.clone());
                match fills.entry(key) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(fill);
                    }
                    std::collections::hash_map::Entry::Occupied(entry) if entry.get() != &fill => {
                        warning.get_or_insert_with(|| {
                            "Ditemukan data berbeda untuk transaksi yang sama.".to_owned()
                        });
                    }
                    _ => {}
                }
            }
        }
        if saturated {
            let midpoint = start + (end - start) / 2;
            if midpoint - start > resolution_ms && end - midpoint > resolution_ms {
                // Overlap split boundaries and deduplicate so fills with the same time survive.
                pending.push((start, midpoint + resolution_ms));
                pending.push((midpoint - resolution_ms, end));
            } else {
                warning.get_or_insert_with(|| {
                    "Batas jumlah riwayat Indodax tercapai pada waktu transaksi yang sama."
                        .to_owned()
                });
            }
        }
    }
    if !pending.is_empty() {
        warning.get_or_insert_with(|| {
            "Batas halaman riwayat tercapai. Sebagian transaksi mungkin belum dimuat.".to_owned()
        });
    }
    let mut fills = fills.into_values().collect::<Vec<_>>();
    fills.sort_unstable_by(|left, right| {
        left.timestamp_ms
            .cmp(&right.timestamp_ms)
            .then_with(|| left.trade_id.len().cmp(&right.trade_id.len()))
            .then_with(|| left.trade_id.cmp(&right.trade_id))
            .then_with(|| left.order_id.cmp(&right.order_id))
    });
    Ok(TradeHistory {
        fills,
        complete: warning.is_none(),
        from_ms,
        to_ms,
        warning,
    })
}

fn parse_history_page(
    value: &Value,
    pair: &Pair,
    version: ApiVersion,
) -> ApiResult<Vec<TradeFill>> {
    let rows = match version {
        ApiVersion::V1 => &value["trades"],
        ApiVersion::V2 => &value["data"],
    }
    .as_array()
    .ok_or_else(|| ApiError::new("Format riwayat transaksi Indodax tidak dikenal."))?;
    rows.iter()
        .map(|row| parse_trade_fill(row, pair, version))
        .collect()
}

fn parse_trade_fill(row: &Value, pair: &Pair, version: ApiVersion) -> ApiResult<TradeFill> {
    let price = required_decimal(&row["price"], "harga transaksi")?;
    let (trade_id, order_id, time, side, quantity, quote_quantity, commission) = match version {
        ApiVersion::V1 => {
            let quantity = required_decimal(&row[&pair.traded_currency], "jumlah transaksi")?;
            let quote_quantity = price
                .checked_mul(quantity)
                .ok_or_else(|| ApiError::new("Nilai transaksi V1 terlalu besar."))?;
            let time = history_timestamp(&row["trade_time"])?;
            let time = if time < 100_000_000_000 {
                time * 1000
            } else {
                time
            };
            (
                required_id(&row["trade_id"], "ID transaksi")?,
                required_id(&row["order_id"], "ID order")?,
                time,
                Side::parse(&row["type"])?,
                quantity,
                quote_quantity,
                parse_trade_commission(&row["fee"], None)?,
            )
        }
        ApiVersion::V2 => {
            let symbol = row["symbol"].as_str().unwrap_or_default();
            if !symbol.eq_ignore_ascii_case(&pair.id)
                && !symbol.eq_ignore_ascii_case(&pair.ticker_id)
            {
                return Err(ApiError::new(
                    "Pair dalam riwayat transaksi berbeda dari permintaan.",
                ));
            }
            let is_buyer = row["isBuyer"].as_bool().ok_or_else(|| {
                ApiError::new("Sisi dalam riwayat transaksi Indodax tidak terbaca.")
            })?;
            (
                required_id(&row["tradeId"], "ID transaksi")?,
                required_id(&row["orderId"], "ID order")?,
                history_timestamp(&row["time"])?,
                if is_buyer { Side::Buy } else { Side::Sell },
                required_decimal(&row["qty"], "jumlah transaksi")?,
                required_decimal(&row["quoteQty"], "nilai transaksi")?,
                parse_trade_commission(&row["commission"], row["commissionAsset"].as_str())?,
            )
        }
    };
    if price <= Decimal::ZERO || quantity <= Decimal::ZERO || quote_quantity < Decimal::ZERO {
        return Err(ApiError::new(
            "Nilai dalam riwayat transaksi Indodax tidak konsisten.",
        ));
    }
    Ok(TradeFill {
        trade_id,
        order_id,
        timestamp_ms: time,
        side,
        price,
        quantity,
        quote_quantity,
        quote_quantity_exact: version == ApiVersion::V2,
        commission,
    })
}

fn history_timestamp(value: &Value) -> ApiResult<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|time| *time > 0)
        .ok_or_else(|| ApiError::new("Waktu transaksi Indodax tidak terbaca."))
}

fn parse_trade_commission(
    value: &Value,
    asset: Option<&str>,
) -> ApiResult<Option<TradeCommission>> {
    if value.is_null()
        || value
            .as_str()
            .is_some_and(|amount| amount.trim().is_empty())
    {
        return Ok(None);
    }
    Ok(Some(TradeCommission {
        amount: required_decimal(value, "biaya transaksi")?,
        asset: asset
            .map(str::trim)
            .filter(|asset| !asset.is_empty())
            .map(str::to_ascii_uppercase),
    }))
}

fn parse_depth(value: &Value) -> ApiResult<Vec<(Decimal, Decimal)>> {
    let levels = value
        .as_array()
        .ok_or_else(|| ApiError::new("Format buku order Indodax tidak dikenal."))?;
    levels
        .iter()
        .map(|level| {
            Ok((
                required_decimal(&level[0], "harga buku order")?,
                required_decimal(&level[1], "jumlah buku order")?,
            ))
        })
        .collect()
}

fn parse_v1_balances(value: &Value) -> ApiResult<Vec<Balance>> {
    let balance = value["balance"]
        .as_object()
        .ok_or_else(|| ApiError::new("Format saldo Indodax V1 tidak dikenal."))?;
    let locked = value["balance_hold"]
        .as_object()
        .ok_or_else(|| ApiError::new("Format saldo tertahan Indodax V1 tidak dikenal."))?;
    let mut rows = BTreeMap::<String, (Decimal, Decimal)>::new();
    for (asset, amount) in balance {
        rows.entry(asset.to_ascii_uppercase()).or_default().0 =
            required_decimal(amount, "saldo tersedia")?;
    }
    for (asset, amount) in locked {
        rows.entry(asset.to_ascii_uppercase()).or_default().1 =
            required_decimal(amount, "saldo tertahan")?;
    }
    Ok(rows
        .into_iter()
        .filter_map(|(asset, (free, locked))| {
            (free != Decimal::ZERO || locked != Decimal::ZERO).then_some(Balance {
                asset,
                free,
                locked,
            })
        })
        .collect())
}

fn parse_open_order(value: &Value, pair: &Pair, version: ApiVersion) -> ApiResult<OpenOrder> {
    let (id, side, kind, remaining, remaining_asset) = match version {
        ApiVersion::V1 => {
            let asset_amount = decimal(&value[format!("remain_{}", pair.traded_currency)]);
            let quote_amount =
                decimal(&value[format!("remain_{}", pair.base_currency)]).or_else(|| {
                    (pair.base_currency == "idr")
                        .then(|| decimal(&value["remain_rp"]))
                        .flatten()
                });
            let (remaining, unit) = if asset_amount.is_some() {
                (asset_amount, pair.traded_currency_unit.clone())
            } else {
                (quote_amount, pair.base_currency.to_ascii_uppercase())
            };
            (
                required_id(&value["order_id"], "ID order")?,
                Side::parse(&value["type"])?,
                value["order_type"]
                    .as_str()
                    .unwrap_or("limit")
                    .to_ascii_lowercase(),
                remaining,
                unit,
            )
        }
        ApiVersion::V2 => {
            let remaining = decimal(&value["origQty"])
                .zip(decimal(&value["executedQty"]))
                .and_then(|(original, executed)| original.checked_sub(executed));
            (
                required_id(&value["orderId"], "ID order")?,
                Side::parse(&value["side"])?,
                value["type"]
                    .as_str()
                    .unwrap_or("LIMIT")
                    .to_ascii_lowercase(),
                remaining,
                pair.traded_currency_unit.clone(),
            )
        }
    };
    Ok(OpenOrder {
        id,
        side,
        kind,
        price: decimal(&value["price"]),
        remaining,
        remaining_asset,
        pair_id: pair.id.clone(),
    })
}

fn decimal(value: &Value) -> Option<Decimal> {
    match value {
        Value::String(string) => decimal_text(string),
        Value::Number(number) => decimal_text(&number.to_string()),
        _ => None,
    }
}

fn decimal_text(value: &str) -> Option<Decimal> {
    if value.contains(['e', 'E']) {
        Decimal::from_scientific(value).ok()
    } else {
        Decimal::from_str_exact(value).ok()
    }
}

fn required_decimal(value: &Value, field: &str) -> ApiResult<Decimal> {
    decimal(value).ok_or_else(|| ApiError::new(format!("Data {field} Indodax tidak terbaca.")))
}

fn required_id(value: &Value, field: &str) -> ApiResult<String> {
    match value {
        Value::String(string) if !string.is_empty() => Ok(string.clone()),
        Value::Number(number) if number.is_u64() => Ok(number.to_string()),
        _ => Err(ApiError::new(format!(
            "Data {field} Indodax tidak terbaca."
        ))),
    }
}

fn deserialize_decimal<'de, D: serde::Deserializer<'de>>(
    serializer: D,
) -> Result<Decimal, D::Error> {
    decimal(&Value::deserialize(serializer)?)
        .ok_or_else(|| serde::de::Error::custom("Desimal Indodax tidak dapat dibaca"))
}

fn deserialize_optional_string<'de, D: serde::Deserializer<'de>>(
    serializer: D,
) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(serializer)?.unwrap_or_default())
}

fn deserialize_flag<'de, D: serde::Deserializer<'de>>(serializer: D) -> Result<bool, D::Error> {
    match Value::deserialize(serializer)? {
        Value::Bool(value) => Ok(value),
        Value::Number(value) if value.as_u64() == Some(0) => Ok(false),
        Value::Number(value) if value.as_u64() == Some(1) => Ok(true),
        Value::String(value) if value == "0" => Ok(false),
        Value::String(value) if value == "1" => Ok(true),
        _ => Err(serde::de::Error::custom(
            "Status pasar Indodax tidak dapat dibaca",
        )),
    }
}

fn epoch_duration() -> ApiResult<Duration> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ApiError::new("Jam komputer tidak valid."))
}

#[derive(Default)]
struct ClockSync {
    sample: Option<ClockSample>,
    attempted_at: Option<Instant>,
}

#[derive(Clone, Copy)]
struct ClockSample {
    midpoint: Instant,
    server_ms: u64,
}

impl ClockSample {
    fn from_response(
        started_at: Instant,
        local_start: Duration,
        elapsed: Duration,
        server_ms: u64,
    ) -> Option<Self> {
        if elapsed > CLOCK_MAX_RTT
            || Duration::from_millis(server_ms).abs_diff(local_start + elapsed / 2) > CLOCK_MAX_SKEW
        {
            return None;
        }
        Some(Self {
            midpoint: started_at + elapsed / 2,
            server_ms,
        })
    }

    fn timestamp(self) -> String {
        (u128::from(self.server_ms) + self.midpoint.elapsed().as_millis())
            .saturating_sub(TIMESTAMP_MARGIN_MS)
            .to_string()
    }
}

fn new_order_id() -> ApiResult<String> {
    static NEXT_ID: AtomicU32 = AtomicU32::new(0);
    let nanos = epoch_duration()?.as_nanos() as u64;
    let pid = std::process::id();
    let serial = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    Ok(format!("idx{nanos:016x}{pid:08x}{serial:08x}"))
}

fn sign(version: ApiVersion, secret: &str, payload: &str) -> String {
    match version {
        ApiVersion::V1 => {
            let mut mac = Hmac::<Sha512>::new_from_slice(secret.as_bytes())
                .expect("HMAC accepts any key length");
            mac.update(payload.as_bytes());
            format!("{:x}", mac.finalize().into_bytes())
        }
        ApiVersion::V2 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())
                .expect("HMAC accepts any key length");
            mac.update(payload.as_bytes());
            format!("{:x}", mac.finalize().into_bytes())
        }
    }
}

fn sensitive_header(value: &str) -> ApiResult<HeaderValue> {
    if value.is_empty() {
        return Err(ApiError::new("Isi API Key dan Secret Key terlebih dahulu."));
    }
    let mut header = HeaderValue::from_str(value)
        .map_err(|_| ApiError::new("Format API Key Indodax tidak valid."))?;
    header.set_sensitive(true);
    Ok(header)
}

fn response_error(mutation_id: Option<&str>, message: impl Into<String>) -> ApiError {
    match mutation_id {
        Some(reference) => ApiError::unknown(reference),
        None => ApiError::new(message),
    }
}

fn read_response(
    request: RequestBuilder,
    credentials: Option<&Credentials>,
    mutation_id: Option<&str>,
) -> ApiResult<Value> {
    if credentials.is_some_and(|credentials| credentials.secret.trim().is_empty()) {
        return Err(ApiError::new("Isi API Key dan Secret Key terlebih dahulu."));
    }
    let response = request.send().map_err(|error| {
        let message = if error.is_timeout() {
            "Waktu koneksi ke Indodax habis."
        } else {
            "Sambungan ke Indodax gagal."
        };
        response_error(mutation_id, message)
    })?;
    let status = response.status();
    // A gateway timeout or a server error may follow a successful change at the exchange.
    if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
        return Err(response_error(
            mutation_id,
            format!("Server Indodax mengembalikan HTTP {status}."),
        ));
    }
    let parsed = response.json::<Value>();
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(ApiError::rate_limited());
    }
    if let Ok(data) = &parsed {
        if data["code"].as_i64() == Some(-1003)
            || data["error_code"].as_str() == Some("too_many_requests")
        {
            return Err(ApiError::rate_limited());
        }
        if data["code"].as_i64() == Some(-1001) {
            return Err(response_error(
                mutation_id,
                "Indodax sedang mengalami gangguan.",
            ));
        }
        if let Some(message) = data["msg"].as_str().or_else(|| data["error"].as_str()) {
            let clean = if let Some(credentials) = credentials {
                message
                    .replace(credentials.key.trim(), "[disembunyikan]")
                    .replace(credentials.secret.trim(), "[disembunyikan]")
            } else {
                message.to_owned()
            };
            let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
            return Err(ApiError::new(format!(
                "Indodax mengembalikan pesan {}",
                clean.chars().take(260).collect::<String>()
            )));
        }
    }
    if !status.is_success() {
        let uncertainty = if status.is_client_error() {
            None
        } else {
            mutation_id
        };
        return Err(response_error(
            uncertainty,
            format!("Permintaan Indodax gagal (HTTP {status})."),
        ));
    }
    parsed.map_err(|_| response_error(mutation_id, "Respons Indodax tidak dapat dibaca."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_matches_independent_hmac_test_vectors() {
        let secret = "idxapi-test-secret";
        assert_eq!(
            sign(
                ApiVersion::V1,
                secret,
                "method=getInfo&timestamp=1795757934000&recvWindow=5000"
            ),
            "2f206138213e6c17ed437258f2ff6b533c22c1b116d8e4fa9bb865607e8a9fa54cf65741630fb6429f9218d9edca6ae3c9f7d3cc1465a8fc5f8d4b9b5b40bd33"
        );
        assert_eq!(
            sign(
                ApiVersion::V2,
                secret,
                "symbol=IDXUSDT&side=BUY&type=LIMIT&price=0.00006399&quantity=100000&timestamp=1795757934000&recvWindow=5000"
            ),
            "d0df7d1ef71721ba1505468a2d690a2ac108394098e928454601a0feb23a0cd1"
        );
    }

    #[test]
    fn fractional_quote_order_enforces_ticks_and_minimum() {
        let mut pair: Pair = serde_json::from_str(
            r#"{
            "id": "idxusdt", "symbol": "IDRXUSDT", "ticker_id": "idx_usdt",
            "description": "IDRX/USDT", "base_currency": "usdt", "traded_currency": "idx",
            "traded_currency_unit": "IDRX", "quantity_increment": 1e-8,
            "trade_min_base_currency": 1, "is_maintenance": 0, "is_market_suspended": 0
        }"#,
        )
        .unwrap();
        pair.price_increment = decimal_text("0.00000001").unwrap();
        assert_eq!(pair.api_symbol(), "IDXUSDT");
        let valid = validate_order(&pair, "0.00006399", "100000").unwrap();
        assert_eq!(valid.notional, decimal_text("6.399").unwrap());
        assert!(validate_order(&pair, "0.000063991", "100000").is_err());
        assert!(validate_order(&pair, "0.00006399", "100000.000000001").is_err());
        assert!(validate_order(&pair, "0.00006399", "1").is_err());
        pair.is_market_suspended = true;
        assert!(validate_order(&pair, "0.00006399", "100000").is_err());
    }

    #[test]
    fn accepts_plausible_server_clock_and_rejects_slow_or_incorrect_samples() {
        let started_at = Instant::now();
        let local_start = Duration::from_millis(1_795_758_000_000);
        let server_ms = 1_795_758_004_250;
        let elapsed = Duration::from_millis(200);
        let sample =
            ClockSample::from_response(started_at, local_start, elapsed, server_ms).unwrap();
        assert_eq!(sample.midpoint, started_at + Duration::from_millis(100));
        assert!(
            ClockSample::from_response(started_at, local_start, Duration::from_secs(3), server_ms)
                .is_none()
        );
        assert!(
            ClockSample::from_response(started_at, local_start, elapsed, server_ms / 1000)
                .is_none()
        );
    }

    #[test]
    #[ignore = "requires read-only access to the live Indodax public server clock"]
    fn public_clock_sync() {
        let exchange = Indodax::new().unwrap();
        let (first, first_window) = exchange.signed_time().unwrap();
        let (second, second_window) = exchange.signed_time().unwrap();
        assert_eq!(first_window, RECEIVE_WINDOW);
        assert_eq!(second_window, RECEIVE_WINDOW);
        assert!(second.parse::<u64>().unwrap() >= first.parse::<u64>().unwrap());
        assert!(exchange.clock.lock().unwrap().sample.is_some());
    }
    #[test]
    fn keeps_native_candles_sorted_and_aggregates_only_traded_prices() {
        let raw = serde_json::json!([
            {"Time":420, "Open":11, "High":15, "Low":10, "Close":14, "Volume":"3.25"},
            {"Time":360, "Open":10, "High":12, "Low":9, "Close":11, "Volume":1.75},
            {"Time":300, "Open":4, "High":4, "Low":4, "Close":4, "Volume":"0"},
            {"Time":480, "Open":22, "High":22, "Low":22, "Close":22, "Volume":0},
            {"Time":600, "Open":14, "High":14, "Low":14, "Close":14, "Volume":"0"},
            {"Time":660, "Open":0, "High":0, "Low":0, "Close":0, "Volume":"0"},
            {"Time":720, "Open":14, "High":14, "Low":14, "Close":14, "Volume":"0"},
        ]);
        let native = parse_candles(&raw, 300, 660).unwrap();
        assert_eq!(
            native
                .iter()
                .map(|bar| bar.timestamp_secs)
                .collect::<Vec<_>>(),
            [300, 360, 420, 480, 600]
        );
        let chart = aggregate_candles(native, CandleRange::Hour4.bucket_seconds());
        assert_eq!(chart.len(), 2);
        assert_eq!(chart[0].timestamp_secs, 300);
        assert_eq!(
            [
                chart[0].open,
                chart[0].high,
                chart[0].low,
                chart[0].close,
                chart[0].volume
            ],
            [10.0, 15.0, 9.0, 14.0, 5.0]
        );
        assert_eq!(chart[1].volume, 0.0);
        assert_eq!(chart[1].close, 14.0);
        assert!(
            parse_candles(&serde_json::json!([]), 300, 660)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    #[ignore = "requires read-only access to the live Indodax candle history"]
    fn public_candle_history() {
        let exchange = Indodax::new().unwrap();
        let pairs = exchange.pairs().unwrap();
        for id in ["btcidr", "btcusdt", "idxidr"] {
            let pair = pairs.iter().find(|pair| pair.id == id).unwrap();
            for range in [
                CandleRange::Hour1,
                CandleRange::Hour4,
                CandleRange::Day1,
                CandleRange::Week1,
            ] {
                let candles = exchange.candles(pair, range).unwrap();
                assert!(
                    !candles.is_empty(),
                    "{id} {} had no chart history",
                    range.label()
                );
                assert!(
                    candles
                        .windows(2)
                        .all(|bars| bars[0].timestamp_secs < bars[1].timestamp_secs)
                );
                assert!(candles.iter().all(
                    |bar| bar.timestamp_secs % range.bucket_seconds() == 0 && bar.volume >= 0.0
                ));
                assert!(candles.len() as u64 <= range.span_seconds() / range.bucket_seconds() + 1);
                println!("{id} {}: {} candles", range.label(), candles.len());
            }
        }
    }
    fn history_pair() -> Pair {
        serde_json::from_value(serde_json::json!({
            "id":"btcidr", "ticker_id":"btc_idr", "description":"BTC/IDR",
            "base_currency":"idr", "traded_currency":"btc", "traded_currency_unit":"BTC",
            "quantity_increment":"0.00000001", "trade_min_base_currency":10000
        }))
        .unwrap()
    }

    #[test]
    fn v2_history_preserves_rounded_quote_and_fee_denomination() {
        let raw = serde_json::json!({"data":[{
            "tradeId":72057594037936570_u64, "orderId":"btcidr-limit-3568",
            "symbol":"BTCIDR", "price":"1564455", "qty":"0.1", "quoteQty":156445,
            "commission":"468", "commissionAsset":"idr", "isBuyer":true, "time":1723442692520_u64
        }]});
        let page = parse_history_page(&raw, &history_pair(), ApiVersion::V2).unwrap();
        let trade = &page[0];
        assert_eq!(trade.trade_id, "72057594037936570");
        assert_eq!(trade.order_id, "btcidr-limit-3568");
        assert_eq!(trade.timestamp_ms, 1723442692520);
        assert_eq!(trade.side, Side::Buy);
        assert_eq!(trade.quote_quantity, Decimal::from(156445));
        assert!(trade.quote_quantity_exact);
        assert_eq!(
            trade.commission,
            Some(TradeCommission {
                amount: Decimal::from(468),
                asset: Some("IDR".to_owned()),
            })
        );
        assert!(parse_history_page(&raw, &history_pair(), ApiVersion::V1).is_err());
        assert!(
            parse_history_page(
                &serde_json::json!({"data":[]}),
                &history_pair(),
                ApiVersion::V2
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn v1_history_converts_seconds_and_keeps_fee_currency_unknown() {
        let raw = serde_json::json!({"trades":[{
            "trade_id":"17393994", "order_id":59636253, "type":"sell",
            "btc":"0.00313482", "price":"107202000", "fee":"0.00001", "trade_time":"1578645297"
        }]});
        let page = parse_history_page(&raw, &history_pair(), ApiVersion::V1).unwrap();
        let trade = &page[0];
        assert_eq!(trade.timestamp_ms, 1578645297000);
        assert_eq!(trade.side, Side::Sell);
        assert_eq!(
            trade.quantity,
            Decimal::from_str_exact("0.00313482").unwrap()
        );
        assert_eq!(trade.quote_quantity, trade.price * trade.quantity);
        assert!(!trade.quote_quantity_exact);
        assert_eq!(
            trade.commission,
            Some(TradeCommission {
                amount: Decimal::from_str_exact("0.00001").unwrap(),
                asset: None,
            })
        );
    }

    fn history_fill(id: &str, order: &str, time: u64) -> TradeFill {
        TradeFill {
            trade_id: id.to_owned(),
            order_id: order.to_owned(),
            timestamp_ms: time,
            side: Side::Buy,
            price: Decimal::ONE,
            quantity: Decimal::ONE,
            quote_quantity: Decimal::ONE,
            quote_quantity_exact: true,
            commission: None,
        }
    }

    #[test]
    fn history_pages_overlap_exclusive_boundaries_and_deduplicate_fills() {
        let trades = [
            history_fill("13", "a", 1080),
            history_fill("12", "a", 1070),
            history_fill("11", "a", 1050),
            history_fill("11", "b", 1050),
            history_fill("10", "b", 1020),
        ];
        let mut calls = Vec::new();
        let result = collect_trade_history(1000, 1100, 1, 3, 12, |start, end| {
            calls.push((start, end));
            Ok(trades
                .iter()
                .filter(|fill| start < fill.timestamp_ms && fill.timestamp_ms < end)
                .take(3)
                .cloned()
                .collect())
        })
        .unwrap();
        assert!(calls.len() > 1);
        assert!(result.complete);
        assert_eq!(result.from_ms, 1000);
        assert_eq!(result.to_ms, 1100);
        assert!(result.warning.is_none());
        let ordered = result
            .fills
            .iter()
            .map(|fill| (fill.trade_id.as_str(), fill.order_id.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            ordered,
            [
                ("10", "b"),
                ("11", "a"),
                ("11", "b"),
                ("12", "a"),
                ("13", "a")
            ]
        );
    }

    #[test]
    fn history_preserves_partial_fills_when_budget_or_later_page_fails() {
        let fills = [history_fill("10", "a", 1020), history_fill("11", "b", 1050)];
        let limited =
            collect_trade_history(1000, 1100, 1, 2, 1, |_, _| Ok(fills.to_vec())).unwrap();
        assert_eq!(limited.fills, fills);
        assert!(!limited.complete);
        assert!(limited.warning.is_some());

        let mut requests = 0;
        let failed = collect_trade_history(1000, 1100, 1, 2, 7, |_, _| {
            requests += 1;
            if requests == 1 {
                Ok(fills.to_vec())
            } else {
                Err(ApiError::rate_limited())
            }
        })
        .unwrap();
        assert_eq!(requests, 2);
        assert_eq!(failed.fills, fills);
        assert!(!failed.complete);
        assert!(failed.warning.is_some());

        let saturated_same_time = [history_fill("10", "a", 1050), history_fill("11", "b", 1050)];
        let incomplete =
            collect_trade_history(1049, 1051, 1, 2, 7, |_, _| Ok(saturated_same_time.to_vec()))
                .unwrap();
        assert_eq!(incomplete.fills, saturated_same_time);
        assert!(!incomplete.complete);
    }
    #[test]
    fn order_book_preserves_decimal_prices_and_quantities() {
        let response: Value = serde_json::from_str(
            r#"[["61394.18291701","0.00051801"],[0.00000001,100000000.00000001]]"#,
        )
        .unwrap();
        let levels = parse_depth(&response).unwrap();
        let exact = |value| Decimal::from_str_exact(value).unwrap();
        assert_eq!(
            levels,
            [
                (exact("61394.18291701"), exact("0.00051801")),
                (exact("0.00000001"), exact("100000000.00000001")),
            ]
        );
    }
    #[test]
    fn large_trade_ids_keep_all_digits() {
        let id: Value = serde_json::from_str("72057594152063440").unwrap();
        assert_eq!(
            required_id(&id, "ID transaksi").unwrap(),
            "72057594152063440"
        );
    }
}
