use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, Frame, Layout, Margin, RichText, Sense, Stroke,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use zeroize::Zeroize;

use crate::favorites::Favorites;
use crate::worker::{
    AccountHistoryState, ApiVersion, BalanceView, CandleView, Command, Event, MarketView, NewsView,
    OrderDraft, OrderView, PairView, PositionStatus, PositionUnavailable, ScanConfig, Side,
    SpikeView, Timeframe, TradeFill, Worker, order_book_total_idr,
};

const BACKGROUND: Color32 = Color32::from_rgb(8, 15, 25);
const SURFACE: Color32 = Color32::from_rgb(13, 23, 36);
const SURFACE_ALT: Color32 = Color32::from_rgb(21, 34, 50);
const CHART_SURFACE: Color32 = Color32::from_rgb(10, 19, 30);
const BORDER: Color32 = Color32::from_rgb(32, 49, 68);
const TEXT: Color32 = Color32::from_rgb(229, 238, 247);
const MUTED: Color32 = Color32::from_rgb(151, 172, 194);
const ACCENT: Color32 = Color32::from_rgb(91, 225, 212);
const GREEN: Color32 = Color32::from_rgb(109, 221, 171);
const RED: Color32 = Color32::from_rgb(251, 144, 155);
const AMBER: Color32 = Color32::from_rgb(245, 198, 123);
const HISTORY_PAGE_SIZE: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Markets,
    Scan,
    News,
    Account,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccountTab {
    History,
    Orders,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TradeRail {
    Order,
    Depth,
}

enum Feed<T> {
    Idle,
    Loading,
    Ready(Vec<T>),
    Failed(String),
}

impl<T> From<Result<Vec<T>, String>> for Feed<T> {
    fn from(result: Result<Vec<T>, String>) -> Self {
        match result {
            Ok(values) => Self::Ready(values),
            Err(error) => Self::Failed(error),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Connection {
    Offline,
    Connecting,
    Online,
    Disconnecting,
}

#[derive(Clone, Copy)]
enum PendingAction {
    Submit,
    Cancel,
}

enum Review {
    Submit {
        order: OrderDraft,
        symbol: String,
        base: String,
        quote: String,
        total: String,
    },
    Cancel {
        order: OrderView,
        symbol: String,
    },
}

pub struct App {
    worker: Worker,
    brand: Option<egui::TextureHandle>,
    tab: Tab,
    rail: TradeRail,
    timeframe: Timeframe,
    candles: Feed<CandleView>,
    news: Feed<NewsView>,
    connection: Connection,
    markets: Vec<PairView>,
    selected: String,
    market_query: String,
    quote_filter: String,
    favorites: Favorites,
    favorites_only: bool,
    book: Option<MarketView>,
    balances: Vec<BalanceView>,
    balances_loaded: bool,
    account_tab: AccountTab,
    account_history: AccountHistoryState,
    history_side: Option<Side>,
    history_page: usize,
    orders: Vec<OrderView>,
    orders_pair: String,
    orders_current: bool,
    scan: ScanConfig,
    scan_status: String,
    spikes: Vec<SpikeView>,
    api_version: ApiVersion,
    api_key: String,
    api_secret: String,
    side: Side,
    price: String,
    amount: String,
    validation: Option<String>,
    review: Option<Review>,
    pending: Option<PendingAction>,
    notice: Option<(String, bool)>,
}

impl App {
    pub fn new(context: &eframe::CreationContext<'_>, worker: Worker) -> Self {
        install_theme(&context.egui_ctx);
        let (favorites, favorite_notice) = Favorites::load();

        Self {
            worker,
            brand: crate::brand_icon().map(|icon| {
                let pixels = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                context
                    .egui_ctx
                    .load_texture("nusa_brand", pixels, egui::TextureOptions::LINEAR)
            }),
            tab: Tab::Markets,
            rail: TradeRail::Order,
            timeframe: Timeframe::H1,
            candles: Feed::Idle,
            news: Feed::Idle,
            connection: Connection::Offline,
            markets: Vec::new(),
            selected: String::new(),
            market_query: String::new(),
            quote_filter: String::new(),
            favorites,
            favorites_only: false,
            book: None,
            balances: Vec::new(),
            balances_loaded: false,
            account_tab: AccountTab::History,
            account_history: AccountHistoryState::default(),
            history_side: Some(Side::Buy),
            history_page: 0,
            orders: Vec::new(),
            orders_pair: String::new(),
            orders_current: false,
            scan: ScanConfig::default(),
            scan_status: "Menunggu data pasar…".into(),
            spikes: Vec::new(),
            api_version: ApiVersion::V2,
            api_key: String::new(),
            api_secret: String::new(),
            side: Side::Buy,
            price: String::new(),
            amount: String::new(),
            validation: None,
            review: None,
            pending: None,
            notice: favorite_notice.map(|message| (message, true)),
        }
    }

    fn send(&mut self, command: Command) -> bool {
        match self.worker.send(command) {
            Ok(()) => true,
            Err(error) => {
                self.notice = Some((error.to_string(), true));
                false
            }
        }
    }

    fn receive(&mut self, context: &egui::Context) {
        for _ in 0..100 {
            let Some(event) = self.worker.poll() else {
                return;
            };
            match event {
                Event::Markets(mut pairs) => {
                    pairs.sort_by(|left, right| {
                        (&left.base, &left.quote).cmp(&(&right.base, &right.quote))
                    });
                    self.markets = pairs;
                    if !self.markets.iter().any(|pair| pair.id == self.selected) {
                        let next_pair = self
                            .markets
                            .iter()
                            .find(|pair| {
                                pair.base.eq_ignore_ascii_case("btc")
                                    && pair.quote.eq_ignore_ascii_case("idr")
                            })
                            .or_else(|| self.markets.first())
                            .map(|pair| pair.id.clone());
                        if let Some(pair) = next_pair {
                            self.select_pair(pair);
                        }
                    }
                }
                Event::Market(book) if book.id == self.selected => self.book = Some(book),
                Event::Market(_) => {}
                Event::Candles {
                    pair,
                    timeframe,
                    result,
                } => {
                    if pair == self.selected && timeframe == self.timeframe {
                        self.candles = result.into();
                    }
                }
                Event::News { pair, result } => {
                    if pair == self.selected {
                        self.news = result.into();
                    }
                }
                Event::Account {
                    pair,
                    balances,
                    orders,
                    orders_current,
                } if self.connection == Connection::Online => {
                    self.balances = balances;
                    self.balances_loaded = true;
                    if pair == self.selected {
                        self.orders = orders;
                        self.orders_pair = pair;
                        self.orders_current = orders_current;
                    }
                }
                Event::Account { .. } => {}
                Event::AccountHistory { pair, state } => {
                    if self.connection == Connection::Online && pair == self.selected {
                        self.account_history = state;
                    }
                }
                Event::Connected => {
                    self.connection = Connection::Online;
                    self.account_history.loading =
                        self.tab == Tab::Account && !self.selected.is_empty();
                }
                Event::Disconnected => {
                    self.connection = Connection::Offline;
                    self.balances.clear();
                    self.balances_loaded = false;
                    self.account_history = AccountHistoryState::default();
                    self.history_page = 0;
                    self.orders.clear();
                    self.orders_pair.clear();
                    self.orders_current = false;
                }
                Event::ConnectionFailed(message) => {
                    self.connection = Connection::Offline;
                    self.notice = Some((message, true));
                }
                Event::Spikes(spikes) => self.spikes = spikes,
                Event::ScanStatus(status) => self.scan_status = status,
                Event::Notice(message) => self.notice = Some((message, false)),
                Event::Error(message) => self.notice = Some((message, true)),
                Event::ActionFinished { message, error } => {
                    self.orders_current = false;
                    if matches!(self.pending.take(), Some(PendingAction::Submit)) && !error {
                        self.price.clear();
                        self.amount.clear();
                        self.validation = None;
                    }
                    self.notice = Some((message, error));
                }
            }
        }
        context.request_repaint();
    }

    fn select_pair(&mut self, pair: String) {
        if pair == self.selected {
            return;
        }
        if self.send(Command::SelectMarket(pair.clone())) {
            self.selected = pair;
            self.account_history = AccountHistoryState {
                loading: self.connection == Connection::Online && self.tab == Tab::Account,
                ..Default::default()
            };
            self.history_page = 0;
            self.book = None;
            self.candles = Feed::Loading;
            self.news = Feed::Idle;
            if self.tab == Tab::News {
                self.load_news(false);
            }
            self.orders.clear();
            self.orders_pair.clear();
            self.orders_current = false;
            self.price.clear();
            self.amount.clear();
            self.validation = None;
        }
    }

    fn open_tab(&mut self, tab: Tab) {
        let watches_history = tab == Tab::Account;
        if watches_history != (self.tab == Tab::Account)
            && self.send(Command::WatchAccountHistory(watches_history))
            && watches_history
            && self.connection == Connection::Online
            && !self.selected.is_empty()
        {
            self.account_history.loading = true;
        }
        self.tab = tab;
        if tab == Tab::News && matches!(self.news, Feed::Idle) {
            self.load_news(false);
        }
    }

    fn load_news(&mut self, refresh: bool) {
        let command = if refresh {
            Command::RefreshNews
        } else {
            Command::RequestNews
        };
        if !self.selected.is_empty() && self.send(command) {
            self.news = Feed::Loading;
        }
    }

    fn select_timeframe(&mut self, timeframe: Timeframe) {
        if !self.selected.is_empty() && self.send(Command::SelectTimeframe(timeframe)) {
            self.timeframe = timeframe;
            self.candles = Feed::Loading;
        }
    }

    fn pair_symbol(&self, id: &str) -> String {
        self.markets
            .iter()
            .find(|pair| pair.id == id)
            .map_or_else(|| id.to_uppercase(), symbol)
    }

    fn account_status(&self) -> (&'static str, Color32) {
        match self.connection {
            Connection::Online => ("API terhubung", GREEN),
            Connection::Connecting => ("Menghubungkan…", AMBER),
            Connection::Disconnecting => ("Memutus koneksi…", AMBER),
            Connection::Offline => ("API belum terhubung", MUTED),
        }
    }

    fn header(&mut self, context: &egui::Context) {
        egui::TopBottomPanel::top("nusa_header")
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(context, |ui| {
                ui.horizontal(|ui| {
                    if let Some(brand) = &self.brand {
                        ui.image((brand.id(), egui::vec2(30.0, 30.0)));
                    }
                    ui.label(RichText::new("Nusa IDXAPP").size(21.0).strong());
                    ui.add_space(15.0);
                    ui.separator();
                    ui.add_space(6.0);
                    for (tab, label) in [
                        (Tab::Markets, "Terminal"),
                        (Tab::Scan, "Pemindai volume"),
                        (Tab::News, "Berita"),
                        (Tab::Account, "Akun & pesanan"),
                    ] {
                        if ui.add(selector(label, self.tab == tab)).clicked() {
                            self.open_tab(tab);
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (status, color) = self.account_status();
                        let dot_radius = 3.5;
                        let mut label = egui::text::LayoutJob::default();
                        label.append(
                            status,
                            2.0 * dot_radius + 7.0,
                            egui::TextFormat {
                                font_id: egui::TextStyle::Button.resolve(ui.style()),
                                color,
                                ..Default::default()
                            },
                        );
                        let button = ui.button(label);
                        let dot_center = egui::pos2(
                            button.rect.left() + ui.spacing().button_padding.x + dot_radius,
                            button.rect.center().y,
                        );
                        ui.painter().circle_filled(dot_center, dot_radius, color);
                        if button.clicked() {
                            self.open_tab(Tab::Account);
                        }
                    });
                });
            });
    }

    fn notice_bar(&mut self, ui: &mut egui::Ui) {
        let Some((message, error)) = self.notice.as_ref() else {
            return;
        };
        let color = if *error { RED } else { GREEN };
        let mut dismiss = false;
        surface()
            .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.55)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    dismiss = ui.small_button("Tutup").clicked();
                    ui.label(RichText::new(message).color(color));
                });
            });
        if dismiss {
            self.notice = None;
        }
        ui.add_space(12.0);
    }

    fn workspace_screen(&mut self, ui: &mut egui::Ui) {
        let list_width = (ui.available_width() * 0.215).clamp(226.0, 290.0);
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(list_width, ui.available_height()),
                Layout::top_down(Align::Min),
                |ui| self.market_list(ui),
            );

            ui.allocate_ui_with_layout(ui.available_size(), Layout::top_down(Align::Min), |ui| {
                let id = if self.tab == Tab::News {
                    "news_scroll"
                } else {
                    "terminal_scroll"
                };
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.tab == Tab::News {
                            self.news_screen(ui);
                        } else {
                            self.market_detail(ui);
                        }
                    });
            });
        });
    }

    fn toggle_favorite(&mut self, pair: &str) {
        if let Err(error) = self.favorites.toggle(pair) {
            self.notice = Some((error, true));
        }
    }

    fn market_list(&mut self, ui: &mut egui::Ui) {
        surface().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Pasar Indodax").size(17.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Muat ulang").clicked() {
                        self.send(Command::RefreshMarkets);
                    }
                });
            });
            let mut reset_scroll = ui
                .add(
                    egui::TextEdit::singleline(&mut self.market_query)
                        .desired_width(f32::INFINITY)
                        .hint_text("Cari aset atau pair"),
                )
                .changed();
            ui.horizontal(|ui| {
                for (value, label) in [("", "Semua"), ("IDR", "IDR"), ("USDT", "USDT")] {
                    if ui
                        .selectable_label(self.quote_filter == value, label)
                        .clicked()
                    {
                        self.quote_filter.clear();
                        self.quote_filter.push_str(value);
                        reset_scroll = true;
                    }
                }
            });

            let favorite_count = self.favorites.len();
            if ui
                .selectable_label(self.favorites_only, format!("Favorit ({favorite_count})"))
                .on_hover_text("Tampilkan hanya pair yang dibintangi")
                .clicked()
            {
                self.favorites_only = !self.favorites_only;
                reset_scroll = true;
            }

            let query = normalize_search(&self.market_query);
            let matches: Vec<&PairView> = self
                .markets
                .iter()
                .filter(|pair| {
                    (!self.favorites_only || self.favorites.contains(&pair.id))
                        && (self.quote_filter.is_empty()
                            || pair.quote.eq_ignore_ascii_case(&self.quote_filter))
                        && (query.is_empty()
                            || normalize_search(&pair.id).contains(&query)
                            || normalize_search(&pair.name).contains(&query)
                            || normalize_search(&symbol(pair)).contains(&query))
                })
                .collect();

            ui.horizontal(|ui| {
                ui.label(quiet(format!("{} pair", matches.len())).size(12.0));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(quiet("Harga terakhir").size(12.0));
                });
            });
            ui.separator();
            if matches.is_empty() {
                let message = if self.favorites_only && favorite_count == 0 {
                    "Belum ada favorit. Matikan filter Favorit lalu klik bintang di samping pair."
                } else if self.markets.is_empty() {
                    "Menunggu daftar pasar Indodax…"
                } else if self.favorites_only {
                    "Tidak ada favorit yang cocok dengan pencarian dan filter saat ini."
                } else {
                    "Tidak ada pair yang cocok."
                };
                ui.label(quiet(message));
            }

            let mut chosen = None;
            let mut starred = None;
            let scroll = egui::ScrollArea::vertical()
                .id_salt("market_list_scroll")
                .auto_shrink([false, false]);
            let scroll = if reset_scroll {
                scroll.vertical_scroll_offset(0.0)
            } else {
                scroll
            };
            scroll.show_rows(ui, 38.0, matches.len(), |ui, range| {
                for pair in &matches[range] {
                    let selected = pair.id == self.selected;
                    let marked = self.favorites.contains(&pair.id);
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 38.0),
                        Sense::hover(),
                    );
                    let star_rect = egui::Rect::from_min_max(
                        rect.min,
                        egui::pos2(rect.left() + 29.0, rect.bottom()),
                    );
                    let detail_rect = egui::Rect::from_min_max(
                        egui::pos2(star_rect.right(), rect.top()),
                        rect.max,
                    );
                    let detail = ui.interact(
                        detail_rect,
                        ui.make_persistent_id(("market", &pair.id)),
                        Sense::click(),
                    );
                    let star = ui.interact(
                        star_rect,
                        ui.make_persistent_id(("market_favorite", &pair.id)),
                        Sense::click(),
                    );
                    let pair_label = symbol(pair);
                    detail.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            ui.is_enabled(),
                            selected,
                            &pair_label,
                        )
                    });

                    if selected || detail.hovered() || star.hovered() {
                        let color = if selected {
                            ACCENT.gamma_multiply(0.12)
                        } else {
                            SURFACE_ALT
                        };
                        ui.painter().rect_filled(rect, CornerRadius::same(6), color);
                    }
                    if selected {
                        ui.painter().rect_filled(
                            egui::Rect::from_min_size(
                                rect.left_top() + egui::vec2(0.0, 6.0),
                                egui::vec2(2.0, 26.0),
                            ),
                            1,
                            ACCENT,
                        );
                    }
                    if detail.has_focus() {
                        ui.painter().rect_stroke(
                            detail_rect.shrink(1.0),
                            5,
                            Stroke::new(1.0_f32, ACCENT),
                            egui::StrokeKind::Inside,
                        );
                    }

                    let price = ui.painter().text(
                        rect.right_top() + egui::vec2(-7.0, 4.0),
                        egui::Align2::RIGHT_TOP,
                        optional_number(pair.last),
                        egui::FontId::monospace(12.0),
                        TEXT,
                    );
                    ui.painter_at(
                        detail_rect.with_max_x((price.left() - 4.0).max(detail_rect.left())),
                    )
                    .text(
                        detail_rect.left_top() + egui::vec2(3.0, 4.0),
                        egui::Align2::LEFT_TOP,
                        &pair_label,
                        egui::FontId::proportional(13.0),
                        if selected { ACCENT } else { TEXT },
                    );
                    let change = ui.painter().text(
                        rect.right_bottom() + egui::vec2(-7.0, -4.0),
                        egui::Align2::RIGHT_BOTTOM,
                        change_label(pair.change),
                        egui::FontId::monospace(11.0),
                        change_color(pair.change),
                    );
                    let asset_label = if pair.name.eq_ignore_ascii_case(&pair_label) {
                        pair.base.to_uppercase()
                    } else {
                        pair.name.clone()
                    };
                    ui.painter_at(
                        detail_rect.with_max_x((change.left() - 4.0).max(detail_rect.left())),
                    )
                    .text(
                        detail_rect.left_bottom() + egui::vec2(3.0, -4.0),
                        egui::Align2::LEFT_BOTTOM,
                        asset_label,
                        egui::FontId::proportional(11.0),
                        MUTED,
                    );

                    if paint_favorite_control(ui, star, marked, &pair_label, 6.5).clicked() {
                        starred = Some(pair.id.clone());
                    } else if detail
                        .on_hover_text(format!("{pair_label} · {}", pair.name))
                        .clicked()
                    {
                        chosen = Some(pair.id.clone());
                    }
                }
            });
            if let Some(pair) = starred {
                self.toggle_favorite(&pair);
                ui.ctx().request_repaint();
            } else if let Some(pair) = chosen {
                self.select_pair(pair);
            }
        });
    }

    fn market_detail(&mut self, ui: &mut egui::Ui) {
        let Some(pair) = self.markets.iter().find(|pair| pair.id == self.selected) else {
            surface().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading("Terminal perdagangan");
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(quiet("Menunggu daftar pasar Indodax…"));
                });
            });
            return;
        };

        let pair_id = pair.id.clone();
        let name = pair.name.clone();
        let pair_symbol = symbol(pair);
        let marked = self.favorites.contains(&pair_id);
        let base = pair.base.to_uppercase();
        let quote = pair.quote.to_uppercase();
        let last = pair.last;
        let change = pair.change;
        let volume = pair.volume;
        let high = pair.high;
        let low = pair.low;
        let quote_to_idr = pair.quote_to_idr;
        let active = pair.active;
        let constraints = [
            ("Minimum pesanan", pair.min_notional.clone(), quote.clone()),
            (
                "Kelipatan harga",
                pair.price_increment.clone(),
                quote.clone(),
            ),
            (
                "Kelipatan jumlah",
                pair.quantity_increment.clone(),
                base.clone(),
            ),
        ];

        surface().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&pair_symbol).size(31.0).strong());
                if favorite_button(ui, marked, &pair_symbol).clicked() {
                    self.toggle_favorite(&pair_id);
                    ui.ctx().request_repaint();
                }
                if !name.is_empty() && !name.eq_ignore_ascii_case(&pair_symbol) {
                    ui.label(quiet(&name));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (label, color) = if active {
                        ("Pasar aktif", GREEN)
                    } else {
                        ("Pasar nonaktif", AMBER)
                    };
                    ui.label(RichText::new(label).color(color).size(12.0));
                });
            });
            ui.add_space(2.0);
            ui.columns(3, |columns| {
                metric(
                    &mut columns[0],
                    "Harga terakhir",
                    with_unit(last, &quote),
                    TEXT,
                );
                metric(
                    &mut columns[1],
                    "Perubahan 24 jam",
                    change_label(change),
                    change_color(change),
                );
                metric(
                    &mut columns[2],
                    "Volume 24 jam",
                    with_unit(volume, &quote),
                    TEXT,
                );
            });
        });
        ui.add_space(11.0);

        let render_analysis = |app: &mut Self, ui: &mut egui::Ui| {
            app.chart_card(ui, &base, &quote);
            ui.add_space(11.0);
            app.market_context(ui, &quote, high, low);
        };
        let render_trade = |app: &mut Self, ui: &mut egui::Ui| {
            surface().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    for (rail, label) in [
                        (TradeRail::Order, "Transaksi"),
                        (TradeRail::Depth, "Order book"),
                    ] {
                        if ui.add(selector(label, app.rail == rail)).clicked() && app.rail != rail {
                            app.rail = rail;
                            ui.ctx().request_repaint();
                        }
                    }
                });
                ui.separator();
                match app.rail {
                    TradeRail::Order => {
                        app.order_form(ui, &pair_symbol, &base, &quote, active, &constraints)
                    }
                    TradeRail::Depth => app.order_book(ui, &base, &quote, quote_to_idr),
                }
            });
        };

        if ui.available_width() >= 712.0 {
            let trade_width = match self.rail {
                TradeRail::Order => (ui.available_width() * 0.31).clamp(269.0, 326.0),
                TradeRail::Depth => (ui.available_width() * 0.43).clamp(355.0, 425.0),
            };
            let chart_width = ui.available_width() - trade_width - ui.spacing().item_spacing.x;
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(chart_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| render_analysis(self, ui),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(trade_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| render_trade(self, ui),
                );
            });
        } else {
            render_analysis(self, ui);
            ui.add_space(11.0);
            render_trade(self, ui);
        }
    }

    fn chart_card(&mut self, ui: &mut egui::Ui, base: &str, quote: &str) {
        let mut choose = None;
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Grafik harga").size(19.0).strong());
                ui.add_space(5.0);
                for (timeframe, label) in [
                    (Timeframe::H1, "1 jam"),
                    (Timeframe::H4, "4 jam"),
                    (Timeframe::D1, "1 hari"),
                    (Timeframe::W1, "7 hari"),
                ] {
                    if ui
                        .add(selector(label, self.timeframe == timeframe))
                        .clicked()
                        && self.timeframe != timeframe
                    {
                        choose = Some(timeframe);
                    }
                }
            });
            let interval = match self.timeframe {
                Timeframe::H1 => "1 menit",
                Timeframe::H4 => "5 menit",
                Timeframe::D1 => "30 menit",
                Timeframe::W1 => "1 jam",
            };
            ui.label(
                quiet(format!(
                    "Lilin {interval}   ·   Harga ({quote})   ·   Volume ({base})   ·   WIB"
                ))
                .size(12.0),
            );

            match &self.candles {
                Feed::Ready(values) if !values.is_empty() => candle_chart(ui, values, quote, base),
                Feed::Ready(_) => {
                    chart_message(ui, "Belum ada data harga untuk rentang ini.", false)
                }
                Feed::Loading | Feed::Idle => {
                    chart_message(ui, "Memuat riwayat harga Indodax…", true)
                }
                Feed::Failed(error) => {
                    chart_message(ui, error, false);
                    if ui.small_button("Coba lagi").clicked() {
                        choose = Some(self.timeframe);
                    }
                }
            };
        });
        if let Some(timeframe) = choose {
            self.select_timeframe(timeframe);
        }
    }

    fn market_context(&self, ui: &mut egui::Ui, quote: &str, high: Option<f64>, low: Option<f64>) {
        let spread = self.book.as_ref().and_then(best_spread);
        let spread_text = spread.map_or_else(
            || "—".into(),
            |value| format!("{} {quote}", decimal_number(value)),
        );
        surface().show(ui, |ui| {
            ui.label(RichText::new("Ringkasan pasar").size(16.0).strong());
            ui.columns(3, |columns| {
                metric(
                    &mut columns[0],
                    "Tertinggi 24 jam",
                    with_unit(high, quote),
                    TEXT,
                );
                metric(
                    &mut columns[1],
                    "Terendah 24 jam",
                    with_unit(low, quote),
                    TEXT,
                );
                metric(&mut columns[2], "Spread", spread_text, TEXT);
            });
        });
    }

    fn news_screen(&mut self, ui: &mut egui::Ui) {
        let pair = self.pair_symbol(&self.selected);
        let mut refresh = false;
        surface().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Berita pasar").size(24.0).strong());
                if !pair.is_empty() {
                    ui.label(RichText::new(&pair).color(ACCENT).strong());
                    let selected = self.selected.clone();
                    if favorite_button(ui, self.favorites.contains(&selected), &pair).clicked() {
                        self.toggle_favorite(&selected);
                        ui.ctx().request_repaint();
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    refresh = ui
                        .add_enabled(
                            !pair.is_empty() && !matches!(self.news, Feed::Loading),
                            egui::Button::new("Perbarui berita"),
                        )
                        .clicked();
                });
            });
            ui.label(quiet(
                "Pilih pair di daftar pasar untuk mencari berita aset tersebut.",
            ));
        });
        if refresh {
            self.load_news(true);
        }
        ui.add_space(11.0);

        match &self.news {
            Feed::Ready(news) if !news.is_empty() => {
                for story in news {
                    news_card(ui, story);
                    ui.add_space(8.0);
                }
            }
            state => {
                surface().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match state {
                        Feed::Idle => {
                            ui.label(quiet("Pilih pair untuk memuat berita."));
                        }
                        Feed::Loading => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(quiet("Mencari berita terbaru…"));
                            });
                        }
                        Feed::Ready(_) => {
                            ui.label(quiet("Tidak ada berita yang ditemukan untuk aset ini."));
                        }
                        Feed::Failed(error) => {
                            ui.label(RichText::new(error).color(AMBER));
                        }
                    }
                });
            }
        }
    }

    fn order_book(
        &self,
        ui: &mut egui::Ui,
        base: &str,
        quote: &str,
        quote_to_idr: Option<Decimal>,
    ) {
        let Some(book) = &self.book else {
            ui.label(quiet("Memuat antrean beli dan jual…"));
            return;
        };

        ui.label(
            quiet(format!(
                "Diperbarui {}",
                wib_time(book.updated_at, "%H:%M:%S WIB")
            ))
            .size(12.0),
        );
        let rupiah_caption = if quote == "IDR" {
            "Total per level dibulatkan ke rupiah terdekat.".to_owned()
        } else if let Some(rate) = quote_to_idr {
            format!(
                "Estimasi total per level memakai kurs Indodax Rp{} per {quote}, dibulatkan ke rupiah terdekat.",
                decimal_number(rate),
            )
        } else {
            format!("Kurs {quote}/IDR belum tersedia. Total per level ditampilkan sebagai —.")
        };
        ui.label(quiet(rupiah_caption).size(11.5));

        let asks = book_levels(&book.asks, quote_to_idr);
        let bids = book_levels(&book.bids, quote_to_idr);
        let maximum = asks
            .iter()
            .chain(&bids)
            .map(|level| level.quantity)
            .max()
            .unwrap_or(Decimal::ZERO);
        let headers = [
            format!("Harga ({quote})"),
            format!("Jumlah ({base})"),
            "Total (Rp)".to_owned(),
        ];
        let available_width = ui.available_width();
        let (table_width, column_ends) =
            book_column_layout(ui, available_width, &headers, asks.iter().chain(&bids));

        egui::ScrollArea::horizontal()
            .id_salt(("order_book_levels", &book.id))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_min_width(table_width);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(table_width, 20.0), Sense::hover());
                for (header, x) in headers.iter().zip(column_ends) {
                    ui.painter().text(
                        egui::pos2(rect.left() + x, rect.center().y),
                        egui::Align2::RIGHT_CENTER,
                        header,
                        egui::FontId::proportional(11.5),
                        MUTED,
                    );
                }

                book_side(ui, "Jual", &asks, RED, maximum, column_ends, &headers);
                if let Some(spread) = best_spread(book) {
                    ui.label(
                        quiet(format!("Selisih harga  {} {quote}", decimal_number(spread)))
                            .size(12.0),
                    );
                }
                book_side(ui, "Beli", &bids, GREEN, maximum, column_ends, &headers);
            });
    }

    fn order_form(
        &mut self,
        ui: &mut egui::Ui,
        pair: &str,
        base: &str,
        quote: &str,
        active: bool,
        constraints: &[(&str, String, String)],
    ) {
        ui.label(RichText::new("Pesanan limit").size(19.0).strong());

        let connected = self.connection == Connection::Online;
        if !connected && ui.button("Hubungkan API Indodax").clicked() {
            self.open_tab(Tab::Account);
        }

        ui.add_enabled_ui(active && self.pending.is_none(), |ui| {
            ui.horizontal(|ui| {
                let buy = matches!(self.side, Side::Buy);
                if ui
                    .selectable_label(buy, RichText::new("Beli").color(GREEN))
                    .clicked()
                {
                    self.side = Side::Buy;
                    self.validation = None;
                }
                if ui
                    .selectable_label(!buy, RichText::new("Jual").color(RED))
                    .clicked()
                {
                    self.side = Side::Sell;
                    self.validation = None;
                }
            });

            ui.label(format!("Harga per {base} ({quote})"));
            let price = ui.add(
                egui::TextEdit::singleline(&mut self.price)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("0.00"),
            );
            ui.label(format!("Jumlah ({base})"));
            let amount = ui.add(
                egui::TextEdit::singleline(&mut self.amount)
                    .desired_width(f32::INFINITY)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("0.00"),
            );
            if price.changed() || amount.changed() {
                self.validation = None;
            }
            ui.label(quiet("Gunakan titik untuk pecahan, tanpa pemisah ribuan.").size(12.0));

            for (rule, value, unit) in constraints {
                if !value.is_empty() && value != "0" {
                    ui.label(quiet(format!("{rule}  {value} {unit}")).size(12.0));
                }
            }

            if let Some(error) = &self.validation {
                ui.label(RichText::new(error).color(RED));
            }
            ui.add_space(5.0);
            let label = if self.pending.is_some() {
                "Memproses…"
            } else {
                "Tinjau pesanan"
            };
            if ui
                .add_enabled(
                    connected,
                    primary_button(label, ACCENT).min_size(egui::vec2(ui.available_width(), 33.0)),
                )
                .clicked()
            {
                let order = OrderDraft {
                    pair: self.selected.clone(),
                    side: self.side,
                    price: self.price.trim().to_owned(),
                    amount: self.amount.trim().to_owned(),
                };
                match self.worker.review(&order) {
                    Ok(total) => {
                        self.review = Some(Review::Submit {
                            order,
                            symbol: pair.to_owned(),
                            base: base.to_owned(),
                            quote: quote.to_owned(),
                            total,
                        });
                    }
                    Err(error) => self.validation = Some(error.to_string()),
                }
            }
        });

        if active && connected {
            let asset = if matches!(self.side, Side::Buy) {
                quote
            } else {
                base
            };
            if let Some(balance) = self
                .balances
                .iter()
                .find(|balance| balance.asset.eq_ignore_ascii_case(asset))
            {
                ui.label(quiet(format!("Tersedia  {} {asset}", balance.available)).size(12.0));
            }
        }
    }

    fn scanner_screen(&mut self, ui: &mut egui::Ui) {
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Pemindai volume").size(21.0).strong());
            ui.label(quiet(
                "Membandingkan nilai transaksi yang sudah terjadi dengan volume historis pair yang sama. Perubahan harga memberi konteks. Sinyal ini tidak menunjukkan niat pelaku pasar.",
            ));
            ui.add_space(7.0);
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.scan.enabled, "Aktif");
                ui.label(quiet("Jendela"));
                egui::ComboBox::from_id_salt("scan_window")
                    .selected_text(format!("{} menit", self.scan.window_minutes))
                    .show_ui(ui, |ui| {
                        for minutes in [1, 3, 5, 10, 15] {
                            ui.selectable_value(
                                &mut self.scan.window_minutes,
                                minutes,
                                format!("{minutes} menit"),
                            );
                        }
                    });
                ui.label(quiet("Ambang"));
                ui.add(
                    egui::DragValue::new(&mut self.scan.multiple)
                        .range(1.1..=50.0)
                        .speed(0.1)
                        .suffix("×"),
                );
                ui.label(quiet("Min. transaksi"));
                ui.add(egui::DragValue::new(&mut self.scan.min_trades).range(1..=100_000));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(quiet("Min. volume IDR"));
                ui.add(egui::DragValue::new(&mut self.scan.min_idr_volume)
                    .range(0.0..=1.0e15).speed(50_000.0));
                ui.label(quiet("Min. volume USDT"));
                ui.add(egui::DragValue::new(&mut self.scan.min_usdt_volume)
                    .range(0.0..=1.0e12).speed(1.0));
                if ui.add(primary_button("Terapkan", ACCENT)).clicked() {
                    self.send(Command::SetScan(ScanConfig {
                        enabled: self.scan.enabled,
                        multiple: self.scan.multiple,
                        min_trades: self.scan.min_trades,
                        min_idr_volume: self.scan.min_idr_volume,
                        min_usdt_volume: self.scan.min_usdt_volume,
                        window_minutes: self.scan.window_minutes,
                    }));
                }
            });
            ui.label(RichText::new(&self.scan_status).color(ACCENT).size(13.0));
        });
        ui.add_space(10.0);

        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Lonjakan terdeteksi").size(19.0).strong());
                ui.label(quiet(format!("{} pair", self.spikes.len())));
            });
            if self.spikes.is_empty() {
                ui.label(quiet("Belum ada lonjakan yang memenuhi ambang."));
                return;
            }

            let mut chosen = None;
            egui::ScrollArea::horizontal()
                .id_salt("scan_results")
                .show(ui, |ui| {
                    egui::Grid::new("scan_results_grid")
                        .striped(true)
                        .spacing(egui::vec2(15.0, 8.0))
                        .min_col_width(80.0)
                        .show(ui, |ui| {
                            for title in [
                                "Pair",
                                "Rasio",
                                "Volume jendela",
                                "Volume acuan",
                                "Harga di jendela",
                                "Transaksi",
                                "Akhir jendela",
                            ] {
                                ui.label(quiet(title));
                            }
                            ui.end_row();
                            for spike in &self.spikes {
                                let pair_symbol = self.pair_symbol(&spike.pair);
                                let quote = self
                                    .markets
                                    .iter()
                                    .find(|pair| pair.id == spike.pair)
                                    .map(|pair| pair.quote.to_uppercase())
                                    .unwrap_or_default();
                                if ui.link(pair_symbol).clicked() {
                                    chosen = Some(spike.pair.clone());
                                }
                                match spike.ratio {
                                    Some(ratio) => {
                                        ui.label(figures(
                                            format!("{}×", number_at(ratio, 1)),
                                            AMBER,
                                        ));
                                    }
                                    None => {
                                        ui.label(quiet("Acuan nol"));
                                    }
                                }
                                ui.label(figures(
                                    format!("{} {quote}", number(spike.volume)),
                                    TEXT,
                                ));
                                ui.label(figures(
                                    format!("{} {quote}", number(spike.baseline)),
                                    MUTED,
                                ));
                                ui.label(figures(
                                    change_label(spike.change),
                                    change_color(spike.change),
                                ));
                                ui.label(figures(spike.count.to_string(), TEXT));
                                ui.label(figures(wib_time(spike.window_end, "%H:%M WIB"), MUTED));
                                ui.end_row();
                            }
                        });
                });
            if let Some(pair) = chosen {
                self.select_pair(pair);
                self.open_tab(Tab::Markets);
            }
        });
    }

    fn account_screen(&mut self, ui: &mut egui::Ui) {
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("Koneksi Indodax").size(21.0).strong());
                let (text, color) = self.account_status();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(text).color(color));
                });
            });

            if self.connection == Connection::Online {
                ui.horizontal(|ui| {
                    if ui.button("Perbarui akun").clicked()
                        && self.send(Command::RefreshAccount)
                        && !self.selected.is_empty()
                    {
                        self.account_history.loading = true;
                    }
                    if ui
                        .add_enabled(
                            self.pending.is_none(),
                            egui::Button::new("Putuskan koneksi"),
                        )
                        .clicked()
                        && self.send(Command::Disconnect)
                    {
                        self.connection = Connection::Disconnecting;
                    }
                });
                return;
            }

            ui.label(quiet("Gunakan izin Reading untuk saldo dan riwayat. Kredensial disimpan di memori selama sesi."));
            ui.add_enabled_ui(self.connection == Connection::Offline, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Versi API");
                    egui::ComboBox::from_id_salt("api_version")
                        .selected_text(api_label(self.api_version))
                        .show_ui(ui, |ui| {
                            for version in [ApiVersion::V2, ApiVersion::V1] {
                                if ui
                                    .selectable_label(
                                        api_label(self.api_version) == api_label(version),
                                        api_label(version),
                                    )
                                    .clicked()
                                {
                                    self.api_version = version;
                                }
                            }
                        });
                });
                credential_field(ui, "API Key", &mut self.api_key);
                credential_field(ui, "API Secret", &mut self.api_secret);
                let filled = !self.api_key.trim().is_empty() && !self.api_secret.trim().is_empty();
                if ui
                    .add_enabled(filled, primary_button("Hubungkan", ACCENT))
                    .clicked()
                {
                    let key = self.api_key.trim().to_owned();
                    let secret = self.api_secret.trim().to_owned();
                    self.api_key.zeroize();
                    self.api_secret.zeroize();
                    if self.send(Command::Connect {
                        version: self.api_version,
                        key,
                        secret,
                    }) {
                        self.connection = Connection::Connecting;
                    }
                }
            });
        });

        if self.connection != Connection::Online {
            return;
        }

        ui.add_space(10.0);
        if ui.available_width() >= 925.0 {
            let balance_width = (ui.available_width() * 0.29).clamp(270.0, 350.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(balance_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| self.balance_list(ui),
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(ui.available_width(), 0.0),
                    Layout::top_down(Align::Min),
                    |ui| self.account_detail(ui),
                );
            });
        } else {
            self.balance_list(ui);
            ui.add_space(10.0);
            self.account_detail(ui);
        }
    }

    fn balance_list(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Saldo").size(19.0).strong());
            if !self.balances_loaded {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(quiet("Memuat saldo Indodax…"));
                });
                return;
            }
            if self.balances.is_empty() {
                ui.label(quiet("Saldo akun ini kosong."));
                return;
            }
            ui.label(quiet("Pilih aset untuk melihat posisi dan riwayatnya.").size(12.0));

            let selected_asset = self
                .markets
                .iter()
                .find(|pair| pair.id == self.selected)
                .and_then(|pair| self.balance_for_pair(pair))
                .map(|balance| balance.asset.as_str());
            egui::ScrollArea::horizontal()
                .id_salt("balances_horizontal")
                .show(ui, |ui| {
                    egui::Grid::new("balance_grid")
                        .striped(true)
                        .spacing(egui::vec2(13.0, 8.0))
                        .show(ui, |ui| {
                            for title in ["Aset", "Tersedia", "Tertahan"] {
                                ui.label(quiet(title));
                            }
                            ui.end_row();
                            for balance in &self.balances {
                                let asset = balance.asset.to_uppercase();
                                if let Some(pair) = preferred_account_pair(&self.markets, &asset) {
                                    let selected = selected_asset
                                        .is_some_and(|value| value.eq_ignore_ascii_case(&asset));
                                    if ui
                                        .selectable_label(
                                            selected,
                                            RichText::new(&asset).color(ACCENT).strong(),
                                        )
                                        .on_hover_text(format!(
                                            "Lihat posisi dan riwayat {}",
                                            symbol(pair)
                                        ))
                                        .clicked()
                                    {
                                        chosen = Some(pair.id.clone());
                                    }
                                } else {
                                    ui.label(RichText::new(&asset).strong()).on_hover_text(
                                        "Belum ada pair dengan aset ini sebagai aset dasar.",
                                    );
                                }
                                ui.label(figures(&balance.available, TEXT));
                                ui.label(figures(&balance.hold, MUTED));
                                ui.end_row();
                            }
                        });
                });
        });
        if let Some(pair) = chosen {
            self.account_tab = AccountTab::History;
            self.select_pair(pair);
        }
    }

    fn account_detail(&mut self, ui: &mut egui::Ui) {
        let mut chosen = None;
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                for (tab, label) in [
                    (AccountTab::History, "Posisi & riwayat"),
                    (AccountTab::Orders, "Pesanan terbuka"),
                ] {
                    if ui.add(selector(label, self.account_tab == tab)).clicked() {
                        self.account_tab = tab;
                    }
                }
                if let Some(active) = self.markets.iter().find(|pair| pair.id == self.selected) {
                    let mut pairs = self.markets.iter().filter(|pair| {
                        pair.account_asset
                            .eq_ignore_ascii_case(&active.account_asset)
                    });
                    if pairs.clone().nth(1).is_some() {
                        egui::ComboBox::from_id_salt("account_pair_choice")
                            .selected_text(symbol(active))
                            .show_ui(ui, |ui| {
                                for pair in pairs.by_ref() {
                                    if ui
                                        .selectable_label(pair.id == active.id, symbol(pair))
                                        .clicked()
                                    {
                                        chosen = Some(pair.id.clone());
                                    }
                                }
                            });
                    } else {
                        ui.label(RichText::new(symbol(active)).color(ACCENT));
                    }
                }
            });
        });
        if let Some(pair) = chosen {
            self.select_pair(pair);
        }
        ui.add_space(8.0);
        match self.account_tab {
            AccountTab::History => self.account_history_panel(ui),
            AccountTab::Orders => self.order_list(ui),
        }
    }

    fn account_history_panel(&mut self, ui: &mut egui::Ui) {
        let Some(pair) = self.markets.iter().find(|pair| pair.id == self.selected) else {
            surface().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(quiet(
                    "Pilih aset atau pair untuk melihat posisi dan riwayat.",
                ));
            });
            return;
        };

        let base = pair.base.to_uppercase();
        let quote = pair.quote.to_uppercase();
        let last_price = pair.last_decimal;
        let state = &self.account_history;
        let asset_balance = self
            .balances_loaded
            .then(|| self.balance_quantity(pair))
            .flatten();

        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Estimasi posisi spot").size(19.0).strong());
            ui.label(quiet("Modal rata-rata tertimbang dihitung dari eksekusi pada pair terpilih dan dicocokkan dengan saldo total. Deposit, reward, swap, atau transaksi di pair lain dapat membuat modal tidak dapat dihitung.").size(12.0));

            let position = match &state.position {
                PositionStatus::Known(metrics) => Some(metrics),
                _ => None,
            };
            let mark = position.and_then(|metrics| metrics.at_price(last_price));
            let currency_places = if quote == "IDR" { 2 } else { 6 };
            let pnl_color = mark.map_or(MUTED, |value| {
                if value.unrealized_quote > Decimal::ZERO {
                    GREEN
                } else if value.unrealized_quote < Decimal::ZERO {
                    RED
                } else {
                    MUTED
                }
            });
            let pnl_text = mark.map_or_else(
                || "—".to_owned(),
                |value| {
                    format!(
                        "{} {quote} ({}%)",
                        signed_decimal(value.unrealized_quote, currency_places),
                        signed_decimal(value.unrealized_percent, 2),
                    )
                },
            );

            ui.columns(3, |columns| {
                metric(
                    &mut columns[0], "Saldo total (tersedia + tertahan)",
                    decimal_metric(asset_balance, &base, None), TEXT,
                );
                metric(
                    &mut columns[1], "Rata-rata modal beli",
                    decimal_metric(position.map(|value| value.average_cost), &quote, Some(8)), TEXT,
                );
                metric(&mut columns[2], "P/L belum terealisasi", pnl_text, pnl_color);
            });
            ui.columns(3, |columns| {
                metric(
                    &mut columns[0], "Harga terakhir",
                    decimal_metric(mark.map(|value| value.price).or(last_price), &quote, None), TEXT,
                );
                metric(
                    &mut columns[1], "Modal posisi",
                    decimal_metric(position.map(|value| value.total_cost), &quote, Some(currency_places)), TEXT,
                );
                metric(
                    &mut columns[2], "Nilai pasar posisi",
                    decimal_metric(mark.map(|value| value.market_value), &quote, Some(currency_places)), TEXT,
                );
            });

            match state.position {
                PositionStatus::Known(metrics) => {
                    if mark.is_none() {
                        let reason = if last_price.is_none() {
                            "Harga pasar terkini belum tersedia untuk menghitung P/L."
                        } else {
                            "P/L belum dapat dihitung dari harga terakhir dan modal posisi."
                        };
                        ui.label(quiet(reason).size(12.0));
                    }
                    if metrics.excludes_unknown_fees {
                        ui.label(quiet("Biaya yang tidak dilaporkan belum termasuk dalam estimasi.").size(12.0));
                    }
                    if metrics.quote_quantity_estimated {
                        ui.label(quiet("Sebagian nilai pembelian ditaksir dari harga × jumlah aset.").size(12.0));
                    }
                    if !metrics.balance_difference.is_zero() {
                        ui.label(quiet(format!(
                            "Jumlah yang dapat ditelusuri {} {base}. Selisih dengan saldo {} {base}.",
                            decimal_number(metrics.quantity),
                            signed_decimal(metrics.balance_difference, metrics.balance_difference.scale()),
                        )).size(12.0));
                    }
                }
                PositionStatus::NoPosition => {
                    ui.label(quiet("Saldo aset ini nol. Riwayat eksekusi tetap dapat dilihat.").size(12.0));
                }
                PositionStatus::Unavailable(reason) if !state.loading => {
                    ui.label(RichText::new(position_unavailable_text(reason)).color(AMBER).size(12.0));
                }
                PositionStatus::Unavailable(_) => {}
            };
        });

        ui.add_space(8.0);
        let mut side = self.history_side;
        let mut page = self.history_page;
        surface().show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Riwayat transaksi").size(19.0).strong());
                for (candidate, label) in [
                    (Some(Side::Buy), "Beli"),
                    (Some(Side::Sell), "Jual"),
                    (None, "Semua"),
                ] {
                    if ui.add(selector(label, side == candidate)).clicked() {
                        side = candidate;
                    }
                }
            });
            if let Some(from) = state.from_ms {
                ui.label(
                    quiet(format!(
                        "Rentang dimuat sejak {}",
                        wib_time(from / 1000, "%d/%m/%Y %H:%M WIB")
                    ))
                    .size(12.0),
                );
            }
            if let Some(warning) = &state.warning {
                ui.label(RichText::new(warning).color(AMBER).size(12.0));
            }
            if state.loading {
                ui.horizontal(|ui| {
                    ui.spinner();
                    let message = if state.fills.is_empty() {
                        "Memuat riwayat transaksi Indodax…"
                    } else {
                        "Memuat riwayat tambahan…"
                    };
                    ui.label(quiet(message));
                });
            }

            let matching = state
                .fills
                .iter()
                .filter(|fill| side.is_none_or(|side| fill.side == side));
            let count = matching.clone().count();
            if side != self.history_side {
                page = 0;
            }
            if count == 0 {
                if !state.loading && state.warning.is_none() {
                    let message = match side {
                        Some(Side::Buy) => "Tidak ada transaksi beli pada riwayat yang dimuat.",
                        Some(Side::Sell) => "Tidak ada transaksi jual pada riwayat yang dimuat.",
                        None => "Tidak ada transaksi pada riwayat yang dimuat.",
                    };
                    ui.label(quiet(message));
                }
                return;
            }

            let page_count = count.div_ceil(HISTORY_PAGE_SIZE);
            page = page.min(page_count - 1);
            let offset = page * HISTORY_PAGE_SIZE;
            let end = (offset + HISTORY_PAGE_SIZE).min(count);
            egui::ScrollArea::both()
                .id_salt(("account_fills", &self.selected, side.map(Side::label), page))
                .max_height(270.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new("account_fills_grid")
                        .striped(true)
                        .spacing(egui::vec2(13.0, 7.0))
                        .show(ui, |ui| {
                            for title in [
                                "Waktu (WIB)".to_owned(),
                                "Sisi".to_owned(),
                                format!("Harga ({quote})"),
                                format!("Jumlah ({base})"),
                                format!("Nilai ({quote})"),
                                "Biaya".to_owned(),
                            ] {
                                ui.label(quiet(title));
                            }
                            ui.end_row();
                            for fill in matching.skip(offset).take(HISTORY_PAGE_SIZE) {
                                account_fill_row(ui, fill);
                            }
                        });
                });
            ui.horizontal(|ui| {
                ui.label(quiet(format!("{}–{end} dari {count} transaksi", offset + 1)).size(12.0));
                if ui
                    .add_enabled(page > 0, egui::Button::new("Sebelumnya").small())
                    .clicked()
                {
                    page = page.saturating_sub(1);
                    ui.ctx().request_repaint();
                }
                if ui
                    .add_enabled(
                        page + 1 < page_count,
                        egui::Button::new("Berikutnya").small(),
                    )
                    .clicked()
                {
                    page += 1;
                    ui.ctx().request_repaint();
                }
            });
        });
        self.history_side = side;
        self.history_page = page;
    }

    fn balance_for_pair(&self, pair: &PairView) -> Option<&BalanceView> {
        self.balances
            .iter()
            .find(|balance| balance.asset.eq_ignore_ascii_case(&pair.account_asset))
            .or_else(|| {
                self.balances
                    .iter()
                    .find(|balance| balance.asset.eq_ignore_ascii_case(&pair.base))
            })
    }

    fn balance_quantity(&self, pair: &PairView) -> Option<Decimal> {
        self.balance_for_pair(pair)
            .map_or(Some(Decimal::ZERO), |balance| {
                let available = balance.available.parse::<Decimal>().ok()?;
                let hold = balance.hold.parse::<Decimal>().ok()?;
                available.checked_add(hold)
            })
    }

    fn order_list(&mut self, ui: &mut egui::Ui) {
        let active_pair = self.pair_symbol(&self.selected);
        surface().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Pesanan terbuka").size(19.0).strong());
                if !active_pair.is_empty() {
                    ui.label(RichText::new(&active_pair).color(ACCENT));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Pilih pair").clicked() {
                        self.open_tab(Tab::Markets);
                    }
                });
            });
            let message = if self.selected.is_empty() {
                Some("Pilih pair di tab Terminal untuk melihat pesanan.")
            } else if self.orders_pair != self.selected {
                Some("Memuat pesanan untuk pair ini…")
            } else if self.orders.is_empty() {
                Some(if self.orders_current {
                    "Tidak ada pesanan terbuka pada pair ini."
                } else {
                    "Daftar pesanan belum dapat dimuat. Pilih Perbarui akun untuk mencoba lagi."
                })
            } else {
                None
            };
            if let Some(message) = message {
                ui.label(quiet(message));
                return;
            }

            if !self.orders_current {
                ui.label(
                    RichText::new(
                        "Menampilkan data terakhir. Perbarui akun sebelum membatalkan pesanan.",
                    )
                    .color(AMBER),
                );
            }

            egui::ScrollArea::horizontal()
                .id_salt("orders_horizontal")
                .show(ui, |ui| {
                    egui::Grid::new("orders_grid")
                        .striped(true)
                        .spacing(egui::vec2(12.0, 8.0))
                        .show(ui, |ui| {
                            for title in ["ID", "Sisi", "Jenis", "Harga", "Jumlah"] {
                                ui.label(quiet(title));
                            }
                            ui.label("");
                            ui.end_row();
                            for order in &self.orders {
                                let (side, color) = order_side_label(&order.side);
                                ui.label(figures(&order.id, MUTED));
                                ui.label(RichText::new(side).color(color));
                                ui.label(quiet(&order.kind));
                                ui.label(figures(&order.price, TEXT));
                                ui.label(figures(&order.amount, TEXT));
                                if ui
                                    .add_enabled(
                                        self.pending.is_none() && self.orders_current,
                                        egui::Button::new("Batalkan"),
                                    )
                                    .clicked()
                                {
                                    self.review = Some(Review::Cancel {
                                        order: order.clone(),
                                        symbol: active_pair.clone(),
                                    });
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    }

    fn review_dialog(&mut self, context: &egui::Context) {
        let Some(review) = self.review.take() else {
            return;
        };
        let order_is_current = match &review {
            Review::Submit { order, .. } => self.selected == order.pair,
            Review::Cancel { order, .. } => {
                self.orders_current
                    && self
                        .orders
                        .iter()
                        .any(|listed| listed.pair == order.pair && listed.id == order.id)
            }
        };
        let mut confirmed = false;
        let mut cancelled = false;
        let modal = egui::Modal::new(egui::Id::new("confirm_real_trade")).show(context, |ui| {
            ui.set_width(360.0);
            let (action, color) = match &review {
                Review::Submit {
                    order,
                    symbol,
                    base,
                    quote,
                    total,
                } => {
                    let (side, color) = side_label(order.side);
                    ui.heading("Tinjau pesanan limit");
                    ui.label(quiet("Pesanan akan dikirim ke akun Indodax Anda."));
                    ui.add_space(5.0);
                    review_row(ui, "Pair", symbol);
                    review_row(ui, "Sisi", side);
                    review_row(ui, "Harga", &format!("{} {quote} / {base}", order.price));
                    review_row(ui, "Jumlah", &format!("{} {base}", order.amount));
                    review_row(ui, "Perkiraan total sebelum biaya", total);
                    ("Kirim pesanan", color)
                }
                Review::Cancel { order, symbol } => {
                    ui.heading("Batalkan pesanan terbuka");
                    ui.label(quiet("Permintaan pembatalan akan dikirim ke Indodax."));
                    ui.add_space(5.0);
                    review_row(ui, "Pair", symbol);
                    review_row(ui, "ID pesanan", &order.id);
                    review_row(ui, "Sisi", order_side_label(&order.side).0);
                    ("Ya, batalkan pesanan", RED)
                }
            };
            if !order_is_current {
                ui.label(
                    RichText::new("Data telah berubah. Kembali dan periksa kembali pesanan.")
                        .color(AMBER),
                );
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                confirmed = ui
                    .add_enabled(
                        self.connection == Connection::Online
                            && self.pending.is_none()
                            && order_is_current,
                        primary_button(action, color),
                    )
                    .clicked();
                cancelled = ui.button("Kembali").clicked();
            });
        });

        if confirmed {
            let (command, pending) = match review {
                Review::Submit { order, .. } => (Command::Submit(order), PendingAction::Submit),
                Review::Cancel { order, .. } => (Command::Cancel(order), PendingAction::Cancel),
            };
            if self.send(command) {
                self.pending = Some(pending);
            }
        } else if !cancelled && !modal.should_close() {
            self.review = Some(review);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.api_key.zeroize();
        self.api_secret.zeroize();
    }
}

impl eframe::App for App {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive(context);
        self.header(context);
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BACKGROUND)
                    .inner_margin(Margin::symmetric(16, 12)),
            )
            .show(context, |ui| {
                self.notice_bar(ui);
                match self.tab {
                    Tab::Markets | Tab::News => self.workspace_screen(ui),
                    Tab::Scan | Tab::Account => {
                        egui::ScrollArea::vertical()
                            .id_salt(match self.tab {
                                Tab::Scan => "scan_content",
                                _ => "account_content",
                            })
                            .auto_shrink([false, false])
                            .show(ui, |ui| match self.tab {
                                Tab::Scan => self.scanner_screen(ui),
                                Tab::Account => self.account_screen(ui),
                                Tab::Markets | Tab::News => {}
                            });
                    }
                }
            });
        self.review_dialog(context);
    }
}

fn install_theme(context: &egui::Context) {
    let mut style = (*context.style()).clone();
    style.spacing.item_spacing = egui::vec2(10.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.interact_size.y = 27.0;
    style.visuals = egui::Visuals::dark();
    style.visuals.override_text_color = Some(TEXT);
    style.visuals.panel_fill = BACKGROUND;
    style.visuals.window_fill = SURFACE;
    style.visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    style.visuals.faint_bg_color = SURFACE_ALT;
    style.visuals.extreme_bg_color = BACKGROUND;
    style.visuals.hyperlink_color = ACCENT;
    style.visuals.selection.bg_fill = ACCENT.gamma_multiply(0.24);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    style.visuals.widgets.inactive.weak_bg_fill = SURFACE_ALT;
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(36, 57, 79);
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, BORDER);
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(14.0, FontFamily::Proportional),
    );
    context.set_style(style);
}

fn surface() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::same(13))
}

fn quiet(text: impl Into<String>) -> RichText {
    RichText::new(text).color(MUTED)
}

fn figures(text: impl Into<String>, color: Color32) -> RichText {
    RichText::new(text).monospace().color(color)
}

fn primary_button(label: &str, color: Color32) -> egui::Button<'_> {
    egui::Button::new(RichText::new(label).strong().color(BACKGROUND))
        .fill(color)
        .stroke(Stroke::NONE)
}

fn symbol(pair: &PairView) -> String {
    format!("{}/{}", pair.base.to_uppercase(), pair.quote.to_uppercase())
}

fn normalize_search(input: &str) -> String {
    input
        .chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn optional_number(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), number)
}

fn number(value: f64) -> String {
    let decimal_places = match value.abs() {
        magnitude if magnitude >= 1000.0 => 2,
        magnitude if magnitude >= 1.0 => 4,
        _ => 10,
    };
    number_at(value, decimal_places)
}

fn number_at(value: f64, decimal_places: usize) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    grouped_decimal(&format!("{value:.decimal_places$}"))
}

fn decimal_number(value: Decimal) -> String {
    grouped_decimal(&value.normalize().to_string())
}

fn grouped_decimal(display: &str) -> String {
    let (integer, fraction) = display.split_once('.').unwrap_or((display, ""));
    let (sign, digits) = integer
        .strip_prefix('-')
        .map_or(("", integer), |digits| ("-", digits));
    let mut formatted = String::from(sign);
    for (index, digit) in digits.bytes().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push('.');
        }
        formatted.push(char::from(digit));
    }
    let fraction = fraction.trim_end_matches('0');
    if !fraction.is_empty() {
        formatted.push(',');
        formatted.push_str(fraction);
    }
    formatted
}

fn change_label(change: Option<f64>) -> String {
    match change.filter(|value| value.is_finite()) {
        Some(change) => {
            let prefix = if change > 0.0 { "+" } else { "" };
            format!("{prefix}{}%", number_at(change, 2))
        }
        None => "—".into(),
    }
}

fn change_color(change: Option<f64>) -> Color32 {
    match change {
        Some(change) if change > 0.0 => GREEN,
        Some(change) if change < 0.0 => RED,
        _ => MUTED,
    }
}

fn metric(ui: &mut egui::Ui, label: &str, value: String, color: Color32) {
    ui.label(quiet(label).size(12.0));
    ui.label(figures(value, color).strong().size(16.0));
}

struct BookLevel {
    quantity: Decimal,
    cells: [String; 3],
}

fn best_spread(book: &MarketView) -> Option<Decimal> {
    let (bid, ask) = book.bids.first().zip(book.asks.first())?;
    ask.0.checked_sub(bid.0)
}

fn book_levels(rows: &[(Decimal, Decimal)], quote_to_idr: Option<Decimal>) -> Vec<BookLevel> {
    rows.iter()
        .take(6)
        .map(|&(price, quantity)| {
            let total = order_book_total_idr(price, quantity, quote_to_idr)
                .map(|value| {
                    value.round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
                })
                .map_or_else(|| "—".to_owned(), decimal_number);
            BookLevel {
                quantity,
                cells: [decimal_number(price), decimal_number(quantity), total],
            }
        })
        .collect()
}

fn book_column_layout<'a>(
    ui: &egui::Ui,
    available: f32,
    headers: &[String; 3],
    levels: impl Iterator<Item = &'a BookLevel>,
) -> (f32, [f32; 3]) {
    let painter = ui.painter();
    let measure = |text: &str, font| painter.layout_no_wrap(text.to_owned(), font, TEXT).size().x;
    let mut widths = headers
        .each_ref()
        .map(|title| measure(title, egui::FontId::proportional(11.5)));
    for level in levels {
        for (width, cell) in widths.iter_mut().zip(&level.cells) {
            *width = width.max(measure(cell, egui::FontId::monospace(12.0)));
        }
    }

    let padding = 7.0;
    let gap = 13.0;
    let minimum = widths.iter().sum::<f32>() + 2.0 * (padding + gap);
    let table_width = minimum.max(available);
    let extra_per_column = (table_width - minimum) / 3.0;
    let first = padding + widths[0] + extra_per_column;
    let second = first + gap + widths[1] + extra_per_column;
    (table_width, [first, second, table_width - padding])
}

fn book_side(
    ui: &mut egui::Ui,
    title: &str,
    levels: &[BookLevel],
    color: Color32,
    maximum: Decimal,
    column_ends: [f32; 3],
    headers: &[String; 3],
) {
    ui.label(RichText::new(title).strong().color(color));
    if levels.is_empty() {
        ui.label(quiet("Antrean kosong."));
        return;
    }

    let row_width = column_ends[2] + 7.0;
    for level in levels {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(row_width, 19.0), Sense::hover());
        let width = level
            .quantity
            .checked_div(maximum)
            .and_then(|value| value.to_f32())
            .unwrap_or_default()
            .clamp(0.0, 1.0)
            * rect.width();
        if width > 0.0 {
            let bar = egui::Rect::from_min_max(
                egui::pos2(rect.right() - width, rect.top()),
                rect.right_bottom(),
            );
            ui.painter().rect_filled(bar, 3, color.gamma_multiply(0.13));
        }
        for (index, (cell, x)) in level.cells.iter().zip(column_ends).enumerate() {
            ui.painter().text(
                egui::pos2(rect.left() + x, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                cell,
                egui::FontId::monospace(12.0),
                if index == 0 { color } else { TEXT },
            );
        }
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Label,
                ui.is_enabled(),
                format!(
                    "{title}, {} {}, {} {}, {} {}",
                    headers[0],
                    level.cells[0],
                    headers[1],
                    level.cells[1],
                    headers[2],
                    level.cells[2],
                ),
            )
        });
    }
}

fn preferred_account_pair<'a>(markets: &'a [PairView], asset: &str) -> Option<&'a PairView> {
    markets
        .iter()
        .filter(|pair| {
            pair.account_asset.eq_ignore_ascii_case(asset) || pair.base.eq_ignore_ascii_case(asset)
        })
        .min_by_key(|pair| {
            let priority = if pair.quote.eq_ignore_ascii_case("IDR") {
                0
            } else if pair.quote.eq_ignore_ascii_case("USDT") {
                1
            } else {
                2
            };
            (
                !pair.account_asset.eq_ignore_ascii_case(asset),
                !pair.active,
                priority,
                pair.id.as_str(),
            )
        })
}

fn decimal_metric(value: Option<Decimal>, unit: &str, precision: Option<u32>) -> String {
    value.map_or_else(
        || "—".to_owned(),
        |value| {
            let rounded = precision.map_or(value, |digits| value.round_dp(digits));
            let display = if rounded.is_zero() { value } else { rounded };
            format!("{} {unit}", decimal_number(display))
        },
    )
}

fn signed_decimal(value: Decimal, precision: u32) -> String {
    let rounded = value.round_dp(precision);
    let prefix = if rounded > Decimal::ZERO { "+" } else { "" };
    format!("{prefix}{}", decimal_number(rounded))
}

fn position_unavailable_text(reason: PositionUnavailable) -> &'static str {
    match reason {
        PositionUnavailable::InvalidBalance => {
            "Saldo aset belum dapat dipastikan dari respons Indodax."
        }
        PositionUnavailable::IncompleteHistory => {
            "Riwayat yang dimuat belum cukup untuk menentukan modal posisi."
        }
        PositionUnavailable::OtherPairActivity => {
            "Aset ini juga berfungsi sebagai mata uang quote di pasar lain. Riwayat satu pair belum mencakup semua perubahan saldo."
        }
        PositionUnavailable::InvalidFill => {
            "Sebagian data eksekusi tidak dapat dipakai untuk menghitung modal."
        }
        PositionUnavailable::InsufficientInventory => {
            "Riwayat yang dimuat belum mencakup pembelian yang mendasari seluruh transaksi jual."
        }
        PositionUnavailable::BalanceMismatch => {
            "Jumlah hasil rekonstruksi riwayat berbeda dari saldo aset."
        }
        PositionUnavailable::UnsupportedFeeCurrency => {
            "Konversi biaya pembelian yang dibayar dalam aset lain belum tersedia."
        }
        PositionUnavailable::ArithmeticLimit => "Nilai yang diterima melampaui batas perhitungan.",
    }
}

fn account_fill_row(ui: &mut egui::Ui, fill: &TradeFill) {
    let (side, color) = side_label(fill.side);
    let receipt = format!(
        "ID transaksi {} · ID pesanan {}",
        fill.trade_id, fill.order_id
    );
    ui.label(figures(
        wib_time(fill.timestamp_ms / 1000, "%d/%m/%y %H:%M:%S"),
        MUTED,
    ))
    .on_hover_text(receipt);
    ui.label(RichText::new(side).color(color));
    ui.label(figures(decimal_number(fill.price), TEXT));
    ui.label(figures(decimal_number(fill.quantity), TEXT));

    let amount = decimal_number(fill.quote_quantity);
    if fill.quote_quantity_exact {
        ui.label(figures(amount, TEXT));
    } else {
        ui.label(figures(format!("≈ {amount}"), TEXT))
            .on_hover_text("Estimasi nilai dari harga × jumlah aset.");
    }
    match &fill.commission {
        Some(fee) if fee.amount.is_zero() => {
            ui.label(figures("0", MUTED));
        }
        Some(fee) => {
            if let Some(asset) = &fee.asset {
                ui.label(figures(
                    format!(
                        "{} {}",
                        decimal_number(fee.amount),
                        asset.to_ascii_uppercase()
                    ),
                    MUTED,
                ));
            } else {
                ui.label(figures(decimal_number(fee.amount), MUTED))
                    .on_hover_text("Aset biaya tidak dilaporkan oleh Indodax.");
            }
        }
        None => {
            ui.label(quiet("—"))
                .on_hover_text("Biaya tidak dilaporkan oleh Indodax.");
        }
    }
    ui.end_row();
}

fn api_label(version: ApiVersion) -> &'static str {
    match version {
        ApiVersion::V1 => "API lama (TAPI)",
        ApiVersion::V2 => "Trade API 2.0",
    }
}

fn side_label(side: Side) -> (&'static str, Color32) {
    match side {
        Side::Buy => ("Beli", GREEN),
        Side::Sell => ("Jual", RED),
    }
}

fn order_side_label(side: &str) -> (&str, Color32) {
    if side.eq_ignore_ascii_case("buy") {
        side_label(Side::Buy)
    } else if side.eq_ignore_ascii_case("sell") {
        side_label(Side::Sell)
    } else {
        (side, MUTED)
    }
}

fn review_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(quiet(label));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).strong());
        });
    });
}

fn credential_field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(label);
    let mut output = egui::TextEdit::singleline(value)
        .password(true)
        .desired_width(325.0)
        .show(ui);
    output.state.clear_undoer();
}

fn selector(label: &str, selected: bool) -> egui::Button<'_> {
    let text = RichText::new(label).color(if selected { ACCENT } else { MUTED });
    let button = egui::Button::new(text).stroke(Stroke::NONE);
    if selected {
        button.fill(ACCENT.gamma_multiply(0.13))
    } else {
        button.fill(Color32::TRANSPARENT)
    }
}

fn with_unit(value: Option<f64>, unit: &str) -> String {
    value.map_or_else(|| "—".into(), |value| format!("{} {unit}", number(value)))
}

fn chart_message(ui: &mut egui::Ui, message: &str, loading: bool) {
    Frame::new()
        .fill(CHART_SURFACE)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(9)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), 300.0),
                Layout::centered_and_justified(egui::Direction::TopDown),
                |ui| {
                    if loading {
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.label(quiet(message));
                        });
                    } else {
                        ui.label(quiet(message));
                    }
                },
            );
        });
}

fn candle_chart(ui: &mut egui::Ui, candles: &[CandleView], quote: &str, base: &str) {
    let (area, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 329.0), Sense::hover());
    let painter = ui.painter().with_clip_rect(area);
    painter.rect_filled(area, 9, CHART_SURFACE);
    painter.rect_stroke(
        area,
        9,
        Stroke::new(1.0_f32, BORDER),
        egui::StrokeKind::Inside,
    );

    let prices = egui::Rect::from_min_max(
        area.left_top() + egui::vec2(10.0, 32.0),
        area.right_bottom() - egui::vec2(76.0, 79.0),
    );
    let volumes = egui::Rect::from_min_max(
        egui::pos2(prices.left(), prices.bottom() + 9.0),
        egui::pos2(prices.right(), area.bottom() - 29.0),
    );
    let low = candles
        .iter()
        .map(|candle| candle.low)
        .fold(f64::INFINITY, f64::min);
    let high = candles
        .iter()
        .map(|candle| candle.high)
        .fold(f64::NEG_INFINITY, f64::max);
    let max_volume = candles
        .iter()
        .map(|candle| candle.volume)
        .fold(0.0, f64::max);
    let padding = ((high - low) * 0.055)
        .max(high.abs() * 0.000_01)
        .max(f64::MIN_POSITIVE);
    let padded_high = high + padding;
    let span = padded_high - (low - padding);
    let price_y =
        |value: f64| prices.top() + ((padded_high - value) / span) as f32 * prices.height();
    let step = prices.width() / candles.len() as f32;
    let candle_x = |index: usize| prices.left() + (index as f32 + 0.5) * step;

    let grid = Stroke::new(1.0_f32, BORDER.gamma_multiply(0.7));
    let small_font = egui::FontId::monospace(10.0);
    for row in 0..=4 {
        let fraction = row as f32 / 4.0;
        let y = prices.top() + prices.height() * fraction;
        painter.hline(prices.x_range(), y, grid);
        painter.text(
            egui::pos2(prices.right() + 7.0, y),
            egui::Align2::LEFT_CENTER,
            chart_number(padded_high - span * f64::from(fraction)),
            small_font.clone(),
            MUTED,
        );
    }

    let total_time = candles
        .last()
        .map_or(0, |last| last.time.saturating_sub(candles[0].time));
    let axis_ticks = [
        0,
        candles.len() / 3,
        (candles.len() - 1) * 2 / 3,
        candles.len() - 1,
    ];
    for (tick, index) in axis_ticks.into_iter().enumerate() {
        if tick > 0 && index <= axis_ticks[tick - 1] {
            continue;
        }
        let x = candle_x(index);
        painter.vline(x, prices.top()..=volumes.bottom(), grid);
        let time_format = if total_time > 20 * 3_600 {
            "%d/%m"
        } else {
            "%H:%M"
        };
        let time_label = wib_time(candles[index].time, time_format);
        painter.text(
            egui::pos2(x, area.bottom() - 11.0),
            if tick == 0 {
                egui::Align2::LEFT_CENTER
            } else if tick == 3 {
                egui::Align2::RIGHT_CENTER
            } else {
                egui::Align2::CENTER_CENTER
            },
            time_label,
            small_font.clone(),
            MUTED,
        );
    }
    painter.hline(volumes.x_range(), volumes.bottom(), grid);

    let half_body = (step * 0.29).clamp(0.45, 5.5);
    for (index, candle) in candles.iter().enumerate() {
        let x = candle_x(index);
        let color = if candle.close >= candle.open {
            GREEN
        } else {
            RED
        };
        let open = price_y(candle.open);
        let close = price_y(candle.close);
        let top = open.min(close);
        let bottom = open.max(close).max(top + 1.0);
        painter.vline(
            x,
            price_y(candle.high)..=price_y(candle.low),
            Stroke::new(1.0_f32, color),
        );
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x - half_body, top),
                egui::pos2(x + half_body, bottom),
            ),
            0,
            color,
        );
        if max_volume > 0.0 {
            let volume_height = (candle.volume / max_volume) as f32 * volumes.height();
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x - half_body, volumes.bottom() - volume_height),
                    egui::pos2(x + half_body, volumes.bottom()),
                ),
                0,
                color.gamma_multiply(0.47),
            );
        }
    }

    let latest = &candles[candles.len() - 1];
    let latest_y = price_y(latest.close);
    painter.hline(
        prices.x_range(),
        latest_y,
        Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.32)),
    );
    let marker = egui::Rect::from_center_size(
        egui::pos2(prices.right() + 37.5, latest_y),
        egui::vec2(67.0, 17.0),
    );
    painter.rect_filled(marker, 3, ACCENT);
    painter.text(
        marker.center(),
        egui::Align2::CENTER_CENTER,
        chart_number(latest.close),
        small_font.clone(),
        BACKGROUND,
    );
    let hover = response
        .hover_pos()
        .filter(|point| {
            prices.x_range().contains(point.x)
                && point.y >= prices.top()
                && point.y <= volumes.bottom()
        })
        .map(|point| {
            let index = (((point.x - prices.left()) / step) as usize).min(candles.len() - 1);
            (point, index)
        });
    let focused = hover.map_or(latest, |(_, index)| &candles[index]);
    painter.text(
        area.left_top() + egui::vec2(10.0, 14.0),
        egui::Align2::LEFT_CENTER,
        format!(
            "O {}    H {}    L {}    C {}",
            chart_number(focused.open),
            chart_number(focused.high),
            chart_number(focused.low),
            chart_number(focused.close),
        ),
        small_font,
        TEXT,
    );

    if let Some((point, index)) = hover {
        let cross = Stroke::new(1.0_f32, MUTED.gamma_multiply(0.6));
        painter.vline(candle_x(index), prices.top()..=volumes.bottom(), cross);
        if point.y <= prices.bottom() {
            painter.hline(prices.x_range(), point.y, cross);
        }
        response.on_hover_ui(|ui| {
            ui.label(RichText::new(wib_time(focused.time, "%d/%m/%Y  %H:%M WIB")).strong());
            egui::Grid::new("candle_hover_values").show(ui, |ui| {
                for (label, value, unit) in [
                    ("Buka", focused.open, quote),
                    ("Tertinggi", focused.high, quote),
                    ("Terendah", focused.low, quote),
                    ("Tutup", focused.close, quote),
                    ("Volume", focused.volume, base),
                ] {
                    ui.label(quiet(label));
                    ui.label(figures(format!("{} {unit}", number(value)), TEXT));
                    ui.end_row();
                }
            });
        });
    }
}

fn chart_number(value: f64) -> String {
    if value.abs() >= 1_000_000_000.0 {
        format!("{} M", number_at(value / 1_000_000_000.0, 4))
    } else if value.abs() >= 1_000_000.0 {
        format!("{} jt", number_at(value / 1_000_000.0, 4))
    } else if value.abs() >= 10_000.0 {
        format!("{} rb", number_at(value / 1_000.0, 3))
    } else {
        number(value)
    }
}

fn wib_time(timestamp: u64, format: &str) -> String {
    i64::try_from(timestamp)
        .ok()
        .and_then(|seconds| seconds.checked_add(7 * 3_600))
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
        .map_or_else(|| "—".into(), |time| time.format(format).to_string())
}

fn news_card(ui: &mut egui::Ui, story: &NewsView) {
    surface().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&story.source)
                    .color(ACCENT)
                    .strong()
                    .size(12.0),
            );
            if let Some(time) = &story.published_at {
                ui.label(quiet(time).size(12.0));
            }
        });

        let title = RichText::new(&story.title).size(17.0).strong();
        if story.url.starts_with("https://") || story.url.starts_with("http://") {
            ui.hyperlink_to(title, &story.url);
        } else {
            ui.label(title);
        }
    });
}

fn favorite_button(ui: &mut egui::Ui, marked: bool, pair: &str) -> egui::Response {
    let (_, response) = ui.allocate_exact_size(egui::vec2(29.0, 29.0), Sense::click());
    paint_favorite_control(ui, response, marked, pair, 8.0)
}

fn paint_favorite_control(
    ui: &egui::Ui,
    response: egui::Response,
    marked: bool,
    pair: &str,
    radius: f32,
) -> egui::Response {
    let action = if marked {
        format!("Hapus {pair} dari favorit")
    } else {
        format!("Tambahkan {pair} ke favorit")
    };
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            ui.is_enabled(),
            marked,
            format!("Favorit {pair}"),
        )
    });

    let painter = ui.painter();
    let center = response.rect.center();
    if response.hovered() {
        painter.circle_filled(center, 12.0, SURFACE_ALT);
    }
    if response.has_focus() {
        painter.circle_stroke(center, 11.5, Stroke::new(1.0_f32, ACCENT));
    }

    let color = if marked || response.hovered() {
        AMBER
    } else {
        MUTED
    };
    let points: Vec<_> = (0..10)
        .map(|index| {
            let angle = std::f32::consts::TAU * index as f32 / 10.0;
            let arm = if index % 2 == 0 {
                radius
            } else {
                radius * 0.46
            };
            center + egui::vec2(angle.sin(), -angle.cos()) * arm
        })
        .collect();
    if marked {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(center, color);
        for point in &points {
            mesh.colored_vertex(*point, color);
        }
        for index in 0..10 {
            mesh.add_triangle(0, index + 1, (index + 1) % 10 + 1);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    painter.add(egui::Shape::closed_line(
        points,
        Stroke::new(1.1_f32, color),
    ));
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(action)
}
