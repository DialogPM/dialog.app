// Compiles the int8 matrix kernels (src/gemmology_shim.cpp), several times over: once for each
// instruction set worth having on the target. Which one runs is decided at run time by what the
// processor has (src/gemm.rs), never assumed here.
//
//   aarch64: i8mm, and plain NEON, which every 64-bit ARM processor has
//   x86_64:  AVX2, and SSSE3; a processor with neither uses the scalar kernel
//
// On these two architectures a kernel that does not compile is an error: the scalar kernel is
// many times slower, and a build must not end up with it unnoticed. FXTRANSLATE_ALLOW_SCALAR
// lets such a build through, with a warning. FXTRANSLATE_REQUIRE_SIMD asks for the error on every
// architecture. Others (32-bit ARM) have no kernel here and use the scalar one.

use std::path::PathBuf;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(gemmology_simd)");
    println!("cargo::rustc-check-cfg=cfg(fast_gemm)");
    println!("cargo:rerun-if-env-changed=FXTRANSLATE_REQUIRE_SIMD");
    println!("cargo:rerun-if-env-changed=FXTRANSLATE_ALLOW_SCALAR");
    println!("cargo:rerun-if-changed=src/gemmology_shim.cpp");
    println!("cargo:rerun-if-changed=vendor");
    if std::env::var_os("CARGO_FEATURE_GEMMOLOGY").is_none() {
        return;
    }

    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    // The name of each kernel (its suffix in the shim) and the compiler flags it needs.
    let kernels: &[(&str, &[&str])] = match (arch.as_str(), msvc) {
        ("aarch64", _) => &[("i8mm", &["-march=armv8.4-a+i8mm"]), ("neon", &["-march=armv8-a"])],
        ("x86_64", false) => &[("avx2", &["-mavx2"]), ("ssse3", &["-mssse3"])],
        // This compiler always allows SSE2 and SSSE3 but defines neither name, and gemmology.h
        // looks for both: the SSSE3 kernel is built on what the header has for SSE2.
        ("x86_64", true) => &[("avx2", &["/arch:AVX2"]), ("ssse3", &["/D__SSE2__", "/D__SSSE3__"])],
        _ => {
            assert!(std::env::var_os("FXTRANSLATE_REQUIRE_SIMD").is_none(), "fxtranslate: there is no SIMD kernel for {arch}");
            return;
        }
    };

    let vendor = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("vendor");
    for (name, flags) in kernels {
        let built = cc::Build::new()
            .cpp(true)
            .warnings(false)
            // Only headers of the C++ library are used.
            .cpp_link_stdlib(None)
            .flag_if_supported("-fno-exceptions")
            .flag_if_supported("-fno-rtti")
            .std("c++17")
            .flags(*flags)
            .define("FXT_SUFFIX", format!("_{name}").as_str())
            .define(&format!("FXT_GEMM_{}", name.to_uppercase()), None)
            // The headers are compiled for each kernel under names of its own: the linker keeps one
            // copy of an inline function, and it could be the one with the newer instructions.
            .define("xsimd", format!("xsimd_{name}").as_str())
            .define("gemmology", format!("gemmology_{name}").as_str())
            .opt_level(3)
            .include(vendor.join("gemmology"))
            .include(vendor.join("xsimd/include"))
            .file("src/gemmology_shim.cpp")
            .try_compile(&format!("fxtranslate_{name}"));
        if let Err(e) = built {
            let allowed = std::env::var_os("FXTRANSLATE_ALLOW_SCALAR").is_some() && std::env::var_os("FXTRANSLATE_REQUIRE_SIMD").is_none();
            assert!(allowed, "fxtranslate: the {name} kernel did not compile ({e})");
            println!("cargo::warning=fxtranslate: the {name} kernel did not compile ({e}): using the scalar one");
            return;
        }
    }
    println!("cargo::rustc-cfg=gemmology_simd");
    println!("cargo::rustc-cfg=fast_gemm");
}
