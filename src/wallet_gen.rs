//! wallet_gen: command-line wallet generator for Veltris.
//!
//! Usage:
//!   wallet_gen                    generate a wallet, save to wallet.json
//!   wallet_gen --out wallet1.json generate a wallet, save to the given path

use std::path::PathBuf;
use std::process::ExitCode;
use veltris::wallet::Wallet;
use veltris::{COIN_NAME, TICKER};

const DEFAULT_OUT: &str = "wallet.json";

fn parse_out_path(args: &[String]) -> Result<PathBuf, String> {
    match args {
        [] => Ok(PathBuf::from(DEFAULT_OUT)),
        [flag, path] if flag == "--out" => Ok(PathBuf::from(path)),
        _ => Err("usage: wallet_gen [--out <path>]".to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let out_path = match parse_out_path(&args) {
        Ok(path) => path,
        Err(usage) => {
            eprintln!("{usage}");
            return ExitCode::FAILURE;
        }
    };

    if out_path.exists() {
        eprintln!(
            "error: {} already exists; refusing to overwrite a wallet file",
            out_path.display()
        );
        return ExitCode::FAILURE;
    }

    let wallet = Wallet::generate();
    if let Err(err) = wallet.save_to_file(&out_path) {
        eprintln!("error: failed to write {}: {err}", out_path.display());
        return ExitCode::FAILURE;
    }

    println!("{COIN_NAME} ({TICKER}) wallet generator");
    println!("--------------------------------------");
    println!("Wallet saved to {}", out_path.display());
    println!();
    println!("Address: {}", wallet.address());
    println!("pk_b64:  {}", wallet.pk_b64());
    println!();
    println!("WARNING: the wallet file contains your private key.");
    println!("Anyone holding it controls this wallet. Store it safely.");

    ExitCode::SUCCESS
}
