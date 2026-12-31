//! Compiles the C layer and links it with the media libraries, which `native/build.sh` makes in advance.
use std::env;
use std::path::PathBuf;

fn main() {
    let here = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("cargo sets this"));
    let native = env::var("SKIPMARK_NATIVE").map(PathBuf::from).unwrap_or_else(|_| here.join("native").join("out"));
    println!("cargo:rerun-if-env-changed=SKIPMARK_NATIVE");
    println!("cargo:rerun-if-changed=native/media.c");
    println!("cargo:rerun-if-changed=native/text.c");
    println!("cargo:rerun-if-changed={}", native.join("lib").display());
    assert!(native.join("lib").join("libavcodec.a").is_file(), "the media libraries are missing: run native/build.sh first ({})", native.display());
    cc::Build::new()
        .file("native/media.c")
        .file("native/text.c")
        .flag("-isystem")
        .flag(native.join("include"))
        .define("CHROMAPRINT_NODLL", None)
        .std("gnu11")
        .opt_level(2)
        // The times in a damaged file can be anything: one that gets too large begins anew.
        .flag("-fwrapv")
        .warnings(true)
        .extra_warnings(true)
        .compile("sm_media");
    println!("cargo:rustc-link-search=native={}", native.join("lib").display());
    for name in ["avfilter", "avformat", "avcodec", "swscale", "swresample", "avutil", "chromaprint", "fftw3f", "dav1d", "jpeg", "z"] {
        println!("cargo:rustc-link-lib=static={name}");
    }
    let compiler = cc::Build::new().cpp(true).get_compiler();
    let said = compiler.to_command().arg("-print-file-name=libstdc++.a").output().expect("the C++ compiler runs");
    let library = PathBuf::from(String::from_utf8_lossy(&said.stdout).trim());
    if let Some(folder) = library.parent().filter(|_| library.is_file()) {
        println!("cargo:rustc-link-search=native={}", folder.display());
    }
    println!("cargo:rustc-link-lib=static=stdc++");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for name in ["ole32", "user32", "bcrypt", "secur32", "ws2_32", "uuid", "strmiids", "mfuuid", "shlwapi", "dxgi"] {
            println!("cargo:rustc-link-lib={name}");
        }
    } else {
        for name in ["m", "pthread", "dl"] {
            println!("cargo:rustc-link-lib={name}");
        }
    }
}
