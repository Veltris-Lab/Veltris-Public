//! Experimental client adapter only. Does not start Tor or enable node ingress.
use std::{
    io,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use veltris::anonymous_admission::client::{ClientConfig, local::LocalClient};
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.len() != 2 {
        return Err(io::Error::other(
            "usage: ap1-client CONFIG.toml SECONDS (1..86400); start your own local Tor SOCKS client separately",
        ));
    }
    let seconds = args[1].parse::<u64>().map_err(io::Error::other)?;
    if !(1..=86400).contains(&seconds) {
        return Err(io::Error::other("invalid adapter duration"));
    }
    let file = std::fs::File::open(&args[0])?;
    use std::io::Read;
    let mut text = String::new();
    file.take(4097).read_to_string(&mut text)?;
    let config = ClientConfig::parse(&text)?;
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    ctrlc::set_handler(move || stopped.store(true, Ordering::SeqCst)).map_err(io::Error::other)?;
    let addrs: [SocketAddr; 2] = [
        "127.0.0.1:39444".parse().unwrap(),
        "127.0.0.1:39445".parse().unwrap(),
    ];
    let mut client = LocalClient::bind(addrs, config)?;
    println!(
        "AP1 experimental adapter: block peer 127.0.0.1:39444; transaction peer 127.0.0.1:39445; no Tor startup"
    );
    let end = Instant::now() + Duration::from_secs(seconds);
    while !stop.load(Ordering::SeqCst) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50))
    }
    if !client.shutdown() {
        return Err(io::Error::other("AP1 client cleanup failed"));
    }
    Ok(())
}
