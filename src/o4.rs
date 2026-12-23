//! O4 is a file layout. A complete entry in the directory owns one independent
//! Brotli stream of O3 records and a disjoint set of output ranges.
mod brotli;
mod directory;
mod replay;
mod split;
pub use split::O4Part;

pub(crate) use brotli::compress;
pub(crate) use directory::encode_index;
pub use directory::{O4Group, O4Index};
pub(crate) use replay::{eof, Pool};

/// Outer mode. This single envelope owns the whole archive.
pub(crate) const MODE: u8 = 73;
pub(crate) const MAX_GROUPS: usize = 4096;
pub(crate) const MAX_RECORDS: usize = 32768;
pub(crate) const MAX_GROUP_BYTES: usize = 192 << 20;
pub(crate) const INDEX_BUDGET: usize = 2 << 20;
// The input buffer is included. Neither reservation may borrow from the other.
// Standard Brotli (lgwin <= 24) may need more than 18 MiB with its
// Huffman tables. Count its full working set, including the 128 KiB input.
pub(crate) const DECODER_BUDGET: usize = 19 << 20;
pub(crate) const SLOT_BUDGET: usize = DECODER_BUDGET + crate::MIN_BUFFER_BUDGET;

/// Automatic O4 in-flight budget. Four independent decoders and four
/// maximum-size replay records, plus the directory shared by all workers.
pub const O4_BUFFER_BUDGET: usize = INDEX_BUDGET + 4 * SLOT_BUDGET;

/// Server policy. The file decoder obtains the actual layout from the directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum O4Layout {
    /// Compare complete archives, including the offset table. Ties keep APK order.
    #[default]
    Auto,
    /// Keep record order, omitting the per-record offset table.
    Original,
    /// Use the similarity order without also encoding the original candidate.
    Reordered,
}

/// Settings for O4. The target refers to uncompressed, transformed records,
/// not the size of the APK, the download, or the decoder's memory allowance.
#[derive(Clone, Copy, Debug)]
pub struct O4Options {
    /// Brotli quality in 0..=11.
    pub quality: u32,
    /// Approximate bytes per independent stream. Must be in 1..=128 MiB.
    pub group_bytes: usize,
    pub layout: O4Layout,
}

impl Default for O4Options {
    fn default() -> Self {
        Self {
            quality: 11,
            group_bytes: 56 << 20,
            layout: O4Layout::Auto,
        }
    }
}
