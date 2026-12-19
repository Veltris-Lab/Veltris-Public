//! package: assemble a versioned Windows release from the built binaries.
//!
//! Given release binaries already built by `cargo build --release`, this copies
//! the operator-facing set into `dist/<version>/windows-x86_64/`, writes a
//! `SHA256SUMS.txt` with a checksum for every binary, and a `manifest.json`
//! describing the build (version, git commit, date, protocol version, network
//! defaults, PoW algorithm, VeltrisHash parameters). It packages the example
//! testnet config too. **It never copies wallets, private keys, chain/devnet
//! data, or any secret.**
//!
//! It changes no consensus, hashing, or protocol code — it only assembles files.
//!
//!   package [--release-dir <dir>] [--out <dir>] [--version <v>]
//!
//! Defaults: release-dir target/release, out dist, version = crate version.
//!
//! Reproducibility note: artifacts are repeatable when built with the same
//! pinned Rust toolchain and `--locked` dependencies; bit-for-bit determinism is
//! not guaranteed by the MSVC linker (see docs/Release-Verification.md).

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use sha2::{Digest, Sha256};
use veltris::network::{Network, PROTOCOL_VERSION};

/// The operator-facing binaries shipped in a release. (Exe names; `.exe` is
/// appended on Windows.)
const BINARIES: &[&str] = &[
    "veltris",
    "node",
    "miner",
    "gpu-miner",
    "pool",
    "faucet",
    "wallet_gen",
    "devnet",
    "stress",
    "net-sim",
    "veltrishash",
];

struct Args {
    release_dir: PathBuf,
    out: PathBuf,
    version: String,
    /// Directory the operator extras (configs, README, LICENSE, docs/) are read
    /// from. Defaults to the current directory (the repo root at release time).
    root: PathBuf,
    /// Assemble the private, invitation-only beta bundle (Phase 62): includes
    /// the isolated `beta` network defaults and beta tester extras. Defaults to
    /// a `dist-beta` output directory so it never mingles with a public release.
    beta: bool,
    /// Package even when the release inventory is incomplete or provenance cannot
    /// be established. **Off by default: packaging fails closed.** Only for
    /// deliberate partial bundles and for the unit tests, never for a release.
    allow_incomplete: bool,
    /// Unix seconds. Every artifact must have been written at or after this
    /// instant, so a binary surviving an earlier failed build cannot be packaged.
    /// When unset, the newest source file is the floor.
    built_after: Option<u64>,
    /// Path to the receipt the build wrote. Without it, nothing ties these bytes
    /// to a build event, and a touched mtime is enough to defeat the freshness
    /// floor. Required unless --allow-incomplete.
    receipt: Option<PathBuf>,
}

fn parse_flags(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        release_dir: PathBuf::from("target/release"),
        out: PathBuf::from("dist"),
        version: env!("CARGO_PKG_VERSION").to_string(),
        root: PathBuf::from("."),
        beta: false,
        allow_incomplete: false,
        built_after: None,
        receipt: None,
    };
    let mut out_set = false;
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        // `--beta` is a valueless boolean flag; everything else takes a value.
        if flag.as_str() == "--allow-incomplete" {
            a.allow_incomplete = true;
            continue;
        }
        if flag.as_str() == "--beta" {
            a.beta = true;
            continue;
        }
        let v = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--release-dir" => a.release_dir = PathBuf::from(v),
            "--out" => {
                a.out = PathBuf::from(v);
                out_set = true;
            }
            "--version" => a.version = v.clone(),
            "--root" => a.root = PathBuf::from(v),
            "--receipt" => a.receipt = Some(PathBuf::from(v)),
            "--built-after" => {
                a.built_after = Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("--built-after wants Unix seconds, got {v}"))?,
                )
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    // A beta bundle lands in its own directory unless the operator overrode it,
    // so a private beta is never accidentally staged into a public `dist/`.
    if a.beta && !out_set {
        a.out = PathBuf::from("dist-beta");
    }
    Ok(a)
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// SHA-256 of a file, lowercase hex.
fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Current git short commit, or "unknown" if git is unavailable / not a repo.
fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn utc_date() -> String {
    // Days since epoch -> Y-M-D (proleptic Gregorian), so the manifest carries a
    // build date without pulling in a date crate.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Howard Hinnant's days-from-civil inverse (public-domain algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Network defaults for one network, for the manifest.
fn network_defaults(net: Network) -> serde_json::Value {
    serde_json::json!({
        "name": net.name(),
        "chain_id": net.chain_id(),
        "network_magic": net.network_magic(),
        "genesis_hash": veltris::types::Block::genesis_for(net).hash,
        "protocol_version": PROTOCOL_VERSION,
        "default_p2p_port": net.default_p2p_port(),
        "default_rpc_port": net.default_rpc_port(),
        "default_explorer_port": net.default_explorer_port(),
        "pow_algorithm": net.pow_algorithm().name(),
        "pow_params": net.pow_algorithm(),
        "genesis_difficulty": net.genesis_difficulty(),
        "target_block_time_secs": net.target_block_time_secs(),
        "difficulty_window": net.difficulty_window(),
    })
}

/// Build the release manifest as JSON. Pure (no filesystem), so it is unit-test
/// friendly. `checksums` maps binary filename -> sha256 hex.
fn build_manifest(
    version: &str,
    commit: &str,
    date: &str,
    checksums: &[(String, String)],
    beta: bool,
) -> serde_json::Value {
    // A public bundle advertises devnet + testnet. A private beta bundle adds
    // the isolated `beta` network defaults (and marks itself invitation-only) so
    // testers can verify they are on the right chain — without a public release
    // ever advertising the private beta network.
    let mut networks = serde_json::json!({
        "devnet": network_defaults(Network::Devnet),
        "testnet": network_defaults(Network::Testnet),
    });
    if beta {
        networks["beta"] = network_defaults(Network::Beta);
    }
    serde_json::json!({
        "coin": veltris::COIN_NAME,
        "ticker": veltris::TICKER,
        "version": version,
        "git_commit": commit,
        "build_date": date,
        "platform": "windows-x86_64",
        "distribution": if beta { "private-beta-invitation-only" } else { "public" },
        "private_beta": beta,
        "protocol_version": PROTOCOL_VERSION,
        "default_storage_format_version": 1,
        "supported_storage_format_versions": [1, veltris::storage_v2::STORAGE_FORMAT_VERSION],
        "max_supply_vltr": veltris::MAX_SUPPLY_VLTR,
        "stardust_per_vltr": veltris::STARDUST_PER_VLTR,
        "networks": networks,
        "mainnet_launchable": false,
        "veltrishash_reference_params": {
            "min_scratchpad_bytes": veltris::veltrishash::MIN_SCRATCHPAD_BYTES,
            "default_scratchpad_bytes": veltris::veltrishash::DEFAULT_SCRATCHPAD_BYTES,
            "high_scratchpad_bytes": veltris::veltrishash::HIGH_SCRATCHPAD_BYTES,
            "default_iterations": veltris::veltrishash::DEFAULT_ITERATIONS,
            "access_bytes": veltris::veltrishash::ACCESS_BYTES,
        },
        "binaries": checksums.iter().map(|(name, hash)| {
            serde_json::json!({ "name": name, "sha256": hash })
        }).collect::<Vec<_>>(),
    })
}

struct Report {
    out_dir: PathBuf,
    packaged: Vec<String>,
    missing: Vec<String>,
    extras: Vec<String>,
    /// Artifacts that were present but unusable: empty, unreadable, left over
    /// from an earlier build, or altered while being packaged.
    defects: Vec<String>,
    /// (file, sha256) for every artifact actually packaged.
    checksums: Vec<(String, String)>,
}

/// Newest mtime, in Unix seconds, among the files that decide what a build
/// contains. An artifact older than this cannot have come from a build of the
/// current source.
fn newest_source_mtime(root: &Path) -> Option<u64> {
    fn secs(m: &fs::Metadata) -> Option<u64> {
        m.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
    }
    fn walk(dir: &Path, newest: &mut u64) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                let leaf = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
                // Build output and git objects are not source.
                if leaf == "target" || leaf == ".git" || leaf == "node_modules" {
                    continue;
                }
                walk(&path, newest);
            } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
                if let Ok(m) = e.metadata() {
                    if let Some(t) = secs(&m) {
                        *newest = (*newest).max(t);
                    }
                }
            }
        }
    }
    let mut newest = 0u64;
    for f in ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"] {
        if let Ok(m) = fs::metadata(root.join(f)) {
            if let Some(t) = secs(&m) {
                newest = newest.max(t);
            }
        }
    }
    walk(&root.join("src"), &mut newest);
    if newest == 0 { None } else { Some(newest) }
}

fn mtime_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

/// A build receipt: the only thing that can tie an artifact's bytes to the build
/// event that produced them.
///
/// The mtime floor alone cannot. Measured on 2026-12-16: staging the artifacts of
/// an older commit and running `touch` on them produced exit 0 and a manifest
/// attesting the current HEAD, while the packaged `node.exe` was demonstrably the
/// earlier build's. A timestamp is a claim the filesystem will restate for anyone;
/// a digest recorded by the build is not.
#[derive(Debug)]
struct Receipt {
    commit: String,
    cargo_exit: i64,
    profile: String,
    target: String,
    features: Vec<String>,
    artifacts: Vec<(String, String)>,
}

fn parse_receipt(path: &Path) -> Result<Receipt, String> {
    let text =
        fs::read_to_string(path).map_err(|e| format!("build receipt {}: {e}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("build receipt {}: {e}", path.display()))?;
    let s = |k: &str| -> String {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let artifacts = v
        .get("artifacts")
        .and_then(|a| a.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    Some((
                        e.get("name")?.as_str()?.to_string(),
                        e.get("sha256")?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Receipt {
        commit: s("commit"),
        cargo_exit: v.get("cargo_exit").and_then(|x| x.as_i64()).unwrap_or(-1),
        profile: s("profile"),
        target: s("target"),
        features: v
            .get("features")
            .and_then(|f| f.as_array())
            .map(|f| {
                f.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        artifacts,
    })
}

/// Bind source identity, build configuration, artifact digest and build event into
/// one decision. Any one of them alone is a fact beside other facts; together they
/// are provenance.
fn receipt_refusals(
    receipt: &Receipt,
    commit: &str,
    checksums: &[(String, String)],
    expect_features: &[String],
) -> Vec<String> {
    let mut bad = Vec::new();

    if receipt.cargo_exit != 0 {
        bad.push(format!(
            "the build receipt records cargo exit {}, so these artifacts did not come \
             from a successful build",
            receipt.cargo_exit
        ));
    }
    if receipt.commit != commit {
        bad.push(format!(
            "the build receipt was written for commit {}, but the source is {commit}",
            if receipt.commit.is_empty() {
                "<none>"
            } else {
                &receipt.commit
            }
        ));
    }
    if receipt.profile != "release" {
        bad.push(format!(
            "the build receipt records the {} profile, not release",
            if receipt.profile.is_empty() {
                "<none>"
            } else {
                &receipt.profile
            }
        ));
    }
    if receipt.target != "windows-x86_64" {
        bad.push(format!(
            "the build receipt records target {}, which is not this package's target",
            if receipt.target.is_empty() {
                "<none>"
            } else {
                &receipt.target
            }
        ));
    }
    let mut got = receipt.features.clone();
    let mut want = expect_features.to_vec();
    got.sort();
    want.sort();
    if got != want {
        bad.push(format!(
            "the build receipt records features {got:?}, but this package expects {want:?}"
        ));
    }

    // The binding that matters: the bytes being packaged must be the bytes the
    // build produced. A touched timestamp cannot forge this.
    for (file, hash) in checksums {
        match receipt.artifacts.iter().find(|(n, _)| n == file) {
            None => bad.push(format!(
                "{file} is not in the build receipt, so no build is known to have produced it"
            )),
            Some((_, want)) if want != hash => bad.push(format!(
                "{file} does not match the build receipt: receipt {want}, packaged {hash}"
            )),
            Some(_) => {}
        }
    }

    bad
}

/// Every reason a release package must be refused.
///
/// This packager used to report a missing binary as a WARNING on stdout and exit
/// 0, and to record an unknown commit and exit 0. Both were reproduced as
/// negative controls in cycle 28. An incomplete bundle, or one that cannot say
/// which source it came from, is worse than no bundle: it is a bundle somebody
/// will trust.
fn provenance_refusals(args: &Args, commit: &str, report: &Report) -> Vec<String> {
    let mut bad = Vec::new();

    // Requirement 1 and 2: the whole selected inventory, less feature-excluded
    // targets, which never enter BINARIES in the first place.
    if !report.missing.is_empty() {
        bad.push(format!(
            "{} of {} inventory binaries are not in {}: {}",
            report.missing.len(),
            BINARIES.len(),
            args.release_dir.display(),
            report.missing.join(", ")
        ));
    }

    // Requirements 3 and 8: an identity that could not be established is not a
    // value to record, it is a reason to stop.
    if commit == "unknown" || commit.is_empty() {
        bad.push(
            "source identity could not be established: git reported nothing, and a \
             release manifest must name the commit it was built from"
                .to_string(),
        );
    } else {
        // Requirement 4: the manifest must name the commit checked out now.
        let live = git_commit();
        if live != commit {
            bad.push(format!(
                "manifest commit {commit} does not match the checked-out source {live}"
            ));
        }
        // A modified tree means the commit does not describe these artifacts.
        if let Ok(o) = std::process::Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=no"])
            .output()
        {
            if o.status.success() && !String::from_utf8_lossy(&o.stdout).trim().is_empty() {
                bad.push(
                    "the working tree has uncommitted modifications, so the recorded \
                     commit does not describe these artifacts"
                        .to_string(),
                );
            }
        }
    }

    bad
}

fn package(args: &Args) -> Result<Report, String> {
    let out_dir = args.out.join(&args.version).join("windows-x86_64");
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    let floor = args
        .built_after
        .or_else(|| newest_source_mtime(&args.root))
        .or_else(|| newest_source_mtime(Path::new(".")));

    let mut checksums: Vec<(String, String)> = Vec::new();
    let mut packaged = Vec::new();
    let mut missing = Vec::new();
    let mut defects: Vec<String> = Vec::new();
    for name in BINARIES {
        let file = exe(name);
        let src = args.release_dir.join(&file);
        if !src.exists() {
            missing.push(file);
            continue;
        }
        // Requirement 2: unreadable or empty is a defect, not a silent pass. An
        // empty file copies and hashes perfectly well.
        match fs::metadata(&src) {
            Ok(m) if m.len() == 0 => {
                defects.push(format!("{} is zero bytes", src.display()));
                continue;
            }
            Ok(_) => {}
            Err(e) => {
                defects.push(format!("{} cannot be read: {e}", src.display()));
                continue;
            }
        }
        // Requirement 6: an artifact older than the source it claims to be built
        // from survived an earlier build. Cargo leaves the previous executable in
        // place when a build fails, so its mere existence proves nothing.
        if let (Some(f), Some(t)) = (floor, mtime_secs(&src)) {
            if t < f {
                defects.push(format!(
                    "{} predates the current source by {}s, so it is left over from an \
                     earlier build",
                    src.display(),
                    f - t
                ));
                continue;
            }
        }
        let dst = out_dir.join(&file);
        fs::copy(&src, &dst).map_err(|e| format!("copy {}: {e}", src.display()))?;
        let hash = sha256_file(&dst).map_err(|e| format!("hash {}: {e}", dst.display()))?;
        // Requirement 5: the copy must be the artifact, not merely a file at the
        // destination path.
        let src_hash = sha256_file(&src).map_err(|e| format!("hash {}: {e}", src.display()))?;
        if src_hash != hash {
            defects.push(format!(
                "{} changed while being packaged: source {src_hash}, packaged {hash}",
                file
            ));
            continue;
        }
        checksums.push((file.clone(), hash));
        packaged.push(file);
    }

    // SHA256SUMS.txt (sha256  filename), the standard verifiable format.
    let mut sums = String::new();
    for (file, hash) in &checksums {
        sums.push_str(&format!("{hash}  {file}\n"));
    }
    fs::write(out_dir.join("SHA256SUMS.txt"), sums)
        .map_err(|e| format!("write SHA256SUMS.txt: {e}"))?;

    // manifest.json.
    let manifest = build_manifest(
        &args.version,
        &git_commit(),
        &utc_date(),
        &checksums,
        args.beta,
    );
    fs::write(
        out_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .map_err(|e| format!("write manifest.json: {e}"))?;

    // Ship the operator-facing extras that make this a self-contained bootstrap
    // package for GitHub Releases: example configs, README, LICENSE, and the
    // full docs set. Each is optional — a missing file is skipped, never fatal.
    let mut extras: Vec<String> = Vec::new();
    let root = &args.root;
    let mut copy_extra = |name: &str| {
        let src = root.join(name);
        if src.exists() && fs::copy(&src, out_dir.join(name)).is_ok() {
            extras.push(name.to_string());
        }
    };
    copy_extra("testnet.example.toml");
    copy_extra("veltris.example.toml");
    copy_extra("seed-1.example.toml");
    copy_extra("seed-2.example.toml");
    copy_extra("seed-3.example.toml");
    copy_extra("README.md");
    copy_extra("LICENSE");
    copy_extra("TESTNET-RELEASE-NOTES.md");
    copy_extra("LAUNCH-CHECKLIST.md");
    copy_extra("KNOWN-LIMITATIONS.md");
    copy_extra("BUG-REPORT-TEMPLATE.md");

    // Private-beta tester extras (Phase 62). Copied for every bundle if present,
    // but only meaningful alongside the beta network defaults in a `--beta`
    // bundle. Each is optional. Never includes wallets or private keys — testers
    // generate their own wallet locally (see the instructions file).
    if args.beta {
        copy_extra("beta.example.toml");
        copy_extra("BETA-SEEDS.example.toml");
        copy_extra("PRIVATE-BETA-INSTRUCTIONS.md");
        copy_extra("BETA-RC1-RELEASE-NOTES.md");
    }

    // Copy the deployment assets (Dockerfile, compose, systemd unit, scripts)
    // into <out>/deploy/. Optional — a missing deploy/ dir is skipped.
    let deploy_src = root.join("deploy");
    let deploy_out = out_dir.join("deploy");
    if deploy_src.is_dir() {
        let _ = fs::create_dir_all(&deploy_out);
        if let Ok(entries) = fs::read_dir(&deploy_src) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    if let Some(file) = path.file_name().and_then(|s| s.to_str()) {
                        if fs::copy(&path, deploy_out.join(file)).is_ok() {
                            extras.push(format!("deploy/{file}"));
                        }
                    }
                }
            }
        }
    }

    // Copy every Markdown doc into <out>/docs/ so the release carries its own
    // operator, mining, verification, and genesis guides.
    let docs_src = root.join("docs");
    let docs_out = out_dir.join("docs");
    if docs_src.is_dir() {
        fs::create_dir_all(&docs_out).map_err(|e| format!("mkdir {}: {e}", docs_out.display()))?;
        if let Ok(entries) = fs::read_dir(&docs_src) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) == Some("md") {
                    if let Some(file) = path.file_name().and_then(|s| s.to_str()) {
                        if fs::copy(&path, docs_out.join(file)).is_ok() {
                            extras.push(format!("docs/{file}"));
                        }
                    }
                }
            }
        }
    }

    Ok(Report {
        out_dir,
        packaged,
        missing,
        extras,
        defects,
        checksums,
    })
}

fn run() -> Result<(), String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_flags(&argv).map_err(|e| {
        format!(
            "{e}\nusage: package [--release-dir <dir>] [--out <dir>] [--version <v>] \
             [--root <dir>] [--beta] [--receipt <file>] [--allow-incomplete]"
        )
    })?;

    println!(
        "packaging Veltris {} (windows-x86_64){}",
        args.version,
        if args.beta {
            " [PRIVATE BETA — invitation-only]"
        } else {
            ""
        }
    );
    let report = package(&args)?;
    for f in &report.packaged {
        println!("  + {f}");
    }
    for f in &report.extras {
        println!("  + {f}");
    }
    if !report.missing.is_empty() {
        println!(
            "WARNING: {} binaries not found in {} (run `cargo build --release` first): {}",
            report.missing.len(),
            args.release_dir.display(),
            report.missing.join(", ")
        );
    }
    println!("artifacts: {}", report.out_dir.display());
    println!("  SHA256SUMS.txt, manifest.json");

    // Fail closed. Everything above has already been written to disk, so the
    // refusal must be loud and the bundle must not be treated as a release.
    let mut refusals = provenance_refusals(&args, &git_commit(), &report);
    for d in &report.defects {
        refusals.push(d.clone());
    }
    if report.packaged.is_empty() {
        refusals.push("no binaries packaged at all".to_string());
    }
    // Bind the bytes to the build event. Without a receipt the freshness floor is
    // the only link between an artifact and the source it claims to come from, and
    // that link is a timestamp: `touch` defeats it, and the manifest then attests a
    // commit these bytes never came from.
    match &args.receipt {
        Some(path) => match parse_receipt(path) {
            Ok(r) => {
                let expect: Vec<String> = Vec::new(); // default features
                refusals.extend(receipt_refusals(
                    &r,
                    &git_commit(),
                    &report.checksums,
                    &expect,
                ));
            }
            Err(e) => refusals.push(e),
        },
        None => refusals.push(
            "no build receipt given (--receipt): nothing ties these artifacts to a \
             successful build of this source, and a file timestamp is not evidence"
                .to_string(),
        ),
    }
    if !refusals.is_empty() {
        if args.allow_incomplete {
            println!(
                "WARNING: {} provenance problem(s), packaged anyway because \
                 --allow-incomplete was given. THIS BUNDLE IS NOT A RELEASE:",
                refusals.len()
            );
            for r in &refusals {
                println!("  - {r}");
            }
            return Ok(());
        }
        let mut msg = format!(
            "refusing to package: {} provenance problem(s). An incomplete bundle, or \
             one that cannot name its source, is worse than none:",
            refusals.len()
        );
        for r in &refusals {
            msg.push_str(&format!("\n  - {r}"));
        }
        msg.push_str(
            "\nPass --allow-incomplete only for a deliberate partial bundle that will \
             never be released.",
        );
        return Err(msg);
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("package error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_of_known_bytes() {
        let dir = std::env::temp_dir().join(format!("vltr_pkg_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let p = dir.join("f.bin");
        fs::write(&p, b"abc").unwrap();
        // SHA-256("abc") is a well-known vector.
        assert_eq!(
            sha256_file(&p).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_has_required_fields_and_no_secrets() {
        let checksums = vec![
            ("node.exe".to_string(), "aa".repeat(32)),
            ("miner.exe".to_string(), "bb".repeat(32)),
        ];
        let m = build_manifest("9.9.9", "abcdef0", "2026-07-10", &checksums, false);
        assert_eq!(m["version"], "9.9.9");
        assert_eq!(m["git_commit"], "abcdef0");
        assert_eq!(m["build_date"], "2026-07-10");
        assert_eq!(m["protocol_version"], PROTOCOL_VERSION);
        assert_eq!(m["platform"], "windows-x86_64");
        assert_eq!(m["mainnet_launchable"], false);
        // A public bundle does not advertise the private beta network.
        assert_eq!(m["private_beta"], false);
        assert_eq!(m["distribution"], "public");
        assert!(m["networks"]["beta"].is_null());
        // Network defaults present for devnet + testnet.
        assert_eq!(m["networks"]["testnet"]["name"], "testnet");
        assert_eq!(m["networks"]["testnet"]["default_rpc_port"], 8745);
        assert_eq!(m["networks"]["devnet"]["pow_algorithm"], "veltrishash");
        assert!(m["veltrishash_reference_params"]["default_scratchpad_bytes"].is_number());
        // Binary checksums recorded.
        assert_eq!(m["binaries"].as_array().unwrap().len(), 2);
        // No secret material anywhere in the manifest.
        let s = m.to_string();
        assert!(!s.contains("private_key") && !s.contains("wallet") && !s.contains("secret"));
    }

    #[test]
    fn beta_manifest_advertises_isolated_beta_network() {
        let checksums = vec![("node.exe".to_string(), "aa".repeat(32))];
        let m = build_manifest("1.0.0-beta", "cafe123", "2026-07-12", &checksums, true);
        assert_eq!(m["private_beta"], true);
        assert_eq!(m["distribution"], "private-beta-invitation-only");
        assert_eq!(m["mainnet_launchable"], false);
        // Beta network defaults are present and isolated from the public ones.
        assert_eq!(m["networks"]["beta"]["name"], "beta");
        assert_eq!(m["networks"]["beta"]["chain_id"], "veltris-beta");
        assert_eq!(m["networks"]["beta"]["default_rpc_port"], 8945);
        assert_eq!(m["networks"]["beta"]["pow_algorithm"], "veltrishash");
        // Distinct genesis from every public network — beta data cannot load
        // as devnet/testnet/mainnet.
        let beta_genesis = &m["networks"]["beta"]["genesis_hash"];
        assert_ne!(beta_genesis, &m["networks"]["testnet"]["genesis_hash"]);
        assert_ne!(beta_genesis, &m["networks"]["devnet"]["genesis_hash"]);
        // Still no secrets.
        let s = m.to_string();
        assert!(!s.contains("private_key") && !s.contains("wallet") && !s.contains("secret"));
    }

    #[test]
    fn packaging_copies_binaries_and_writes_sums_and_manifest() {
        // Simulate a release dir with fake "binaries".
        let base = std::env::temp_dir().join(format!("vltr_pkg_run_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let rel = base.join("release");
        fs::create_dir_all(&rel).unwrap();
        for name in ["node", "miner", "pool"] {
            fs::write(
                rel.join(exe(name)),
                format!("fake {name} binary").as_bytes(),
            )
            .unwrap();
        }
        let args = Args {
            release_dir: rel.clone(),
            out: base.join("dist"),
            version: "1.2.3".to_string(),
            root: base.join("root"), // empty: no extras to copy
            beta: false,
            allow_incomplete: true,
            built_after: None,
            receipt: None,
        };
        let report = package(&args).unwrap();
        assert!(report.packaged.contains(&exe("node")));
        // The other 7 expected binaries are missing (not fatal).
        assert!(!report.missing.is_empty());

        let out = base.join("dist").join("1.2.3").join("windows-x86_64");
        assert!(out.join(exe("node")).exists());
        let sums = fs::read_to_string(out.join("SHA256SUMS.txt")).unwrap();
        assert!(sums.contains(&exe("node")));
        // Each line is "<64 hex>  <file>".
        for line in sums.lines() {
            let (hash, _file) = line.split_once("  ").unwrap();
            assert_eq!(hash.len(), 64);
        }
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(manifest["version"], "1.2.3");
        assert_eq!(manifest["binaries"].as_array().unwrap().len(), 3);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn packaging_includes_readme_license_and_docs() {
        let base = std::env::temp_dir().join(format!("vltr_pkg_extras_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let rel = base.join("release");
        let root = base.join("root");
        fs::create_dir_all(&rel).unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(rel.join(exe("node")), b"fake node").unwrap();
        // Operator extras in the source root.
        fs::write(root.join("README.md"), b"# Veltris").unwrap();
        fs::write(root.join("LICENSE"), b"MIT").unwrap();
        fs::write(root.join("testnet.example.toml"), b"network=\"testnet\"").unwrap();
        fs::write(root.join("seed-1.example.toml"), b"network=\"testnet\"").unwrap();
        fs::write(root.join("docs").join("Run-a-Testnet-Node.md"), b"# node").unwrap();
        fs::write(root.join("docs").join("notes.txt"), b"ignored").unwrap();

        let args = Args {
            release_dir: rel,
            out: base.join("dist"),
            version: "2.0.0".to_string(),
            root,
            beta: false,
            allow_incomplete: true,
            built_after: None,
            receipt: None,
        };
        let report = package(&args).unwrap();
        let out = base.join("dist").join("2.0.0").join("windows-x86_64");
        assert!(out.join("README.md").exists(), "README packaged");
        assert!(out.join("LICENSE").exists(), "LICENSE packaged");
        assert!(
            out.join("testnet.example.toml").exists(),
            "testnet config packaged"
        );
        assert!(
            out.join("seed-1.example.toml").exists(),
            "seed config packaged"
        );
        assert!(
            out.join("docs").join("Run-a-Testnet-Node.md").exists(),
            "doc packaged"
        );
        // Only Markdown docs are copied.
        assert!(
            !out.join("docs").join("notes.txt").exists(),
            "non-md doc skipped"
        );
        assert!(report.extras.iter().any(|e| e == "README.md"));
        assert!(
            report
                .extras
                .iter()
                .any(|e| e == "docs/Run-a-Testnet-Node.md")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn civil_date_roundtrips_known_days() {
        // 2021-01-01 is 18628 days after 1970-01-01.
        assert_eq!(civil_from_days(18628), (2021, 1, 1));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }
    fn strict_args(release_dir: PathBuf, out: PathBuf, root: PathBuf) -> Args {
        Args {
            release_dir,
            out,
            version: "t".to_string(),
            root,
            beta: false,
            allow_incomplete: false,
            built_after: None,
            receipt: None,
        }
    }

    #[test]
    fn a_missing_inventory_binary_refuses_the_package() {
        // Reproduced as a cycle-28 negative control: this used to print
        // "WARNING: 1 binaries not found" and exit 0, so a CI job that trusted the
        // exit code would publish an incomplete release.
        let a = strict_args(
            PathBuf::from("rel"),
            PathBuf::from("out"),
            PathBuf::from("."),
        );
        let report = Report {
            out_dir: PathBuf::from("out"),
            packaged: vec![exe("node")],
            missing: vec![exe("miner")],
            extras: vec![],
            defects: vec![],
            checksums: vec![],
        };
        let refusals = provenance_refusals(&a, "abc1234", &report);
        assert!(
            refusals.iter().any(|r| r.contains("inventory binaries")),
            "a missing binary must refuse the package: {refusals:?}"
        );
    }

    #[test]
    fn an_unestablished_source_identity_refuses_the_package() {
        // The other cycle-28 control: run outside a git repository the packager
        // recorded "git_commit": "unknown" and still exited 0.
        let a = strict_args(
            PathBuf::from("rel"),
            PathBuf::from("out"),
            PathBuf::from("."),
        );
        let report = Report {
            out_dir: PathBuf::from("out"),
            packaged: vec![exe("node")],
            missing: vec![],
            extras: vec![],
            defects: vec![],
            checksums: vec![],
        };
        let refusals = provenance_refusals(&a, "unknown", &report);
        assert!(
            refusals.iter().any(|r| r.contains("source identity")),
            "an unknown commit must refuse the package: {refusals:?}"
        );
        // And the empty string is the same failure, not a different one.
        let empty = provenance_refusals(&a, "", &report);
        assert!(empty.iter().any(|r| r.contains("source identity")));
    }

    #[test]
    fn a_complete_package_with_a_known_commit_is_not_refused_for_either_reason() {
        // The positive case, so the two tests above cannot pass by refusing
        // everything. This asserts the absence of those two specific refusals;
        // the tree-dirty check is environment-dependent and is not asserted here.
        let a = strict_args(
            PathBuf::from("rel"),
            PathBuf::from("out"),
            PathBuf::from("."),
        );
        let report = Report {
            out_dir: PathBuf::from("out"),
            packaged: BINARIES.iter().map(|b| exe(b)).collect(),
            missing: vec![],
            extras: vec![],
            defects: vec![],
            checksums: vec![],
        };
        let refusals = provenance_refusals(&a, &git_commit(), &report);
        assert!(!refusals.iter().any(|r| r.contains("inventory binaries")));
        assert!(!refusals.iter().any(|r| r.contains("source identity")));
    }

    #[test]
    fn an_empty_or_stale_artifact_is_a_defect_rather_than_a_silent_pass() {
        let base = std::env::temp_dir().join(format!("vltr_pkg_defect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let rel = base.join("release");
        fs::create_dir_all(&rel).unwrap();
        // Every inventory binary present, but one of them empty. An empty file
        // copies and hashes perfectly well, which is exactly why it needs a check.
        for name in BINARIES {
            let bytes: &[u8] = if *name == "miner" { b"" } else { b"fake" };
            fs::write(rel.join(exe(name)), bytes).unwrap();
        }
        let mut a = strict_args(rel.clone(), base.join("dist"), base.join("root"));
        a.allow_incomplete = true; // so package() still returns a Report to inspect
        let report = package(&a).unwrap();
        assert!(
            report.defects.iter().any(|d| d.contains("zero bytes")),
            "an empty artifact must be a defect: {:?}",
            report.defects
        );
        assert!(
            !report.packaged.contains(&exe("miner")),
            "an empty artifact must not be packaged"
        );

        // And a stale artifact: floor set past every file's mtime.
        let mut b = strict_args(rel.clone(), base.join("dist2"), base.join("root"));
        b.allow_incomplete = true;
        b.built_after = Some(u64::MAX / 2);
        let stale = package(&b).unwrap();
        assert!(
            stale.defects.iter().any(|d| d.contains("earlier build")),
            "an artifact older than the build floor must be a defect: {:?}",
            stale.defects
        );
        assert!(
            stale.packaged.is_empty(),
            "nothing should package when every artifact predates the floor"
        );
        let _ = fs::remove_dir_all(&base);
    }
    fn good_receipt() -> Receipt {
        Receipt {
            commit: "abc1234".to_string(),
            cargo_exit: 0,
            profile: "release".to_string(),
            target: "windows-x86_64".to_string(),
            features: vec![],
            artifacts: vec![(exe("node"), "aa".repeat(32))],
        }
    }

    #[test]
    fn a_receipt_binds_the_packaged_bytes_to_the_build_that_made_them() {
        // The measured hole this closes: staging an older commit's artifacts and
        // running `touch` on them made the packager exit 0 and attest the current
        // HEAD, while the packaged node.exe was the earlier build's. The mtime
        // floor cannot see that; a digest the build recorded can.
        let sums = vec![(exe("node"), "bb".repeat(32))];
        let bad = receipt_refusals(&good_receipt(), "abc1234", &sums, &[]);
        assert!(
            bad.iter()
                .any(|r| r.contains("does not match the build receipt")),
            "a digest that differs from the receipt must refuse: {bad:?}"
        );
    }

    #[test]
    fn a_receipt_from_a_failed_build_is_refused() {
        let mut r = good_receipt();
        r.cargo_exit = 101;
        let sums = vec![(exe("node"), "aa".repeat(32))];
        let bad = receipt_refusals(&r, "abc1234", &sums, &[]);
        assert!(
            bad.iter().any(|r| r.contains("cargo exit 101")),
            "a nonzero cargo exit must refuse: {bad:?}"
        );
    }

    #[test]
    fn a_receipt_for_another_commit_or_configuration_is_refused() {
        let sums = vec![(exe("node"), "aa".repeat(32))];

        let wrong_commit = receipt_refusals(&good_receipt(), "def5678", &sums, &[]);
        assert!(
            wrong_commit
                .iter()
                .any(|r| r.contains("written for commit"))
        );

        let mut r = good_receipt();
        r.profile = "debug".to_string();
        assert!(
            receipt_refusals(&r, "abc1234", &sums, &[])
                .iter()
                .any(|x| x.contains("debug profile") || x.contains("not release"))
        );

        let mut r = good_receipt();
        r.target = "linux-x86_64".to_string();
        assert!(
            receipt_refusals(&r, "abc1234", &sums, &[])
                .iter()
                .any(|x| x.contains("target linux-x86_64"))
        );

        // A feature set the package did not ask for is a different binary.
        let mut r = good_receipt();
        r.features = vec!["experimental-ap1".to_string()];
        assert!(
            receipt_refusals(&r, "abc1234", &sums, &[])
                .iter()
                .any(|x| x.contains("features"))
        );
    }

    #[test]
    fn an_artifact_absent_from_the_receipt_is_refused() {
        let sums = vec![(exe("miner"), "aa".repeat(32))];
        let bad = receipt_refusals(&good_receipt(), "abc1234", &sums, &[]);
        assert!(
            bad.iter().any(|r| r.contains("not in the build receipt")),
            "an artifact no build claims must refuse: {bad:?}"
        );
    }

    #[test]
    fn a_matching_receipt_raises_no_objection() {
        // The positive case, so the four tests above cannot pass by refusing
        // everything put in front of them.
        let sums = vec![(exe("node"), "aa".repeat(32))];
        let bad = receipt_refusals(&good_receipt(), "abc1234", &sums, &[]);
        assert!(
            bad.is_empty(),
            "a matching receipt must be accepted: {bad:?}"
        );
    }
}
