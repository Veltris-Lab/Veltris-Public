//! Build script for Veltris.
//!
//! Its only job is the optional CUDA path for the `gpu-miner` binary. It looks
//! for the CUDA toolkit (`nvcc`); if present it compiles the VeltrisHash CUDA
//! kernel (`cuda/veltrishash.cu`) into a static library, links it plus the CUDA
//! runtime, and enables the `cuda` cfg so `gpu-miner` compiles its GPU backend.
//!
//! If `nvcc` is **not** found (the common case on a machine without the CUDA
//! toolkit installed), this script prints a warning and does nothing else. The
//! whole workspace — every binary, the library, and all tests — still builds,
//! and `gpu-miner` runs on its CPU-fallback backend. **The build never fails
//! for lack of CUDA.** This is the graceful-fallback contract the phase spec
//! requires; a real GPU build happens on a machine with the toolkit.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    // Embed the current git short commit as a build identifier, so binaries can
    // report the exact source they were built from (explorer status bar,
    // `/health`). Falls back to "unknown" outside a git checkout. Re-run when
    // HEAD moves so the value stays fresh.
    println!("cargo:rustc-env=VELTRIS_GIT_COMMIT={}", git_commit());
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");

    // The `cuda` cfg is set below only when the toolkit is found; declare it so
    // the unexpected-cfg lint knows it is a real, expected cfg either way.
    println!("cargo:rustc-check-cfg=cfg(cuda)");

    // Only re-run when the kernel, this script, or the toolkit location change.
    println!("cargo:rerun-if-changed=cuda/veltrishash.cu");
    println!("cargo:rerun-if-changed=cuda/veltrishash.h");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CUDA_PATH");
    println!("cargo:rerun-if-env-changed=CUDA_HOME");
    println!("cargo:rerun-if-env-changed=VELTRIS_DISABLE_CUDA");
    println!("cargo:rerun-if-env-changed=VELTRIS_REQUIRE_CUDA");

    // An explicit escape hatch: `VELTRIS_DISABLE_CUDA=1` forces the CPU-only
    // build even on a CUDA machine (useful for CI parity and debugging).
    if std::env::var_os("VELTRIS_DISABLE_CUDA").is_some() {
        if require_cuda() {
            panic!("VELTRIS_REQUIRE_CUDA and VELTRIS_DISABLE_CUDA are both set; unset one of them");
        }
        println!(
            "cargo:warning=VELTRIS_DISABLE_CUDA set — gpu-miner will use the CPU fallback backend."
        );
        return;
    }

    // nvcc builds host code only for the machine it runs on, so the GPU backend
    // is built only for a native, CUDA-supported target. Anything else
    // (cross-compiling, MinGW, musl, other OSes) gets the CPU fallback.
    let msvc = match cuda_target() {
        Ok(msvc) => msvc,
        Err(reason) => {
            println!(
                "cargo:warning=CUDA backend not built: {reason} — gpu-miner will use the CPU \
                 fallback backend."
            );
            fallback(&reason, false);
            return;
        }
    };

    match locate_nvcc(msvc) {
        Some(toolkit) => build_cuda(&toolkit, msvc),
        None => {
            println!(
                "cargo:warning=CUDA toolkit (nvcc) not found — gpu-miner will build with the CPU \
                 fallback backend. Install the CUDA toolkit and rebuild for the GPU backend."
            );
            fallback("CUDA toolkit (nvcc) not found", false);
        }
    }
}

/// Whether `VELTRIS_REQUIRE_CUDA` asks for the CUDA backend or a build error.
fn require_cuda() -> bool {
    std::env::var_os("VELTRIS_REQUIRE_CUDA").is_some()
}

/// The CUDA backend was not built. With `VELTRIS_REQUIRE_CUDA` that is a build
/// error; otherwise the CPU fallback stands. `retry_on_path`: the failure may be
/// fixed by changing the build environment (MSVC's cl.exe missing from PATH, an
/// nvcc that cannot start), so a changed PATH probes again rather than keeping
/// the cached fallback. A successful CUDA build never tracks PATH.
fn fallback(reason: &str, retry_on_path: bool) {
    if retry_on_path {
        println!("cargo:rerun-if-env-changed=PATH");
    }
    if require_cuda() {
        panic!("VELTRIS_REQUIRE_CUDA is set, but the CUDA backend was not built: {reason}");
    }
    println!(
        "cargo:warning=Set VELTRIS_REQUIRE_CUDA=1 to make a missing CUDA backend a build error."
    );
}

/// Current git short commit, or "unknown" if git is unavailable / not a repo.
/// Used only as a human-facing build identifier — never a consensus input.
fn git_commit() -> String {
    Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Whether the CUDA backend can be built for this target: `Ok(msvc)` for a
/// native, CUDA-supported target, otherwise `Err(reason)`.
fn cuda_target() -> Result<bool, String> {
    let var = |k: &str| std::env::var(k).unwrap_or_default();
    let (host, target) = (var("HOST"), var("TARGET"));
    if host != target {
        return Err(format!(
            "cross-compiling from {host} to {target} (nvcc builds host code only for the \
             machine it runs on)"
        ));
    }
    let (os, env, arch) = (
        var("CARGO_CFG_TARGET_OS"),
        var("CARGO_CFG_TARGET_ENV"),
        var("CARGO_CFG_TARGET_ARCH"),
    );
    match (os.as_str(), env.as_str(), arch.as_str()) {
        ("windows", "msvc", "x86_64") => Ok(true),
        ("linux", "gnu", "x86_64" | "aarch64") => Ok(false),
        _ => Err(format!("{target} is not a CUDA toolkit platform")),
    }
}

/// A CUDA toolkit: the `nvcc` to run and the directory it is installed in
/// (`None` when that cannot be determined).
struct Toolkit {
    nvcc: PathBuf,
    root: Option<PathBuf>,
}

/// Find `nvcc` the way each platform installs it. The toolkit's own variables
/// come first — `CUDA_PATH` (set by the Windows installer), or on Linux
/// `CUDA_HOME` then `CUDA_PATH` — then `nvcc` on `PATH`, then, on Linux,
/// `/usr/local/cuda`. The runtime library is later taken from the same toolkit.
fn locate_nvcc(msvc: bool) -> Option<Toolkit> {
    let vars: &[&str] = if msvc {
        &["CUDA_PATH"]
    } else {
        &["CUDA_HOME", "CUDA_PATH"]
    };
    for root in vars
        .iter()
        .filter_map(|v| std::env::var_os(v))
        .map(PathBuf::from)
    {
        // `nvcc` on Windows is `nvcc.exe`; Command resolves the extension.
        let nvcc = root.join("bin").join("nvcc");
        if runs(&nvcc) {
            return Some(Toolkit {
                nvcc,
                root: Some(root),
            });
        }
    }
    if runs("nvcc") {
        // Its toolkit is the directory above the `bin/` it was found in.
        let exe = if msvc { "nvcc.exe" } else { "nvcc" };
        let root = std::env::var_os("PATH")
            .and_then(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join(exe))
                    .find(|p| p.is_file())
            })
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p))
            .and_then(|p| Some(p.parent()?.parent()?.to_path_buf()));
        return Some(Toolkit {
            nvcc: PathBuf::from("nvcc"),
            root,
        });
    }
    if !msvc {
        let root = PathBuf::from("/usr/local/cuda");
        let nvcc = root.join("bin").join("nvcc");
        if runs(&nvcc) {
            return Some(Toolkit {
                nvcc,
                root: Some(root),
            });
        }
    }
    None
}

/// Whether `nvcc --version` runs successfully.
fn runs(nvcc: impl AsRef<OsStr>) -> bool {
    Command::new(nvcc)
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// The toolkit's runtime-library directory for the target, if it exists.
/// `None` leaves cudart to the linker's default search path (distro packages).
fn cuda_lib_dir(root: &Path, msvc: bool) -> Option<PathBuf> {
    let candidates = if msvc {
        vec![root.join("lib").join("x64")]
    } else {
        let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
            Ok("aarch64") => "sbsa-linux",
            _ => "x86_64-linux",
        };
        vec![
            root.join("lib64"),
            root.join("targets").join(arch).join("lib"),
            root.join("lib"),
        ]
    };
    candidates.into_iter().find(|dir| dir.is_dir())
}

/// Compile the kernel to a static library and wire up linking + the `cuda` cfg.
/// Any failure here degrades to the CPU fallback rather than breaking the build,
/// so a half-installed toolkit never blocks the other binaries.
fn build_cuda(toolkit: &Toolkit, msvc: bool) {
    let out_dir = std::env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    let lib_name = if msvc {
        "veltrishash_cuda.lib"
    } else {
        "libveltrishash_cuda.a"
    };
    let lib_path = Path::new(&out_dir).join(lib_name);
    // Host-compiler flags. MSVC: the dynamic C runtime, as Rust links.
    // Linux: position-independent code, since Rust links PIE executables.
    let host_flags: &[&str] = if msvc {
        &["-Xcompiler", "/MD"]
    } else {
        &["-Xcompiler", "-fPIC"]
    };

    // `nvcc -lib` produces a static library directly (a .lib via MSVC's lib on
    // Windows, a .a via ar elsewhere). `-O3` for the kernel. `-arch` targets the
    // real GPU architectures we support: Ampere consumer (sm_86, RTX 30xx incl.
    // the 3060) and Ada (sm_89, RTX 40xx incl. the 4060), plus embedded PTX for
    // forward JIT. Pinning the arch avoids relying on nvcc's default, which
    // varies by toolkit version.
    let output = Command::new(&toolkit.nvcc)
        .args(["-lib", "-O3"])
        .args(host_flags)
        .args([
            "-gencode",
            "arch=compute_86,code=sm_86",
            "-gencode",
            "arch=compute_89,code=sm_89",
            "-gencode",
            "arch=compute_89,code=compute_89",
            "-o",
            lib_path.to_string_lossy().as_ref(),
            "cuda/veltrishash.cu",
        ])
        .output();

    let status = output.as_ref().map(|o| o.status);
    // Surface nvcc's own diagnostics so a compile failure is debuggable instead
    // of a silent fallback. Both streams: nvcc reports some fatal errors (such as
    // a missing host compiler) on stdout, and MSVC's cl.exe writes its errors there.
    if let Ok(o) = output.as_ref() {
        if !o.status.success() {
            let (stdout, stderr) = (
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr),
            );
            for (stream, text) in [("stdout", &stdout), ("stderr", &stderr)] {
                let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
                // The error is at the end; a long compile log would bury it.
                for line in &lines[lines.len().saturating_sub(40)..] {
                    println!("cargo:warning=nvcc {stream}: {line}");
                }
            }
            if msvc && (stdout.contains("cl.exe") || stderr.contains("cl.exe")) {
                println!(
                    "cargo:warning=nvcc needs MSVC's cl.exe on PATH: build from a \"Developer \
                     PowerShell for VS\" or an \"x64 Native Tools Command Prompt\"."
                );
            }
        }
    }

    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-search=native={out_dir}");
            println!("cargo:rustc-link-lib=static=veltrishash_cuda");
            // The CUDA runtime (cudart), from the toolkit that compiled the kernel.
            if let Some(libdir) = toolkit.root.as_deref().and_then(|r| cuda_lib_dir(r, msvc)) {
                println!(
                    "cargo:rustc-link-search=native={}",
                    libdir.to_string_lossy()
                );
            }
            println!("cargo:rustc-link-lib=dylib=cudart");
            // The kernel's host code uses the C++ runtime (std::mutex, operator
            // new). MSVC links it through /MD; on Linux it must be named.
            if !msvc {
                println!("cargo:rustc-link-lib=dylib=stdc++");
            }
            println!("cargo:rustc-cfg=cuda");
            println!(
                "cargo:warning=CUDA toolkit found — gpu-miner built with the CUDA GPU backend."
            );
        }
        Ok(s) => {
            println!(
                "cargo:warning=nvcc failed to compile cuda/veltrishash.cu (exit {s}); falling back \
                 to the CPU backend for gpu-miner."
            );
            fallback(&format!("nvcc failed ({s})"), true);
        }
        Err(err) => {
            println!(
                "cargo:warning=could not invoke nvcc ({err}); falling back to the CPU backend for \
                 gpu-miner."
            );
            fallback(&format!("could not invoke nvcc ({err})"), true);
        }
    }
}
