# Third-party software

StorePack APK is distributed under the [MIT license](LICENSE). Each dependency retains its own copyright and license terms. The release archives include an inventory and license texts in `licenses/`.

| Component | Role | License options |
| --- | --- | --- |
| [Zstandard](https://github.com/facebook/zstd) 1.5.7 | Bundled native compressor and decoder | BSD-3-Clause or GPL-2.0. The release uses the BSD option. |
| [zstd](https://github.com/gyscos/zstd-rs), zstd-safe, zstd-sys | Rust bindings to Zstandard | See the individual crate notices and bundled native license. |
| [Brotli](https://github.com/google/brotli) 1.2.1 | Independent O4 group streams | MIT |
| [brotlic-sys](https://github.com/stefan-zander/brotlic) | Rust bindings to Brotli | MIT or Apache-2.0 |
| [libsais](https://github.com/IlyaGrebnov/libsais) 2.10.4 | Suffix arrays for O4 packing | Apache-2.0 |
| [libsais-sys](https://github.com/feldroop/libsais-rs) | Rust bindings to libsais | MIT or Apache-2.0 |
| [rand_mt](https://github.com/artichoke/rand_mt) | Deterministic candidate order search during packing | MIT or Apache-2.0 |
| [crc32fast](https://github.com/srijs/rust-crc32fast) | O4 group and output checksums | MIT or Apache-2.0 |
| [Rayon](https://github.com/rayon-rs/rayon) | Bounded parallel packet processing | MIT or Apache-2.0 |
| [memmap2](https://github.com/RazrFalcon/memmap2-rs) | Anonymous packet buffers | MIT or Apache-2.0 |
| [tempfile](https://github.com/Stebalien/tempfile) | CLI and Android SDK file output | MIT or Apache-2.0 |
| [zstd-jni](https://github.com/luben/zstd-jni) 1.5.7-12 | Android demo and benchmark baseline only | [BSD-2-Clause](android/demo/src/main/resources/META-INF/storepack-demo/zstd-jni-LICENSE.txt) |

Dependency versions and registry checksums are pinned in [Cargo.lock](Cargo.lock). The [release packaging script](scripts/package.py) collects upstream license files from the resolved dependency sources, including the embedded Zstandard, Brotli and libsais licenses, Rust standard-library credits and the Linux musl notice where applicable.

The [Android AAR](android/README.md) includes dependency notices in `META-INF/storepack/NOTICE.txt` inside `classes.jar` and Rust library credits in `META-INF/storepack/Rust-COPYRIGHT-library.html`. The demo includes the zstd-jni license under `META-INF/storepack-demo/`.

The [O2 design references](docs/o2.md#开源实现与参考资料) cover DEX and ELF formats, bytecode transforms, branch filters and DEFLATE reconstruction. The dependency inventory lists the software included in each binary distribution.

## Test data

The [DEFLATE verification script](tests/deflate/README.md) fetches pinned test inputs from preflate-rs, Wuffs, Go, zlib-rs and zlib. Each input remains subject to the terms of its upstream project. The repository and CLI archives omit the downloaded corpora and third-party Android packages. The [Android benchmark](benchmarks/android/README.md) includes file identifiers, checksums and measurements for reproducibility.
