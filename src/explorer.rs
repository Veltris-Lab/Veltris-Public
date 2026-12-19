//! explorer: local HTML block explorer served directly by the node.
//!
//! Plain HTML/CSS rendered server-side from the live in-memory chain and
//! mempool - no JavaScript framework, no API round trips. Local-dev only:
//! binds 127.0.0.1, no auth. Pages:
//!
//!   /                    homepage: coin stats + latest 10 blocks
//!   /blocks              every block, newest first
//!   /block/<height>      full block details and its transactions
//!   /address/<address>   balances + confirmed and pending history
//!   /tx/<txid>           transaction details and confirmation state
//!   /peers               known peers with misbehavior score + ban status
//!   /wallet              the node wallet: balances + a send form
//!   POST /wallet/send    form target; signs and submits with the node's
//!                        wallet (local-dev only - it spends node funds)

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::thread;

use crate::chain::Chain;
use crate::mempool::Mempool;
use crate::network::{PROTOCOL_VERSION, PowAlgorithm};
use crate::p2p::PeerBook;
use crate::types::{Block, Tx, format_vltr, format_vltr_signed};
use crate::wallet::Wallet;
use crate::{COIN_NAME, MAX_SUPPLY_STARDUST, TICKER};

/// Start the explorer on `127.0.0.1:port` (0 lets the OS pick). Pages are
/// served on a background thread for the life of the process. Returns the
/// bound address.
pub fn start_explorer_server(
    port: u16,
    chain: Arc<Mutex<Chain>>,
    mempool: Arc<Mutex<Mempool>>,
    peers: Arc<Mutex<PeerBook>>,
    wallet: Arc<Wallet>,
) -> io::Result<SocketAddr> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|err| io::Error::new(io::ErrorKind::AddrInUse, err.to_string()))?;
    let addr = server
        .server_addr()
        .to_ip()
        .expect("tcp listener always has an ip address");

    thread::spawn(move || {
        for mut request in server.incoming_requests() {
            let body = crate::rpc::read_body_capped(request.as_reader());
            let method = request.method().as_str().to_string();
            let url = request.url().to_string();
            let (status, html) = render(&method, &url, &body, &chain, &mempool, &peers, &wallet);
            let response = tiny_http::Response::from_string(html)
                .with_status_code(status)
                .with_header(
                    tiny_http::Header::from_bytes(
                        &b"Content-Type"[..],
                        &b"text/html; charset=utf-8"[..],
                    )
                    .expect("static header is valid"),
                );
            let _ = request.respond(response);
        }
    });
    Ok(addr)
}

/// Render one page. Pure with respect to HTTP: takes method/path/body,
/// returns (status code, HTML) - so pages are testable without sockets.
/// Lock order is always chain, then mempool, then peers.
pub fn render(
    method: &str,
    url: &str,
    body: &str,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
    wallet: &Wallet,
) -> (u16, String) {
    let path = url.split('?').next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    match (method, segments.as_slice()) {
        ("GET", []) => home_page(chain, mempool, peers),
        ("GET", ["blocks"]) => blocks_page(chain),
        ("GET", ["block", height]) => block_page(height, chain),
        ("GET", ["address", address]) => address_page(address, chain, mempool),
        ("GET", ["tx", txid]) => tx_page(txid, chain, mempool),
        ("GET", ["mempool"]) => mempool_page(mempool),
        ("GET", ["peers"]) => peers_page(peers),
        ("GET", ["wallet"]) => wallet_page(chain, mempool, wallet),
        ("POST", ["wallet", "send"]) => wallet_send_submit(body, chain, mempool, peers, wallet),
        ("GET", _) | ("POST", _) => (
            404,
            page(
                "Not found",
                "<h1 class=\"error\">page not found</h1>".into(),
            ),
        ),
        _ => (
            405,
            page(
                "Error",
                "<h1 class=\"error\">method not allowed</h1>".into(),
            ),
        ),
    }
}

// ---- pages ----

fn home_page(
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
) -> (u16, String) {
    let chain = chain.lock().unwrap();
    let pending = mempool.lock().unwrap().pending_count();
    let peer_count = peers.lock().unwrap().len();
    let network = chain.network().name();
    // Proof-of-work summary: for VeltrisHash, spell out the reduced/devnet
    // parameters (scratchpad + iterations) on the homepage.
    let pow_summary = match chain.network().pow_algorithm() {
        PowAlgorithm::Sha256 => "sha256".to_string(),
        PowAlgorithm::Veltrishash {
            scratchpad_bytes,
            iterations,
            ..
        } => format!(
            "veltrishash ({} KiB, {} iters)",
            scratchpad_bytes / 1024,
            iterations
        ),
    };
    let target_block_time = chain.network().target_block_time_secs();
    let blocks = chain.blocks();
    let header_count = blocks.len();
    let tip = chain.tip();

    // Average block interval over the whole chain (genesis to tip).
    let avg_interval = if tip.height > 0 {
        let span = tip.timestamp.saturating_sub(blocks[0].timestamp);
        format!("{}s", span / tip.height)
    } else {
        "-".to_string()
    };

    let stats = format!(
        r#"<div class="stats">
<div class="stat"><div class="label">Network</div><div class="value">{network}</div></div>
<div class="stat"><div class="label">PoW</div><div class="value">{pow_summary}</div></div>
<div class="stat"><div class="label">Target block time</div><div class="value">{target_block_time}s</div></div>
<div class="stat"><div class="label">Height</div><div class="value">{height}</div></div>
<div class="stat"><div class="label">Chain size</div><div class="value">{header_count} blocks</div></div>
<div class="stat"><div class="label">Headers</div><div class="value">{header_count}</div></div>
<div class="stat"><div class="label">Avg block interval</div><div class="value">{avg_interval}</div></div>
<div class="stat"><div class="label">Difficulty</div><div class="value">{difficulty}</div></div>
<div class="stat"><div class="label">Circulating supply</div><div class="value">{supply} {TICKER}</div></div>
<div class="stat"><div class="label">Max supply</div><div class="value">{max} {TICKER}</div></div>
<div class="stat"><div class="label">Pending txs</div><div class="value">{pending}</div></div>
<div class="stat"><div class="label">Peers</div><div class="value">{peer_count}</div></div>
</div>"#,
        height = tip.height,
        difficulty = tip.difficulty,
        supply = vltr_grouped(chain.total_supply()),
        max = vltr_grouped(MAX_SUPPLY_STARDUST),
    );

    // Node/operational status: software identity, protocol, live tip, chain
    // work, uptime, peer + mempool counts, and readiness. Uptime and readiness
    // come from the shared RPC clock/flag so the explorer and `/health` agree.
    let ready = crate::rpc::is_ready();
    let (ready_class, ready_label) = if ready {
        ("confirmed", "ready")
    } else {
        ("pending", "starting")
    };
    let node_status = format!(
        r#"<div class="stats">
<div class="stat"><div class="label">Software</div><div class="value">{name} {version}</div></div>
<div class="stat"><div class="label">Build</div><div class="value mono">{commit}</div></div>
<div class="stat"><div class="label">Protocol version</div><div class="value">{protocol}</div></div>
<div class="stat"><div class="label">Network</div><div class="value">{network}</div></div>
<div class="stat"><div class="label">Tip</div><div class="value">#{height} <span class="mono">{tip_hash}</span></div></div>
<div class="stat"><div class="label">Chain work</div><div class="value">{work}</div></div>
<div class="stat"><div class="label">Uptime</div><div class="value">{uptime}</div></div>
<div class="stat"><div class="label">Peers</div><div class="value">{peer_count}</div></div>
<div class="stat"><div class="label">Mempool</div><div class="value">{pending}</div></div>
<div class="stat"><div class="label">Readiness</div><div class="value"><span class="badge {ready_class}">{ready_label}</span></div></div>
</div>"#,
        name = COIN_NAME,
        version = env!("CARGO_PKG_VERSION"),
        commit = env!("VELTRIS_GIT_COMMIT"),
        protocol = PROTOCOL_VERSION,
        height = tip.height,
        tip_hash = short(&tip.hash),
        work = chain.total_work(),
        uptime = format_uptime(crate::rpc::uptime_secs()),
    );

    let latest = block_table(chain.blocks().iter().rev().take(10));
    let body = format!(
        "<h1>Veltris ({TICKER}) explorer</h1>\
         <h2>Node status</h2>{node_status}\
         <h2>Chain</h2>{stats}\
         <h2>Latest blocks</h2>{latest}\
         <p><a href=\"/blocks\">all blocks &rarr;</a></p>"
    );
    (200, page("Home", body))
}

/// Human-readable uptime: seconds, minutes, hours, or days as appropriate.
fn format_uptime(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86_400,
        (secs / 3_600) % 24,
        (secs / 60) % 60,
        secs % 60,
    );
    if d > 0 {
        format!("{d}d {h:02}h {m:02}m")
    } else if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

fn blocks_page(chain: &Mutex<Chain>) -> (u16, String) {
    let chain = chain.lock().unwrap();
    let table = block_table(chain.blocks().iter().rev());
    let body = format!(
        "<h1>Blocks</h1><p>{} block(s), newest first.</p>{table}",
        chain.blocks().len()
    );
    (200, page("Blocks", body))
}

fn block_page(height: &str, chain: &Mutex<Chain>) -> (u16, String) {
    let Ok(height) = height.parse::<u64>() else {
        return (
            400,
            page(
                "Error",
                "<h1 class=\"error\">height must be a number</h1>".into(),
            ),
        );
    };
    let chain = chain.lock().unwrap();
    let Some(block) = chain.blocks().get(height as usize) else {
        return (
            404,
            page(
                "Not found",
                "<h1 class=\"error\">block not found</h1>".into(),
            ),
        );
    };

    let details = format!(
        r#"<table>
<tr><th>Height</th><td>{height}</td></tr>
<tr><th>Hash</th><td class="mono">{hash}</td></tr>
<tr><th>Previous</th><td class="mono">{prev}</td></tr>
<tr><th>Timestamp</th><td>{time} ({ts})</td></tr>
<tr><th>Difficulty</th><td>{difficulty}</td></tr>
<tr><th>Nonce</th><td>{nonce}</td></tr>
<tr><th>Transactions</th><td>{count}</td></tr>
</table>"#,
        height = block.height,
        hash = escape_html(&block.hash),
        prev = prev_hash_html(block),
        time = format_utc(block.timestamp),
        ts = block.timestamp,
        difficulty = block.difficulty,
        nonce = block.nonce,
        count = block.txs.len(),
    );

    let txs = if block.txs.is_empty() {
        "<p>No transactions (genesis carries no premine).</p>".to_string()
    } else {
        tx_table(block.txs.iter())
    };
    let body = format!("<h1>Block {height}</h1>{details}<h2>Transactions</h2>{txs}");
    (200, page(&format!("Block {height}"), body))
}

fn address_page(address: &str, chain: &Mutex<Chain>, mempool: &Mutex<Mempool>) -> (u16, String) {
    let chain = chain.lock().unwrap();
    let pool = mempool.lock().unwrap();
    let safe = escape_html(address);

    // All balances and history come from the O(1) chain index, no scan.
    let confirmed = chain.balance(address);
    let pending = pool.pending_balance(address);
    let projected = i128::from(confirmed) + pending;
    let fmt_height = |h: Option<u64>| h.map(|h| h.to_string()).unwrap_or_else(|| "-".to_string());
    let balances = format!(
        r#"<div class="stats">
<div class="stat"><div class="label">Confirmed</div><div class="value">{} {TICKER}</div></div>
<div class="stat"><div class="label">Pending</div><div class="value">{} {TICKER}</div></div>
<div class="stat"><div class="label">Projected</div><div class="value">{} {TICKER}</div></div>
<div class="stat"><div class="label">First seen</div><div class="value">{}</div></div>
<div class="stat"><div class="label">Last activity</div><div class="value">{}</div></div>
</div>"#,
        format_vltr(confirmed),
        format_vltr_signed(pending),
        format_vltr_signed(projected),
        fmt_height(chain.first_seen(address)),
        fmt_height(chain.last_activity(address)),
    );

    // Confirmed history from the address index, newest first. Each (height,
    // txid) resolves to its block in O(1) to render amount and direction.
    let mut rows = String::new();
    for (height, txid) in chain.address_history(address).into_iter().rev() {
        if let Some(block) = chain.blocks().get(height as usize) {
            if let Some(tx) = block.txs.iter().find(|t| t.id() == txid) {
                rows.push_str(&history_row(
                    tx,
                    address,
                    &format!("<a href=\"/block/{height}\">{height}</a>"),
                ));
            }
        }
    }
    // Pending history from the mempool.
    for tx in pool.pending_txs() {
        if tx.from == address || tx.to == address {
            rows.push_str(&history_row(
                tx,
                address,
                "<span class=\"badge pending\">pending</span>",
            ));
        }
    }

    let history = if rows.is_empty() {
        "<p>No transactions for this address.</p>".to_string()
    } else {
        format!(
            "<table><tr><th>Tx</th><th>Direction</th><th>Amount</th>\
             <th>Fee</th><th>Block</th></tr>{rows}</table>"
        )
    };

    let body = format!(
        "<h1>Address</h1><p class=\"mono\">{safe}</p>{balances}\
         <h2>Transaction history</h2>{history}"
    );
    (200, page("Address", body))
}

fn mempool_page(mempool: &Mutex<Mempool>) -> (u16, String) {
    let pool = mempool.lock().unwrap();
    let policy = pool.policy();
    let txs = pool.pending_txs();

    // Anti-spam policy the node enforces on admission and relay.
    let fmt_cap = |n: usize| {
        if n == usize::MAX {
            "unlimited".to_string()
        } else {
            n.to_string()
        }
    };
    let policy_html = format!(
        r#"<div class="stats">
<div class="stat"><div class="label">Pending</div><div class="value">{count} / {max}</div></div>
<div class="stat"><div class="label">Max per address</div><div class="value">{per}</div></div>
<div class="stat"><div class="label">Min relay fee</div><div class="value">{fee} {TICKER}</div></div>
</div>"#,
        count = txs.len(),
        max = fmt_cap(policy.max_pending),
        per = fmt_cap(policy.max_per_address),
        fee = format_vltr(policy.min_relay_fee),
    );

    let list = if txs.is_empty() {
        "<p>No pending transactions.</p>".to_string()
    } else {
        format!(
            "<p>{} pending transaction(s), waiting to be mined.</p>{}",
            txs.len(),
            tx_table(txs.into_iter())
        )
    };
    (
        200,
        page("Mempool", format!("<h1>Mempool</h1>{policy_html}{list}")),
    )
}

fn peers_page(peers: &Mutex<PeerBook>) -> (u16, String) {
    let statuses = peers.lock().unwrap().statuses();
    let body = if statuses.is_empty() {
        "<h1>Peers</h1><p>No known peers.</p>".to_string()
    } else {
        let mut rows = String::new();
        for s in &statuses {
            let (badge, until) = match s.banned_until {
                Some(u) => (
                    "<span class=\"badge banned\">banned</span>".to_string(),
                    format_utc(u),
                ),
                None => (
                    "<span class=\"badge confirmed\">ok</span>".to_string(),
                    "-".to_string(),
                ),
            };
            rows.push_str(&format!(
                "<tr><td class=\"mono\">{addr}</td><td>{score}</td>\
                 <td>{badge}</td><td>{until}</td></tr>",
                addr = escape_html(&s.address),
                score = s.score,
            ));
        }
        format!(
            "<h1>Peers</h1><p>{} known peer(s).</p>\
             <table><tr><th>Address</th><th>Score</th><th>Status</th>\
             <th>Banned until (UTC)</th></tr>{rows}</table>",
            statuses.len()
        )
    };
    (200, page("Peers", body))
}

fn tx_page(txid: &str, chain: &Mutex<Chain>, mempool: &Mutex<Mempool>) -> (u16, String) {
    let chain = chain.lock().unwrap();
    for block in chain.blocks() {
        for tx in &block.txs {
            if tx.id() == txid {
                // Confirmed transactions have a Merkle proof (SPV).
                let status = format!(
                    "<span class=\"badge confirmed\">confirmed</span> \
                     in block <a href=\"/block/{0}\">{0}</a></p>\
                     <p>Merkle proof: <span class=\"badge confirmed\">available</span> \
                     via <code>GET /tx_proof/{1}</code>",
                    block.height,
                    escape_html(txid)
                );
                return (200, page("Transaction", tx_detail(tx, &status)));
            }
        }
    }
    let pool = mempool.lock().unwrap();
    if let Some(tx) = pool.get(txid) {
        let status = "<span class=\"badge pending\">pending</span> in mempool</p>\
             <p>Merkle proof: <span class=\"badge pending\">not yet</span> \
             (available once confirmed)"
            .to_string();
        return (200, page("Transaction", tx_detail(tx, &status)));
    }
    (
        404,
        page(
            "Not found",
            "<h1 class=\"error\">transaction not found</h1>".into(),
        ),
    )
}

fn wallet_page(chain: &Mutex<Chain>, mempool: &Mutex<Mempool>, wallet: &Wallet) -> (u16, String) {
    let chain = chain.lock().unwrap();
    let pool = mempool.lock().unwrap();
    let address = wallet.address();
    let confirmed = chain.balance(&address);
    let pending = pool.pending_balance(&address);
    let projected = i128::from(confirmed) + pending;

    let body = format!(
        r#"<h1>Node wallet</h1>
<p class="mono"><a href="/address/{address}">{address}</a></p>
<div class="stats">
<div class="stat"><div class="label">Confirmed</div><div class="value">{confirmed} {TICKER}</div></div>
<div class="stat"><div class="label">Pending</div><div class="value">{pending} {TICKER}</div></div>
<div class="stat"><div class="label">Projected</div><div class="value">{projected} {TICKER}</div></div>
</div>
<h2>Send {TICKER}</h2>
<form class="send" method="post" action="/wallet/send">
<label>To address<br><input type="text" name="to" required placeholder="recipient address (64 hex chars)"></label>
<label>Amount (VLTR)<br><input type="text" name="amount_vltr" required placeholder="1.25"></label>
<label>Fee (VLTR)<br><input type="text" name="fee_vltr" value="0" required></label>
<label class="check"><input type="checkbox" name="relay" value="on"> relay to known peers</label>
<button type="submit">Send</button>
</form>
<p>Local-dev only: this form spends the node's funds without authentication.</p>"#,
        confirmed = format_vltr(confirmed),
        pending = format_vltr_signed(pending),
        projected = format_vltr_signed(projected),
    );
    (200, page("Wallet", body))
}

/// Handle the wallet form post (application/x-www-form-urlencoded).
fn wallet_send_submit(
    body: &str,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
    wallet: &Wallet,
) -> (u16, String) {
    let fields = form_decode(body);
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .unwrap_or("")
    };
    let relay = field("relay") == "on";

    match crate::rpc::wallet_send(
        field("to"),
        field("amount_vltr"),
        field("fee_vltr"),
        relay,
        chain,
        mempool,
        peers,
        wallet,
    ) {
        Ok((txid, relayed_to, announced_to)) => {
            let join = |peers: &[String]| {
                peers
                    .iter()
                    .map(|p| escape_html(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let relayed = if relayed_to.is_empty() {
                String::new()
            } else {
                format!("<p>relayed to: {}</p>", join(&relayed_to))
            };
            // Always report whether the tx was announced by inventory gossip.
            let announced = if announced_to.is_empty() {
                "<p>tx inventory: not announced</p>".to_string()
            } else {
                format!("<p>tx inventory announced to: {}</p>", join(&announced_to))
            };
            let body = format!(
                r#"<h1>Transaction sent</h1>
<p><span class="badge pending">pending</span> in the mempool, waiting to be mined.</p>
<p class="mono"><a href="/tx/{txid}">{txid}</a></p>
{relayed}
{announced}
<p><a href="/wallet">&larr; back to wallet</a></p>"#
            );
            (200, page("Sent", body))
        }
        Err(message) => {
            let body = format!(
                r#"<h1 class="error">Send failed</h1>
<p>{}</p>
<p><a href="/wallet">&larr; back to wallet</a></p>"#,
                escape_html(&message)
            );
            (400, page("Send failed", body))
        }
    }
}

// ---- rendering helpers ----

/// Decode an application/x-www-form-urlencoded body into (name, value)
/// pairs: '+' means space, %XX is a percent-encoded byte.
fn form_decode(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Escape text destined for HTML (path parameters are user-controlled).
fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// First 16 hex chars of a hash, as a visual shorthand.
fn short(hash: &str) -> String {
    let head: String = hash.chars().take(16).collect();
    format!("{}&hellip;", escape_html(&head))
}

/// Format whole VLTR with thousands separators (e.g. "40,000,000").
fn vltr_grouped(stardust: u64) -> String {
    let text = format_vltr(stardust);
    let (whole, frac) = match text.split_once('.') {
        Some((w, f)) => (w.to_string(), Some(f.to_string())),
        None => (text, None),
    };
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    match frac {
        Some(f) => format!("{grouped}.{f}"),
        None => grouped,
    }
}

/// Unix seconds to "YYYY-MM-DD HH:MM:SS UTC" (Howard Hinnant's
/// civil-from-days algorithm; no chrono dependency).
fn format_utc(ts: u64) -> String {
    let days = (ts / 86_400) as i64;
    let secs = ts % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        secs / 3_600,
        (secs / 60) % 60,
        secs % 60
    )
}

/// Rows of blocks (used by the homepage and /blocks).
fn block_table<'a>(blocks: impl Iterator<Item = &'a Block>) -> String {
    let mut rows = String::new();
    for block in blocks {
        rows.push_str(&format!(
            "<tr><td><a href=\"/block/{h}\">{h}</a></td>\
             <td class=\"mono\"><a href=\"/block/{h}\" title=\"{hash}\">{short}</a></td>\
             <td>{d}</td><td>{n}</td><td>{t}</td></tr>",
            h = block.height,
            hash = escape_html(&block.hash),
            short = short(&block.hash),
            d = block.difficulty,
            n = block.txs.len(),
            t = format_utc(block.timestamp),
        ));
    }
    format!(
        "<table><tr><th>Height</th><th>Hash</th><th>Difficulty</th>\
         <th>Txs</th><th>Time (UTC)</th></tr>{rows}</table>"
    )
}

/// Rows of transactions inside a block.
fn tx_table<'a>(txs: impl Iterator<Item = &'a Tx>) -> String {
    let mut rows = String::new();
    for tx in txs {
        rows.push_str(&format!(
            "<tr><td class=\"mono\"><a href=\"/tx/{id}\">{short_id}</a></td>\
             <td class=\"mono\">{from}</td><td class=\"mono\">{to}</td>\
             <td>{amount} {TICKER}</td><td>{fee} {TICKER}</td></tr>",
            id = tx.id(),
            short_id = short(&tx.id()),
            from = party_html(&tx.from, tx.is_coinbase()),
            to = party_html(&tx.to, false),
            amount = format_vltr(tx.amount),
            fee = format_vltr(tx.fee),
        ));
    }
    format!(
        "<table><tr><th>Tx</th><th>From</th><th>To</th>\
         <th>Amount</th><th>Fee</th></tr>{rows}</table>"
    )
}

/// One row of an address's history.
fn history_row(tx: &Tx, address: &str, block_cell: &str) -> String {
    let direction = if tx.is_coinbase() {
        "reward"
    } else if tx.from == address && tx.to == address {
        "self"
    } else if tx.from == address {
        "out"
    } else {
        "in"
    };
    format!(
        "<tr><td class=\"mono\"><a href=\"/tx/{id}\">{short_id}</a></td>\
         <td>{direction}</td><td>{amount} {TICKER}</td>\
         <td>{fee} {TICKER}</td><td>{block_cell}</td></tr>",
        id = tx.id(),
        short_id = short(&tx.id()),
        amount = format_vltr(tx.amount),
        fee = format_vltr(tx.fee),
    )
}

/// A from/to cell: coinbase label or a link to the address page.
fn party_html(address: &str, is_coinbase_from: bool) -> String {
    if is_coinbase_from {
        "<span class=\"badge confirmed\">coinbase</span>".to_string()
    } else {
        format!(
            "<a href=\"/address/{0}\" title=\"{0}\">{1}</a>",
            escape_html(address),
            short(address)
        )
    }
}

fn prev_hash_html(block: &Block) -> String {
    if block.height == 0 {
        escape_html(&block.prev_hash)
    } else {
        format!(
            "<a href=\"/block/{}\">{}</a>",
            block.height - 1,
            escape_html(&block.prev_hash)
        )
    }
}

/// Full details of one transaction.
fn tx_detail(tx: &Tx, status_html: &str) -> String {
    format!(
        r#"<h1>Transaction</h1><p>{status_html}</p>
<table>
<tr><th>Id</th><td class="mono">{id}</td></tr>
<tr><th>From</th><td class="mono">{from}</td></tr>
<tr><th>To</th><td class="mono">{to}</td></tr>
<tr><th>Amount</th><td>{amount} {TICKER} ({raw_amount} Stardust)</td></tr>
<tr><th>Fee</th><td>{fee} {TICKER} ({raw_fee} Stardust)</td></tr>
<tr><th>Nonce</th><td>{nonce}</td></tr>
<tr><th>Timestamp</th><td>{time} ({ts})</td></tr>
</table>"#,
        id = escape_html(&tx.id()),
        from = party_html(&tx.from, tx.is_coinbase()),
        to = party_html(&tx.to, false),
        amount = format_vltr(tx.amount),
        raw_amount = tx.amount,
        fee = format_vltr(tx.fee),
        raw_fee = tx.fee,
        nonce = tx.nonce,
        time = format_utc(tx.timestamp),
        ts = tx.timestamp,
    )
}

/// Shared layout: header, nav, inline CSS.
fn page(title: &str, body: String) -> String {
    format!(
        r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>{title} | Veltris Explorer</title>
<style>
body{{background:#0b0f1a;color:#dbe2f0;font-family:system-ui,'Segoe UI',sans-serif;margin:0}}
header{{background:#101728;padding:14px 24px;border-bottom:1px solid #1e2942}}
header a.brand{{color:#7fb4ff;text-decoration:none;font-size:20px;font-weight:700}}
header .ticker{{color:#59d99d;font-weight:600;margin-left:8px}}
nav{{margin-top:6px}} nav a{{color:#9fb3d9;margin-right:16px;text-decoration:none;font-size:14px}}
main{{padding:24px;max-width:1100px;margin:0 auto}}
h1{{font-size:22px}} h2{{font-size:17px;margin-top:28px}}
table{{border-collapse:collapse;width:100%;margin-top:12px}}
th,td{{text-align:left;padding:8px 10px;border-bottom:1px solid #1e2942;font-size:14px;vertical-align:top}}
th{{color:#8fa3c8;font-weight:600}}
a{{color:#7fb4ff;text-decoration:none}} a:hover{{text-decoration:underline}}
.mono{{font-family:Consolas,monospace;font-size:13px;word-break:break-all}}
.stats{{display:flex;flex-wrap:wrap;gap:16px;margin-top:16px}}
.stat{{background:#101728;border:1px solid #1e2942;border-radius:8px;padding:14px 18px;min-width:150px}}
.stat .label{{color:#8fa3c8;font-size:12px;text-transform:uppercase;letter-spacing:.04em}}
.stat .value{{font-size:19px;margin-top:4px}}
.badge{{display:inline-block;padding:2px 8px;border-radius:10px;font-size:12px}}
.confirmed{{background:#123524;color:#59d99d}} .pending{{background:#333012;color:#e8c95a}}
.banned{{background:#3a1418;color:#ff8a8a}}
.error{{color:#ff8080}}
form.send{{background:#101728;border:1px solid #1e2942;border-radius:8px;padding:18px;margin-top:16px;max-width:560px}}
form.send label{{display:block;margin-bottom:12px;color:#8fa3c8;font-size:13px}}
form.send input[type=text]{{width:100%;box-sizing:border-box;margin-top:4px;padding:8px;background:#0b0f1a;border:1px solid #263455;border-radius:6px;color:#dbe2f0;font-family:Consolas,monospace;font-size:13px}}
form.send button{{background:#2563eb;color:#fff;border:0;border-radius:6px;padding:9px 18px;font-size:14px;cursor:pointer}}
form.send button:hover{{background:#1d4fc4}}
.check{{display:flex;align-items:center;gap:8px}}
</style></head>
<body><header><a class="brand" href="/">Veltris Explorer</a><span class="ticker">{TICKER}</span>
<nav><a href="/">Home</a><a href="/blocks">Blocks</a><a href="/mempool">Mempool</a><a href="/peers">Peers</a><a href="/wallet">Wallet</a></nav></header>
<main>{body}</main></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARDUST_PER_VLTR;
    use crate::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use crate::types::GENESIS_TIMESTAMP;
    use crate::wallet::Wallet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_explorer_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Node state with one mined block: miner holds 100 VLTR.
    fn node_state(miner: &Wallet) -> (Mutex<Chain>, Mutex<Mempool>, Mutex<PeerBook>, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut pool = Mempool::new();
        mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let book = PeerBook::load(&dir).unwrap();
        (Mutex::new(chain), Mutex::new(pool), Mutex::new(book), dir)
    }

    fn get(
        path: &str,
        chain: &Mutex<Chain>,
        pool: &Mutex<Mempool>,
        book: &Mutex<PeerBook>,
        wallet: &Wallet,
    ) -> (u16, String) {
        render("GET", path, "", chain, pool, book, wallet)
    }

    fn post_form(
        path: &str,
        body: &str,
        chain: &Mutex<Chain>,
        pool: &Mutex<Mempool>,
        book: &Mutex<PeerBook>,
        wallet: &Wallet,
    ) -> (u16, String) {
        render("POST", path, body, chain, pool, book, wallet)
    }

    #[test]
    fn home_page_shows_branding_and_stats() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (status, html) = get("/", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("Veltris"));
        assert!(html.contains("VLTR"));
        assert!(html.contains("40,000,000"), "max supply shown grouped");
        assert!(html.contains("<div class=\"value\">1</div>"), "height 1");
        // Devnet mines block 1 at its reduced starting difficulty (2).
        assert!(
            html.contains("<div class=\"value\">2</div>"),
            "difficulty 2"
        );
        assert!(
            html.contains("<div class=\"value\">100 VLTR</div>"),
            "supply"
        );
        assert!(html.contains("/block/1"), "latest blocks link to block 1");
        assert!(html.contains(">Peers<"), "peer count card present");
        assert!(html.contains(">Network<"), "network card present");
        assert!(
            html.contains("<div class=\"value\">devnet</div>"),
            "network name shown"
        );
        assert!(html.contains(">PoW<"), "proof-of-work card present");
        // Devnet's VeltrisHash parameters are shown on the homepage.
        assert!(html.contains("veltrishash"), "devnet PoW algorithm shown");
        assert!(html.contains("8 KiB"), "devnet scratchpad size shown");
        assert!(html.contains("16 iters"), "devnet iteration count shown");
        assert!(
            html.contains(">Target block time<"),
            "target block time card present"
        );
        assert!(html.contains(">15s<"), "devnet target block time shown");
        assert!(html.contains(">Chain size<"), "chain size card present");
        assert!(html.contains(">Headers<"), "header count card present");
        assert!(
            html.contains(">Avg block interval<"),
            "avg interval card present"
        );
        assert!(
            html.contains(">2 blocks<"),
            "chain size = genesis + 1 block"
        );

        // Node status strip (Phase 50 explorer polish): software identity,
        // build, protocol, tip, chain work, uptime, mempool, and readiness.
        assert!(
            html.contains(">Node status<"),
            "node status section present"
        );
        assert!(html.contains(">Software<") && html.contains(env!("CARGO_PKG_VERSION")));
        assert!(html.contains(">Build<"), "build commit card present");
        assert!(html.contains(">Protocol version<"), "protocol card present");
        assert!(html.contains(">Tip<"), "tip card present");
        assert!(html.contains(">Chain work<"), "chain work card present");
        assert!(html.contains(">Uptime<"), "uptime card present");
        assert!(html.contains(">Mempool<"), "mempool card present");
        assert!(html.contains(">Readiness<"), "readiness card present");
        // Readiness reflects the shared RPC flag; explorer-only tests never call
        // mark_ready(), so it shows "starting" here.
        assert!(
            html.contains(">starting<") || html.contains(">ready<"),
            "readiness badge shown"
        );

        // Peer count reflects the book.
        book.lock().unwrap().add("127.0.0.1:9333").unwrap();
        book.lock().unwrap().add("127.0.0.1:9444").unwrap();
        let (_, html) = get("/", &chain, &pool, &book, &miner);
        assert!(
            html.contains("<div class=\"value\">2</div>"),
            "two peers shown"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn homepage_caps_latest_blocks_at_ten() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        for _ in 0..11 {
            mine_next_block(
                &mut chain.lock().unwrap(),
                &mut pool.lock().unwrap(),
                &miner.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }
        let (_, home) = get("/", &chain, &pool, &book, &miner);
        assert!(home.contains("/block/12"), "newest shown");
        assert!(!home.contains("/block/2\""), "older than 10 hidden");
        // /blocks shows everything.
        let (_, all) = get("/blocks", &chain, &pool, &book, &miner);
        assert!(all.contains("/block/12") && all.contains("/block/1\""));
        assert!(all.contains("13 block(s)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_page_lists_transactions() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(
            miner.address(),
            recipient.clone(),
            10 * STARDUST_PER_VLTR,
            5,
            0,
        );
        tx.sign(&miner);
        let txid = tx.id();
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        let (status, html) = get("/block/2", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains(&format!("/tx/{txid}")));
        assert!(html.contains("coinbase"));
        assert!(html.contains("10 VLTR"));

        assert_eq!(get("/block/99", &chain, &pool, &book, &miner).0, 404);
        assert_eq!(get("/block/abc", &chain, &pool, &book, &miner).0, 400);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn address_page_shows_balances_and_history() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(
            miner.address(),
            recipient.clone(),
            10 * STARDUST_PER_VLTR,
            STARDUST_PER_VLTR,
            0,
        );
        tx.sign(&miner);
        let txid = tx.id();
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();

        // Miner: 100 confirmed, -11 pending, 89 projected; history has the
        // confirmed coinbase and the pending spend.
        let (status, html) = get(
            &format!("/address/{}", miner.address()),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert!(html.contains("<div class=\"value\">100 VLTR</div>"));
        assert!(html.contains("<div class=\"value\">-11 VLTR</div>"));
        assert!(html.contains("<div class=\"value\">89 VLTR</div>"));
        assert!(html.contains(&format!("/tx/{txid}")));
        assert!(html.contains("reward"));
        assert!(html.contains(">out<"));
        assert!(html.contains("pending"));
        // Index-backed first seen / last activity cards (miner: coinbase @ 1).
        assert!(html.contains(">First seen<") && html.contains(">Last activity<"));
        assert!(
            html.contains("<div class=\"value\">1</div>"),
            "first seen height 1"
        );

        // Recipient sees the incoming pending tx.
        let (_, html) = get(
            &format!("/address/{recipient}"),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert!(html.contains(">in<"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tx_page_pending_then_confirmed() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, STARDUST_PER_VLTR, 0, 0);
        tx.sign(&miner);
        let txid = tx.id();
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();

        let (status, html) = get(&format!("/tx/{txid}"), &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("pending"));
        assert!(html.contains("Merkle proof:"), "proof availability shown");
        assert!(html.contains(">not yet<"), "no proof while pending");

        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let (status, html) = get(&format!("/tx/{txid}"), &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("confirmed"));
        assert!(html.contains("/block/2"));
        assert!(
            html.contains(">available<"),
            "proof available once confirmed"
        );
        assert!(
            html.contains(&format!("/tx_proof/{txid}")),
            "proof endpoint shown"
        );

        assert_eq!(get("/tx/ffff", &chain, &pool, &book, &miner).0, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn path_parameters_are_html_escaped() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (status, html) = get("/address/<script>alert(1)", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(!html.contains("<script>"), "raw script tag must not appear");
        assert!(html.contains("&lt;script&gt;"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_pages_and_methods_rejected() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        assert_eq!(get("/nope", &chain, &pool, &book, &miner).0, 404);
        // POST to a non-form page: unknown endpoint, not method-not-allowed.
        assert_eq!(post_form("/", "", &chain, &pool, &book, &miner).0, 404);
        assert_eq!(
            render("DELETE", "/", "", &chain, &pool, &book, &miner).0,
            405
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mempool_page_lists_pending_txs() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        // Empty state, but the policy cards are always shown.
        let (status, html) = get("/mempool", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("No pending transactions"));
        assert!(html.contains(">Min relay fee<"), "policy shown");
        assert!(html.contains(">Max per address<"));

        // Queue a pending tx.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        let txid = tx.id();
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();

        let (status, html) = get("/mempool", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("1 pending transaction"));
        assert!(html.contains(&format!("/tx/{txid}")));
        assert!(html.contains("href=\"/mempool\""), "nav links to mempool");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mempool_page_shows_configured_policy_limits() {
        use crate::mempool::MempoolPolicy;
        let miner = Wallet::generate();
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut mp = Mempool::with_policy(MempoolPolicy {
            max_pending: 500,
            max_per_address: 25,
            min_relay_fee: 100,
        });
        mine_next_block(&mut chain, &mut mp, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        let (chain, pool, book) = (
            Mutex::new(chain),
            Mutex::new(mp),
            Mutex::new(PeerBook::load(&dir).unwrap()),
        );

        let (status, html) = get("/mempool", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("0 / 500"), "global cap shown");
        assert!(
            html.contains("<div class=\"value\">25</div>"),
            "per-address cap shown"
        );
        assert!(html.contains("0.000001 VLTR"), "min relay fee shown");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peers_page_shows_status_and_bans() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        // Empty state.
        let (status, html) = get("/peers", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("No known peers"));
        assert!(html.contains("href=\"/peers\""), "nav links to peers");

        book.lock().unwrap().add("127.0.0.1:9333").unwrap();
        book.lock().unwrap().add("127.0.0.1:9444").unwrap();
        book.lock().unwrap().ban("127.0.0.1:9444");

        let (status, html) = get("/peers", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains("127.0.0.1:9333"));
        assert!(html.contains("127.0.0.1:9444"));
        assert!(html.contains(">banned<"), "ban status shown");
        assert!(html.contains(">ok<"), "healthy peer shown");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_page_shows_address_balances_and_form() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        // A pending 10 VLTR + 1 VLTR fee spend so all three balances differ.
        let mut tx = Tx::new_unsigned(
            miner.address(),
            recipient,
            10 * STARDUST_PER_VLTR,
            STARDUST_PER_VLTR,
            0,
        );
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();

        let (status, html) = get("/wallet", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(html.contains(&miner.address()), "wallet address shown");
        assert!(
            html.contains("<div class=\"value\">100 VLTR</div>"),
            "confirmed"
        );
        assert!(
            html.contains("<div class=\"value\">-11 VLTR</div>"),
            "pending"
        );
        assert!(
            html.contains("<div class=\"value\">89 VLTR</div>"),
            "projected"
        );
        // The send form posts to the right place with the right fields.
        assert!(html.contains("action=\"/wallet/send\""));
        assert!(html.contains("name=\"to\""));
        assert!(html.contains("name=\"amount_vltr\""));
        assert!(html.contains("name=\"fee_vltr\""));
        assert!(html.contains("name=\"relay\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_send_form_submits_and_shows_txid() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        let body = format!("to={recipient}&amount_vltr=1.25&fee_vltr=0.01");
        let (status, html) = post_form("/wallet/send", &body, &chain, &pool, &book, &miner);
        assert_eq!(status, 200);

        // The page shows the txid of the tx now sitting in the mempool.
        let pool_guard = pool.lock().unwrap();
        assert_eq!(pool_guard.pending_count(), 1);
        let tx = pool_guard.pending_txs()[0];
        assert!(html.contains(&tx.id()), "txid displayed");
        assert!(html.contains("/tx/"), "links to the tx page");
        assert_eq!(tx.amount, 125_000_000);
        assert_eq!(tx.fee, 1_000_000);
        assert_eq!(tx.verify(), Ok(()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A live peer node sharing `source`'s chain, with its P2P server running.
    /// Returns (peer mempool, peer listen address, peer data dir).
    fn live_peer(source: &Mutex<Chain>) -> (Arc<Mutex<Mempool>>, String, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        chain
            .apply_blocks(source.lock().unwrap().blocks_from(1, 100))
            .unwrap();
        let chain = Arc::new(Mutex::new(chain));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        let addr =
            crate::p2p::start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book))
                .unwrap()
                .to_string();
        (pool, addr, dir)
    }

    #[test]
    fn wallet_form_announces_inventory() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (peer_pool, peer_addr, peer_dir) = live_peer(&chain);
        book.lock().unwrap().add(&peer_addr).unwrap();

        // Submit the form with relay unchecked, so the tx is announced by inv.
        let recipient = Wallet::generate().address();
        let form = format!("to={recipient}&amount_vltr=5&fee_vltr=0.1");
        let (status, html) = post_form("/wallet/send", &form, &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(
            html.contains("tx inventory announced to:"),
            "announcement shown"
        );
        assert!(html.contains(&peer_addr), "peer listed on the result page");

        // The tx reached the peer's mempool via inventory.
        let txid = pool.lock().unwrap().pending_txs()[0].id();
        assert!(peer_pool.lock().unwrap().contains(&txid));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn wallet_send_form_shows_errors() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        // Bad address.
        let (status, html) = post_form(
            "/wallet/send",
            "to=nonsense&amount_vltr=1&fee_vltr=0",
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(html.contains("Send failed"));
        assert!(html.contains("invalid address"));

        // Insufficient balance (wallet holds 100 VLTR).
        let recipient = Wallet::generate().address();
        let (status, html) = post_form(
            "/wallet/send",
            &format!("to={recipient}&amount_vltr=200&fee_vltr=0"),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(html.contains("insufficient balance"));
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn form_decode_handles_url_encoding() {
        let fields = form_decode("to=abc%3Adef&amount_vltr=1.5&note=hello+world&relay=on");
        assert_eq!(fields[0], ("to".to_string(), "abc:def".to_string()));
        assert_eq!(fields[1], ("amount_vltr".to_string(), "1.5".to_string()));
        assert_eq!(fields[2], ("note".to_string(), "hello world".to_string()));
        assert_eq!(fields[3], ("relay".to_string(), "on".to_string()));
        // Malformed percent escapes pass through instead of panicking.
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
        assert_eq!(form_decode(""), Vec::<(String, String)>::new());
    }

    #[test]
    fn format_utc_matches_known_dates() {
        assert_eq!(format_utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_utc(GENESIS_TIMESTAMP), "2025-01-01 00:00:00 UTC");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn format_uptime_scales_units() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(45), "45s");
        assert_eq!(format_uptime(65), "1m 05s");
        assert_eq!(format_uptime(3_661), "1h 01m 01s");
        assert_eq!(format_uptime(90_061), "1d 01h 01m");
    }

    #[test]
    fn vltr_grouped_inserts_separators() {
        assert_eq!(vltr_grouped(MAX_SUPPLY_STARDUST), "40,000,000");
        assert_eq!(vltr_grouped(STARDUST_PER_VLTR), "1");
        assert_eq!(
            vltr_grouped(1_234 * STARDUST_PER_VLTR + 50_000_000),
            "1,234.5"
        );
    }
}
