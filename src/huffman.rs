use crate::bytes::{invalid, Bits, Result, Writer};
use std::sync::OnceLock;

#[derive(Clone, Copy, Default)]
pub(crate) struct Code {
    pub bits: u16,
    pub len: u8,
}

pub(crate) struct Book<const N: usize>(pub [Code; N]);
impl<const N: usize> Book<N> {
    pub fn from_lengths(lens: &[u8]) -> Result<Self> {
        if lens.len() > N {
            return Err(invalid("too many Huffman symbols"));
        }
        let mut counts = [0u16; 16];
        for &n in lens {
            if n > 15 {
                return Err(invalid("Huffman code is too long"));
            }
            if n != 0 {
                counts[n as usize] += 1;
            }
        }
        let mut next = [0u16; 16];
        for n in 1..=15 {
            next[n] = (next[n - 1] + counts[n - 1]) << 1;
            if u32::from(next[n]) + u32::from(counts[n]) > 1u32 << n {
                return Err(invalid("oversubscribed Huffman tree"));
            }
        }
        let mut table = [Code::default(); N];
        for (symbol, &len) in lens.iter().enumerate() {
            if len != 0 {
                let code = &mut next[len as usize];
                table[symbol] = Code {
                    bits: code.reverse_bits() >> (16 - len),
                    len,
                };
                *code += 1;
            }
        }
        Ok(Self(table))
    }
    #[inline]
    pub fn code(&self, symbol: usize) -> Result<Code> {
        let c = self.0[symbol];
        if c.len == 0 {
            return Err(invalid("symbol absent from original Huffman tree"));
        }
        Ok(c)
    }
    #[inline(always)]
    pub fn write(&self, w: &mut Writer<'_>, symbol: usize) -> Result<()> {
        let c = self.code(symbol)?;
        w.put(u32::from(c.bits), c.len)
    }
}

// A 9-bit primary table covers short codes in one lookup. Only used long-code
// prefixes allocate a secondary table, up to another 6 bits.
#[derive(Clone, Copy, Default)]
struct Slot {
    value: u16,
    len: u8,
    sub: u8,
}
pub(crate) struct Lookup {
    root: Vec<Slot>,
    tails: Vec<Slot>,
    root_bits: u8,
}
impl Lookup {
    pub fn new<const N: usize>(book: &Book<N>) -> Self {
        let root_bits = book.0.iter().map(|c| c.len).max().unwrap_or(0).clamp(1, 9);
        let mut root = vec![Slot::default(); 1 << root_bits];
        let mask = root.len() - 1;
        for c in book.0.iter().filter(|c| c.len > root_bits) {
            let slot = &mut root[usize::from(c.bits) & mask];
            slot.sub = slot.sub.max(c.len - root_bits);
        }
        let mut size = 0;
        for slot in root.iter_mut().filter(|s| s.sub != 0) {
            slot.value = size as u16;
            size += 1usize << slot.sub;
        }
        let mut tails = vec![Slot::default(); size];
        for (sym, c) in book.0.iter().enumerate().filter(|(_, c)| c.len != 0) {
            let leaf = Slot {
                value: sym as u16,
                len: c.len,
                sub: 0,
            };
            if c.len <= root_bits {
                for slot in root.iter_mut().skip(c.bits as usize).step_by(1 << c.len) {
                    *slot = leaf;
                }
            } else {
                let base = root[usize::from(c.bits) & mask];
                let start = usize::from(base.value);
                let slice = &mut tails[start..start + (1usize << base.sub)];
                for slot in slice
                    .iter_mut()
                    .skip(usize::from(c.bits >> root_bits))
                    .step_by(1 << (c.len - root_bits))
                {
                    *slot = leaf;
                }
            }
        }
        Self {
            root,
            tails,
            root_bits,
        }
    }
    #[inline]
    pub fn read(&self, r: &mut Bits<'_>) -> Result<usize> {
        let bits = r.peek() as usize;
        let mut slot = self.root[bits & (self.root.len() - 1)];
        if slot.sub != 0 {
            slot = self.tails
                [usize::from(slot.value) + ((bits >> self.root_bits) & ((1usize << slot.sub) - 1))];
        }
        if slot.len == 0 {
            return Err(invalid("undefined Huffman code"));
        }
        r.advance(slot.len)?;
        Ok(slot.value as usize)
    }
}

pub(crate) struct Trees {
    pub ll: Book<288>,
    pub dd: Book<32>,
}
pub(crate) struct Lookups {
    pub ll: Lookup,
    pub dd: Lookup,
}
impl Trees {
    pub fn new(ll: &[u8], dd: &[u8]) -> Result<Self> {
        if ll.get(256).copied().unwrap_or(0) == 0 {
            return Err(invalid("missing end-of-block symbol"));
        }
        Ok(Self {
            ll: Book::from_lengths(ll)?,
            dd: Book::from_lengths(dd)?,
        })
    }
    pub fn lookups(&self) -> Lookups {
        Lookups {
            ll: Lookup::new(&self.ll),
            dd: Lookup::new(&self.dd),
        }
    }
}
pub(crate) fn fixed() -> &'static Trees {
    static FIXED: OnceLock<Trees> = OnceLock::new();
    FIXED.get_or_init(|| {
        let mut ll = [8; 288];
        ll[144..256].fill(9);
        ll[256..280].fill(7);
        Trees::new(&ll, &[5; 32]).unwrap()
    })
}
pub(crate) fn fixed_lookups() -> &'static Lookups {
    static DEC: OnceLock<Lookups> = OnceLock::new();
    DEC.get_or_init(|| fixed().lookups())
}
