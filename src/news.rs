use chrono::DateTime;
use reqwest::blocking::Client;
use reqwest::header::ACCEPT;
use rss::{Channel, Item};
use std::collections::HashSet;
use std::io::Read;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

const MAX_RESPONSE_BYTES: u64 = 512 * 1_024;
const MAX_ITEMS_PER_FEED: usize = 120;
const MAX_HEADLINES: usize = 20;
const MAX_AGE_SECONDS: i64 = 14 * 24 * 60 * 60;

#[derive(Clone, Debug)]
pub struct NewsItem {
    pub title: String,
    pub publisher: String,
    pub url: String,
    pub published_at: Option<i64>,
    pub via_google_news: bool,
}

#[derive(Clone, Copy)]
struct Publisher {
    name: &'static str,
    domain: &'static str,
    feed: &'static str,
}

#[derive(Clone, Copy)]
enum FeedSource {
    Publisher(Publisher),
    Google(&'static [&'static str]),
}

const PUBLISHER_FEEDS: &[Publisher] = &[
    Publisher {
        name: "CoinDesk",
        domain: "coindesk.com",
        feed: "https://www.coindesk.com/arc/outboundfeeds/rss/",
    },
    Publisher {
        name: "Cointelegraph",
        domain: "cointelegraph.com",
        feed: "https://cointelegraph.com/rss",
    },
    Publisher {
        name: "Decrypt",
        domain: "decrypt.co",
        feed: "https://decrypt.co/feed",
    },
];

const INTERNATIONAL_PUBLISHERS: &[&str] = &[
    "coindesk.com",
    "cointelegraph.com",
    "decrypt.co",
    "theblock.co",
    "dlnews.com",
    "unchainedcrypto.com",
    "bitcoinmagazine.com",
    "cryptoslate.com",
    "beincrypto.com",
    "reuters.com",
    "bloomberg.com",
    "cnbc.com",
];

// Google News can translate international publisher headlines in its Indonesian
// edition and give them different redirect links from the original articles.
const INDONESIAN_PUBLISHERS: &[&str] = &[
    "cnbcindonesia.com",
    "kontan.co.id",
    "bisnis.com",
    "kompas.com",
    "detik.com",
    "bareksa.com",
    "tempo.co",
    "investor.id",
];

struct AssetQuery {
    symbol: String,
    symbol_folded: String,
    aliases: Vec<Vec<String>>,
}

impl AssetQuery {
    fn new(symbol: &str, asset_name: &str) -> Option<Self> {
        let symbol = symbol.trim().to_uppercase();
        if symbol.is_empty()
            || symbol.chars().count() > 24
            || !symbol.chars().all(char::is_alphanumeric)
        {
            return None;
        }

        let symbol_folded = symbol.to_lowercase();
        let mut aliases = Vec::new();
        let asset_name = asset_name.trim();
        let asset_name = asset_name
            .rsplit_once(" (")
            .filter(|(_, suffix)| {
                suffix
                    .strip_suffix(')')
                    .is_some_and(|ticker| ticker.eq_ignore_ascii_case(&symbol))
            })
            .map_or(asset_name, |(name, _)| name);
        if asset_name.chars().count() <= 96
            && !asset_name
                .split_once('/')
                .is_some_and(|(base, _)| base.trim().eq_ignore_ascii_case(&symbol))
        {
            let name_tokens = folded_tokens(asset_name);
            if !name_tokens.is_empty() && name_tokens != [symbol_folded.clone()] {
                aliases.push(name_tokens);
            }
        }

        for alias in well_known_aliases(&symbol) {
            let alias = folded_tokens(alias);
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        Some(Self {
            symbol,
            symbol_folded,
            aliases,
        })
    }

    fn search_url(&self, language: &str, country: &str, edition: &str) -> Url {
        let mut terms: Vec<_> = self
            .aliases
            .iter()
            .filter(|alias| alias.len() > 1 || !ambiguous_word(&alias[0]))
            .map(|alias| format!("\"{}\"", alias.join(" ")))
            .collect();
        if !ambiguous_word(&self.symbol_folded) {
            terms.push(format!("\"{}\"", self.symbol));
        } else {
            terms.push(format!("\"{} token\"", self.symbol));
            terms.push(format!("\"{} crypto\"", self.symbol));
            terms.push(format!("\"kripto {}\"", self.symbol));
        }
        let query = format!("({}) when:14d", terms.join(" OR "));
        let mut url = Url::parse("https://news.google.com/rss/search").unwrap();
        url.query_pairs_mut()
            .append_pair("q", &query)
            .append_pair("hl", language)
            .append_pair("gl", country)
            .append_pair("ceid", edition);
        url
    }

    fn matches(&self, title: &str) -> bool {
        let title_tokens: Vec<_> = tokens(title).collect();
        let folded: Vec<_> = title_tokens
            .iter()
            .map(|token| token.to_lowercase())
            .collect();
        if self.aliases.iter().any(|alias| {
            (alias.len() > 1 || !ambiguous_word(&alias[0]))
                && folded
                    .windows(alias.len())
                    .enumerate()
                    .any(|(index, phrase)| {
                        if phrase != alias {
                            return false;
                        }
                        let next = folded.get(index + alias.len()).map(String::as_str);
                        !matches!(
                            (self.symbol.as_str(), alias[0].as_str(), next),
                            ("BTC", "bitcoin", Some("cash" | "sv" | "gold" | "diamond"))
                                | ("ETH", "ethereum", Some("classic"))
                        )
                    })
        }) {
            return true;
        }

        if title.match_indices('$').any(|(index, _)| {
            tokens(&title[index + 1..]).next().is_some_and(|word| {
                title[index + 1..].starts_with(word) && word.eq_ignore_ascii_case(&self.symbol)
            })
        }) {
            return true;
        }

        for (index, token) in title_tokens.iter().enumerate() {
            if *token != self.symbol {
                continue;
            }
            if !ambiguous_word(&self.symbol_folded) {
                return true;
            }
            if matches!(self.symbol.as_str(), "AI" | "ID") {
                continue;
            }

            let following = folded.get(index + 1).map(String::as_str);
            let preceding = index
                .checked_sub(1)
                .and_then(|index| folded.get(index))
                .map(String::as_str);
            if matches!(
                following,
                Some("token" | "coin" | "memecoin" | "harga" | "price" | "prices")
            ) || matches!(
                preceding,
                Some("harga" | "token" | "koin" | "kripto" | "crypto" | "memecoin")
            ) {
                return true;
            }
        }
        false
    }
}

fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn folded_tokens(text: &str) -> Vec<String> {
    tokens(text).map(str::to_lowercase).collect()
}

fn ambiguous_word(word: &str) -> bool {
    word.chars().count() < 3
        || matches!(
            word,
            "act"
                | "ape"
                | "apt"
                | "arb"
                | "base"
                | "bat"
                | "beam"
                | "boot"
                | "cake"
                | "cat"
                | "core"
                | "doge"
                | "dogs"
                | "dot"
                | "elf"
                | "gas"
                | "glow"
                | "gold"
                | "hot"
                | "hype"
                | "inj"
                | "key"
                | "layer"
                | "leo"
                | "link"
                | "magic"
                | "mask"
                | "move"
                | "near"
                | "neo"
                | "not"
                | "one"
                | "optimism"
                | "pepe"
                | "pop"
                | "power"
                | "pump"
                | "ray"
                | "render"
                | "ripple"
                | "rose"
                | "safe"
                | "sand"
                | "sea"
                | "sol"
                | "sonic"
                | "spell"
                | "stacks"
                | "step"
                | "sun"
                | "super"
                | "ton"
                | "tron"
                | "true"
                | "wild"
                | "wormhole"
        )
}

fn well_known_aliases(symbol: &str) -> &'static [&'static str] {
    match symbol {
        "AAVE" => &["Aave"],
        "ADA" => &["Cardano"],
        "APT" => &["Aptos"],
        "ARB" => &["Arbitrum"],
        "ATOM" => &["Cosmos Hub"],
        "AVAX" => &["Avalanche"],
        "B" => &["Build on BNB"],
        "BCH" => &["Bitcoin Cash"],
        "BNB" => &["Binance Coin", "BNB Chain"],
        "BONK" => &["Bonk"],
        "BTC" => &["Bitcoin"],
        "DOGE" => &["Dogecoin"],
        "DOT" => &["Polkadot"],
        "ENA" => &["Ethena"],
        "ETH" => &["Ethereum", "Ether"],
        "ETC" => &["Ethereum Classic"],
        "G" => &["Gravity Token"],
        "H" => &["Humanity Protocol"],
        "HBAR" => &["Hedera"],
        "HYPE" => &["Hyperliquid"],
        "ICP" => &["Internet Computer"],
        "ID" => &["SPACE ID"],
        "IMX" => &["Immutable X"],
        "INJ" => &["Injective"],
        "IO" => &["io.net"],
        "LINK" => &["Chainlink"],
        "LTC" => &["Litecoin"],
        "ME" => &["Magic Eden"],
        "MOVE" => &["Movement Network"],
        "NEAR" => &["NEAR Protocol"],
        "NOT" => &["Notcoin"],
        "ONE" => &["Harmony Blockchain"],
        "OP" => &["Optimism Network", "Optimism Token", "OP Mainnet"],
        "PEPE" => &["Pepe Token", "Pepe Coin"],
        "POL" => &["Polygon Ecosystem Token"],
        "PUMP" => &["pump.fun"],
        "RENDER" | "RNDR" => &["Render Network", "Render Token"],
        "S" => &["Sonic Labs", "Sonic Blockchain"],
        "SHIB" => &["Shiba Inu"],
        "SOL" => &["Solana"],
        "STX" => &["Stacks Blockchain"],
        "T" => &["Threshold Network"],
        "TON" => &["Toncoin", "The Open Network"],
        "TRX" => &["TRON Network", "TRON Blockchain"],
        "UNI" => &["Uniswap"],
        "USDC" => &["USD Coin"],
        "USDT" => &["Tether"],
        "W" => &["Wormhole Protocol"],
        "WIF" => &["dogwifhat"],
        "WLD" => &["Worldcoin", "World Network"],
        "XAUT" => &["Tether Gold"],
        "XLM" => &["Stellar Lumens"],
        "XMR" => &["Monero"],
        "XRP" => &["XRP Ledger", "Ripple Labs"],
        "ZEC" => &["Zcash"],
        _ => &[],
    }
}

pub fn fetch_asset_news(symbol: &str, asset_name: &str) -> Result<Vec<NewsItem>, String> {
    let asset = AssetQuery::new(symbol, asset_name)
        .ok_or_else(|| "Simbol aset untuk pencarian berita tidak valid.".to_owned())?;
    let client = Client::builder()
        .user_agent(concat!("NusaIDXAPP/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(6))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::limited(3))
        .build()
        .map_err(|_| "Koneksi pembaca berita tidak dapat disiapkan.".to_owned())?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // The publisher feeds receive no asset or account information. Only the
    // public asset name/symbol is sent as a search query to Google News.
    let mut sources: Vec<_> = PUBLISHER_FEEDS
        .iter()
        .map(|&publisher| {
            (
                Url::parse(publisher.feed).unwrap(),
                FeedSource::Publisher(publisher),
            )
        })
        .collect();
    sources.push((
        asset.search_url("id", "ID", "ID:id"),
        FeedSource::Google(INDONESIAN_PUBLISHERS),
    ));
    sources.push((
        asset.search_url("en-US", "US", "US:en"),
        FeedSource::Google(INTERNATIONAL_PUBLISHERS),
    ));

    let results = thread::scope(|scope| {
        let tasks: Vec<_> = sources
            .into_iter()
            .map(|(url, source)| {
                let client = &client;
                let asset = &asset;
                scope.spawn(move || fetch_feed(client, url, source, asset, now))
            })
            .collect();
        tasks
            .into_iter()
            .filter_map(|task| task.join().ok().and_then(Result::ok))
            .collect::<Vec<_>>()
    });
    if results.is_empty() {
        return Err(
            "Sumber berita tidak dapat dihubungi atau umpan tidak terbaca. Coba muat ulang."
                .to_owned(),
        );
    }

    Ok(merge_headlines(results.into_iter().flatten().collect()))
}

fn fetch_feed(
    client: &Client,
    url: Url,
    source: FeedSource,
    asset: &AssetQuery,
    now: i64,
) -> Result<Vec<NewsItem>, ()> {
    let response = client
        .get(url)
        .header(ACCEPT, "application/rss+xml, application/xml, text/xml")
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| ())?;
    let mut body = Vec::new();
    response
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| ())?;
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(());
    }
    parse_feed(&body, source, asset, now)
}

fn parse_feed(
    body: &[u8],
    source: FeedSource,
    asset: &AssetQuery,
    now: i64,
) -> Result<Vec<NewsItem>, ()> {
    let channel = Channel::read_from(body).map_err(|_| ())?;
    Ok(channel
        .items()
        .iter()
        .take(MAX_ITEMS_PER_FEED)
        .filter_map(|item| parse_item(item, source, asset, now))
        .collect())
}

fn parse_item(item: &Item, source: FeedSource, asset: &AssetQuery, now: i64) -> Option<NewsItem> {
    let url = https_url(item.link()?)?;
    let host = url.host_str()?;
    let (publisher, via_google_news) = match source {
        FeedSource::Publisher(publisher) => {
            if !is_domain(host, publisher.domain) {
                return None;
            }
            (publisher.name.to_owned(), false)
        }
        FeedSource::Google(publishers) => {
            let source = item.source()?;
            let source_url = https_url(source.url())?;
            let publisher_domain = source_url.host_str()?;
            let domain = publishers
                .iter()
                .find(|domain| is_domain(publisher_domain, domain))?;
            let via_google_news = host == "news.google.com"
                && (url.path().starts_with("/rss/articles/")
                    || url.path().starts_with("/articles/")
                    || url.path().starts_with("/__i/rss/rd/articles/"));
            if !via_google_news && !is_domain(host, domain) {
                return None;
            }
            (clean_text(source.title()?, 80)?, via_google_news)
        }
    };

    let raw_title = item.title()?;
    let headline = if item.source().is_some() {
        [" - ", " | "]
            .iter()
            .find_map(|separator| {
                raw_title
                    .rsplit_once(separator)
                    .filter(|(_, ending)| ending.trim().eq_ignore_ascii_case(&publisher))
                    .map(|(headline, _)| headline)
            })
            .unwrap_or(raw_title)
    } else {
        raw_title
    };
    let title = clean_text(headline, 320)?;
    if !asset.matches(&title)
        || item.categories().iter().any(|category| {
            let name = category.name().to_ascii_lowercase();
            name.contains("sponsor")
                || name.contains("press release")
                || name.contains("advertorial")
        })
    {
        return None;
    }
    let normalized_title = title.to_ascii_lowercase();
    if normalized_title.starts_with("sponsored:")
        || normalized_title.starts_with("press release:")
        || normalized_title.starts_with("advertorial:")
    {
        return None;
    }

    let published_at = item.pub_date().and_then(|date| {
        DateTime::parse_from_rfc2822(date)
            .or_else(|_| DateTime::parse_from_rfc3339(date))
            .ok()
            .map(|date| date.timestamp())
    });
    if published_at.is_some_and(|date| date < now - MAX_AGE_SECONDS || date > now + 86_400) {
        return None;
    }

    Some(NewsItem {
        title,
        publisher,
        url: url.into(),
        published_at,
        via_google_news,
    })
}

fn clean_text(value: &str, max_chars: usize) -> Option<String> {
    let text = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let text: String = text
        .chars()
        .filter(|character| {
            !character.is_control()
                && !matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .take(max_chars)
        .collect();
    (!text.is_empty()).then_some(text)
}

fn https_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw.trim()).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then_some(url)
}

fn is_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn merge_headlines(mut candidates: Vec<NewsItem>) -> Vec<NewsItem> {
    // Keep a publisher's canonical link when its headline also appears in Google News.
    candidates.sort_by(|left, right| {
        left.via_google_news
            .cmp(&right.via_google_news)
            .then_with(|| right.published_at.cmp(&left.published_at))
    });
    let mut titles = HashSet::new();
    let mut links = HashSet::new();
    candidates.retain(|item| {
        let title = folded_tokens(&item.title).join(" ");
        let Ok(url) = Url::parse(&item.url) else {
            return false;
        };
        let link = format!(
            "{}{}",
            url.host_str()
                .unwrap_or_default()
                .trim_start_matches("www."),
            url.path().trim_end_matches('/')
        );
        if titles.contains(&title) || links.contains(&link) {
            return false;
        }
        titles.insert(title);
        links.insert(link);
        true
    });
    candidates.sort_by(|left, right| {
        right
            .published_at
            .cmp(&left.published_at)
            .then_with(|| left.title.cmp(&right.title))
    });
    candidates.truncate(MAX_HEADLINES);
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_795_776_000; // 27 Nov 2026 10:40 UTC.

    #[test]
    fn filters_ambiguous_symbols_and_matches_unicode_titles() {
        let btc = AssetQuery::new("btc", "BTC/IDR").unwrap();
        assert!(btc.matches("Bitcoin melemah — pasar kripto bergerak"));
        assert!(btc.matches("Rally BTC/IDR menguat"));
        assert!(!btc.matches("WBTC tetap berfluktuasi"));
        assert!(!btc.matches("Bitcoin Cash expands its network"));
        assert!(btc.matches("Bitcoin Cash volume trails Bitcoin"));
        let ai = AssetQuery::new("AI", "Sleepless AI").unwrap();
        assert!(!ai.matches("Crypto AI token outlook"));
        assert!(ai.matches("Sleepless AI extends its ecosystem"));
        assert!(!ai.matches("Sleepless analyst watches Bitcoin"));
        let near = AssetQuery::new("NEAR", "Near").unwrap();
        assert!(!near.matches("Wall Street trades NEAR record high"));
        assert!(near.matches("NEAR Protocol débute son nouvel écosystème"));
        assert!(near.matches("Arus masuk ke $NEAR meningkat"));
        assert!(!near.matches("Arus masuk ke $NEARER meningkat"));
        assert!(!near.matches("Ada $10 dan NEAR tanpa konteks"));
        let op = AssetQuery::new("OP", "Optimism").unwrap();
        assert!(!op.matches("OP-ED: Why the crypto bill matters"));
        assert!(op.matches("Harga token OP naik 15%"));
        let link = AssetQuery::new("LINK", "Chainlink").unwrap();
        assert!(link.matches("Chainlink pecahkan rekor"));
        assert!(!link.matches("BREAKING: LINK TO EXCLUSIVE MARKET DATA"));
        let custom = AssetQuery::new("CAFE", "Café Token").unwrap();
        assert!(custom.matches("CAFÉ Token memperbarui dompet"));
        assert!(!custom.matches("Dunia CAFe semakin populer"));
    }

    #[test]
    fn parses_attribution_filters_domains_and_prefers_direct_link() {
        let direct = br#"<rss version="2.0"><channel><title>CoinDesk</title><link>https://www.coindesk.com/</link><description>News</description>
<item><title><![CDATA[Bitcoin & Ethereum update]]></title><link>https://www.coindesk.com/news/a</link><pubDate>Fri, 27 Nov 2026 09:00:00 +0000</pubDate></item>
<item><title>Bitcoin sponsored content</title><link>https://www.coindesk.com/news/ad</link><category>Sponsored Content</category><pubDate>Fri, 27 Nov 2026 10:00:00 +0000</pubDate></item>
<item><title>Bitcoin archive</title><link>https://www.coindesk.com/news/stale</link><pubDate>Thu, 05 Nov 2026 09:00:00 +0000</pubDate></item>
<item><title>Bitcoin ad link</title><link>https://coindesk.com.bad.example/unsafe</link></item></channel></rss>"#;
        let google = br#"<rss version="2.0"><channel><title>Google News</title><link>https://news.google.com/</link><description>News</description>
<item><title>Bitcoin &amp; Ethereum update - CoinDesk</title><link>https://news.google.com/rss/articles/a?oc=5</link><source url="https://www.coindesk.com">CoinDesk</source><pubDate>Fri, 27 Nov 2026 09:05:00 GMT</pubDate></item>
<item><title>New Bitcoin headlines - Cointelegraph</title><link>https://news.google.com/rss/articles/b</link><source url="https://cointelegraph.com">Cointelegraph</source><pubDate>Fri, 27 Nov 2026 09:45:00 GMT</pubDate></item>
<item><title>Bitcoin spam - CoinDesk</title><link>https://news.google.com/rss/articles/c</link><source url="https://spam-coindesk.com">CoinDesk</source></item>
<item><title>Bitcoin phishing - CoinDesk</title><link>javascript:alert(1)</link><source url="https://coindesk.com">CoinDesk</source></item>
</channel></rss>"#;
        let asset = AssetQuery::new("BTC", "").unwrap();
        let international = FeedSource::Google(INTERNATIONAL_PUBLISHERS);
        let mut news = parse_feed(
            direct,
            FeedSource::Publisher(PUBLISHER_FEEDS[0]),
            &asset,
            NOW,
        )
        .unwrap();
        assert_eq!(news.len(), 1);
        news.extend(parse_feed(google, international, &asset, NOW).unwrap());
        let news = merge_headlines(news);
        assert_eq!(news.len(), 2);
        assert_eq!(news[0].title, "New Bitcoin headlines");
        assert_eq!(news[0].publisher, "Cointelegraph");
        assert!(news[0].via_google_news);
        assert_eq!(news[1].title, "Bitcoin & Ethereum update");
        assert_eq!(news[1].url, "https://www.coindesk.com/news/a");
        assert!(!news[1].via_google_news);
        assert!(parse_feed(b"<html>unexpected", international, &asset, NOW).is_err());
    }

    #[test]
    fn google_editions_keep_domestic_and_international_publishers_separate() {
        let indonesian = br#"<rss version="2.0"><channel><title>Google News ID</title><link>https://news.google.com/</link><description>News</description>
<item><title>Para Raksasa Treasury Bitcoin Turun - Decrypt</title><link>https://news.google.com/rss/articles/translated-a</link><source url="https://decrypt.co/id">Decrypt</source></item>
<item><title>Sebuah death cross untuk Bitcoin - CoinDesk</title><link>https://news.google.com/rss/articles/translated-b</link><source url="https://www.coindesk.com/id">CoinDesk</source></item>
<item><title>Volume Bitcoin Naik di Pasar Indonesia - Kontan</title><link>https://news.google.com/rss/articles/domestic</link><source url="https://investasi.kontan.co.id">Kontan</source></item>
</channel></rss>"#;
        let international = br#"<rss version="2.0"><channel><title>Google News US</title><link>https://news.google.com/</link><description>News</description>
<item><title>Bitcoin Treasury Giants Fall - Decrypt</title><link>https://news.google.com/rss/articles/english</link><source url="https://decrypt.co">Decrypt</source></item>
<item><title>Indonesia Bitcoin Volume Rises - Kontan</title><link>https://news.google.com/rss/articles/translated-domestic</link><source url="https://investasi.kontan.co.id">Kontan</source></item>
</channel></rss>"#;
        let bitcoin = AssetQuery::new("BTC", "Bitcoin").unwrap();
        let domestic = parse_feed(
            indonesian,
            FeedSource::Google(INDONESIAN_PUBLISHERS),
            &bitcoin,
            NOW,
        )
        .unwrap();
        assert_eq!(domestic.len(), 1);
        assert_eq!(domestic[0].title, "Volume Bitcoin Naik di Pasar Indonesia");
        let global = parse_feed(
            international,
            FeedSource::Google(INTERNATIONAL_PUBLISHERS),
            &bitcoin,
            NOW,
        )
        .unwrap();
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].title, "Bitcoin Treasury Giants Fall");
    }

    #[test]
    fn search_uses_clean_public_names_and_local_editions() {
        let asset = AssetQuery::new("LINK", "Chainlink (LINK)").unwrap();
        let url = asset.search_url("id", "ID", "ID:id");
        let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(url.host_str(), Some("news.google.com"));
        assert_eq!(query["ceid"], "ID:id");
        assert!(query["q"].contains("\"chainlink\""));
        assert!(query["q"].contains("when:14d"));
        assert!(AssetQuery::new("BTC/IDR", "Bitcoin").is_none());
    }

    #[test]
    #[ignore = "requires live public RSS feeds"]
    fn public_news_smoke() {
        let news = fetch_asset_news("BTC", "Bitcoin").unwrap();
        let bitcoin = AssetQuery::new("BTC", "Bitcoin").unwrap();
        assert!(!news.is_empty());
        assert!(news.len() <= MAX_HEADLINES);
        assert!(news.iter().all(|item| {
            bitcoin.matches(&item.title)
                && !item.publisher.is_empty()
                && https_url(&item.url).is_some()
        }));
        assert!(
            news.windows(2)
                .all(|window| window[0].published_at >= window[1].published_at)
        );
        eprintln!("{} headline(s) from live public feeds", news.len());
    }
}
