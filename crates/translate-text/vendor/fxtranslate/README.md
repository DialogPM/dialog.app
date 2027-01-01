# fxtranslate - An embeddable CPU-optimized translation engine running Firefox models

[Firefox uses high quality](https://support.mozilla.org/en-US/kb/website-translation), lightweight, CPU-only [translation models](https://mozilla.github.io/translations/firefox-models/) with a focus for on-device translations. This project is a Rust rewrite of the translations engine using the same [gemmology](https://github.com/mozilla/gemmology) matrix math library as Firefox. The `fxtranslate` crate is the underlying library, but there is also the [fxtranslate-cli](https://crates.io/crates/fxtranslate-cli) tool, which is a batteries-included command line tool that lets you download the Firefox models, and run them through either an interactive terminal, or through piping through stdout.

## Usage

Most likely you will want to use one of the packaged CLI versions of `fxtranslate`, as this crate is only the embedding library.

 * Rust - https://crates.io/crates/fxtranslate-cli
 * JavaScript, a Wasm port - https://www.npmjs.com/package/fxtranslate
 * Python, native bindings - https://pypi.org/project/fxtranslate

## Using the library

Add the engine as a dependency. The `net` feature pulls in model management plus a built-in HTTPS client, which is the quickest way to get translating:

```console
$ cargo add fxtranslate --features net
```

With `net` on, discovering the model in Remote Settings, downloading and hash-verifying it into a local cache, building the engine, and translating all happen in one call. This is a compile-checked doctest from the crate:

```rust,no_run
use fxtranslate::{cache::Cache, fetch::NetworkFetch, loader::load_engine};

let engine = load_engine(&NetworkFetch::new(), &Cache::locate(), "en", "es")?;
assert_eq!(engine.translate("The weather is nice today."), "El clima es agradable hoy.");
# Ok::<(), String>(())
```

If you'd rather manage the engine yourself, `loader::ensure_files` returns the verified on-disk model paths without building the engine, so you can hand them to `Engine::load`, which owns the weights, or `Engine::load_mmapped`, which uses less resident memory:

```rust,no_run
use fxtranslate::{cache::Cache, engine::Engine, fetch::NetworkFetch, loader::ensure_files};

let files = ensure_files(&NetworkFetch::new(), &Cache::locate(), "en", "es")?;
let engine = Engine::load_mmapped(&files.model, &files.src_vocab, &files.trg_vocab)?;
println!("{}", engine.translate("The weather is nice today."));
# Ok::<(), String>(())
```

`Cache::locate()` resolves the platform-native cache directory, such as `~/Library/Caches/fxtranslate/models` on macOS, with one subdirectory per `<src>-<trg>` pair; pass `Cache::with_root(path)` to keep models alongside your application instead.

The `net` feature is the batteries-included download path. If you already have the model files on disk, or want to bring your own HTTP stack, the download mechanics are all opt-in; see the feature table below.

Full API reference, including what each `ModelFiles` path is and the rest of `Engine`'s methods, is on [docs.rs/fxtranslate](https://docs.rs/fxtranslate).

### Cargo features

The inference engine is the default; model management is opt-in so a plain dependency, or a wasm build, stays lean.

| feature | adds |
|---|---|
| `fast`, the default | the native SIMD kernel where wired, aarch64 and x86_64, scalar fallback elsewhere, plus `mmap` |
| `portable` | forces the scalar kernel, no C++ toolchain needed |
| `mmap` | `Engine::load_mmapped`, model tensors are memory-mapped instead of owned heap copies |
| `download` | Remote Settings discovery, a verified local cache, and the `loader` convenience, behind a pluggable `fetch::Fetch` client |
| `net` | the built-in `fetch::NetworkFetch`, HTTPS via rustls; implies `download` |
| `icu-segmenter` | Unicode sentence segmentation for `Engine::translate_long`, so multi-sentence input is split per sentence instead of truncating |

An embedder that already has its own HTTP client, such as Firefox, can enable just `download` and implement `fetch::Fetch` over its own stack, reusing discovery and the verified cache without pulling in a TLS stack.

### Re-host the models: don't rely on Firefox's hosting

Model discovery resolves against Mozilla's Remote Settings, and the model attachments are served from Firefox's CDN. **That hosting is provisioned for Firefox, not for third-party traffic**, and neither the endpoints nor the availability of any particular model are a stable contract for downstream projects. If you ship `fxtranslate` in your own product, mirror the model files you depend on and serve them from infrastructure you control, then load them straight through `Engine::load`.

## Performance and memory

This engine is built to be embeddable in on-device environments where memory and CPU performance are at a premium: on the same 28.4 MiB en→ru model it lands within ~4% of native marian's throughput at about half the memory, and two off-by-default features, `threads` and `gemm-threads`, add CPU parallelism on top of that. See [benchmarks.md](https://github.com/gregtatum/translations/blob/inference-rs/inference-rs/benchmarks.md) for the full numbers, the threading breakdown, and how this engine was built.

To see how the model itself works, including the Transformer encoder, the SSRU decoder, and the quantized int8 kernels, read [architecture.md](https://github.com/gregtatum/translations/blob/inference-rs/inference-rs/architecture.md).

## Changelog

See [CHANGELOG.md](https://github.com/gregtatum/translations/blob/inference-rs/inference-rs/CHANGELOG.md) for the release history.

## Acknowledgements

 * [Firefox Translations](https://github.com/mozilla/translations) - The project this work was based off of.
 * [Project Bergamot](https://browser.mt/) for the overall translations recipe, CPU optimized models, and kicking all of this off.
 * [Marian](https://github.com/marian-nmt/marian-dev/) for the model training and reference inference implementation.
 * [OPUS - Open Parallel Corpora](https://opus.nlpl.eu/) for collecting and unifying so many parallel and monolingual datasets.
 * [No Language Left Behind](https://arxiv.org/abs/2207.04672) for the largest collection of diverse web-scaped training data.
 * [Bicleaner AI](https://github.com/bitextor/bicleaner-ai) for the ability to clean the data for higher quality models.
 * Plus many more folks in the Firefox, translations, and researcher community!

## License

MPL-2.0 from [Firefox Translations](https://github.com/mozilla/translations)
