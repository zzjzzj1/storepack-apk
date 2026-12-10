# Third-party software

StorePack APK is distributed under the [MIT license](LICENSE). Each dependency retains its own copyright and license terms. The release archives include an inventory and license texts in `licenses/`.

| Component | Role | License options |
| --- | --- | --- |
| [Zstandard](https://github.com/facebook/zstd) 1.5.7 | Bundled native compressor and decoder | BSD-3-Clause or GPL-2.0. The release uses the BSD option. |
| [zstd](https://github.com/gyscos/zstd-rs), zstd-safe, zstd-sys | Rust bindings to Zstandard | See the individual crate notices and bundled native license. |
| [Rayon](https://github.com/rayon-rs/rayon) | Bounded parallel packet processing | MIT or Apache-2.0 |
| [memmap2](https://github.com/RazrFalcon/memmap2-rs) | Anonymous packet buffers | MIT or Apache-2.0 |
| [tempfile](https://github.com/Stebalien/tempfile) | CLI output staging and legacy-format staging | MIT or Apache-2.0 |

Dependency versions and registry checksums are pinned in [Cargo.lock](Cargo.lock). The [release packaging script](scripts/package.py) collects upstream license files from the resolved dependency sources, including the embedded Zstandard license, Rust standard-library credits and the Linux musl notice where applicable.
