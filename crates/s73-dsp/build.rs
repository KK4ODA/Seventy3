//! Compiles the vendored C code: libspecbleach (NR4) with Seventy3's small
//! shim, and RNNoise (NR3). The sources live in `third_party/` at the
//! repository root.

use std::path::{Path, PathBuf};

fn c_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            c_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "c") {
            out.push(p);
        }
    }
}

fn main() {
    let root = Path::new("../../third_party/libspecbleach");
    println!("cargo:rerun-if-changed=../../third_party/libspecbleach");
    println!("cargo:rerun-if-changed=src/nr4_shim.c");

    let target = std::env::var("TARGET").unwrap_or_default();
    let msvc = target.contains("msvc");
    let x86 = target.starts_with("x86_64") || target.starts_with("i686") || target.starts_with("i586");

    let mut files = Vec::new();
    c_files(&root.join("src"), &mut files);
    // The AVX kernel needs its own compiler flags (below).
    let avx_file = root.join("src/shared/denoiser_logic/processing/nlm_filter_avx.c");
    files.retain(|f| f != &avx_file);
    files.push(root.join("thirdparty/pffft/src/pffft.c"));
    files.push(root.join("thirdparty/pffft/src/pffft_common.c"));
    files.push(PathBuf::from("src/nr4_shim.c"));

    let configure = |b: &mut cc::Build| {
        b.include(root.join("include"))
            .include(root.join("src"))
            .include(root.join("thirdparty/pffft/include"))
            .include(root.join("thirdparty/pffft/src"))
            .define("SPECBLEACH_STATIC", None)
            .define("PFFFT_STATIC_DEFINE", None)
            .warnings(false)
            // Vendored code: don't relay its notes (PFFFT announces its
            // SIMD flavour with #pragma message) as cargo warnings.
            .cargo_warnings(false)
            // Real-time audio: optimise even in debug builds.
            .opt_level(2);
        if msvc {
            b.flag("/std:c17").flag("/experimental:c11atomics");
        } else {
            b.flag("-std=gnu17");
        }
        if target.contains("apple") {
            // `__builtin_cpu_supports` needs clang's runtime (`___cpu_model`),
            // which Rust's macOS link line doesn't include. It only picks the
            // NLM smoother's AVX kernel, and Seventy3 doesn't use that
            // smoother: take the generic path.
            b.define("__builtin_cpu_supports(x)", Some("0"));
        }
    };

    let mut lib = cc::Build::new();
    configure(&mut lib);
    lib.files(&files);
    lib.compile("specbleach");

    // GCC/Clang builds dispatch to the AVX kernel at run time when the CPU
    // has AVX; MSVC builds use the generic path only.
    if !msvc && x86 {
        let mut avx = cc::Build::new();
        configure(&mut avx);
        avx.file(&avx_file).flag("-mavx");
        avx.compile("specbleach_avx");
    }

    build_rnnoise(msvc);

    if !target.contains("windows") {
        println!("cargo:rustc-link-lib=pthread");
        println!("cargo:rustc-link-lib=m");
    }
}

/// RNNoise 0.2 (NR3), the same code and model as Thetis's NR3. Built with
/// USE_WEIGHTS_FILE: the model is loaded from model/rnnoise_weights_large.bin
/// at run time instead of being compiled in (78 MB of C), and with
/// DISABLE_DEBUG_FLOAT, as Thetis builds it.
fn build_rnnoise(msvc: bool) {
    let root = PathBuf::from("../../third_party/rnnoise");
    println!("cargo:rerun-if-changed={}", root.display());
    let files = [
        "celt_lpc.c",
        "denoise.c",
        "kiss_fft.c",
        "nnet.c",
        "nnet_default.c",
        "parse_lpcnet_weights.c",
        "pitch.c",
        "rnn.c",
        "rnnoise_data.c",
        "rnnoise_tables.c",
    ];
    let mut b = cc::Build::new();
    b.include(root.join("include"))
        .include(root.join("src"))
        .define("USE_WEIGHTS_FILE", None)
        .define("DISABLE_DEBUG_FLOAT", None)
        .warnings(false)
        .cargo_warnings(false)
        .opt_level(2);
    if !msvc {
        b.flag("-std=gnu11");
    }
    for f in files {
        b.file(root.join("src").join(f));
    }
    b.compile("rnnoise");
}
