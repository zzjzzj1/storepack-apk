//! Server-only search. Every candidate describes the original compressed bytes.
use crate::bytes::{invalid, var, Result};
use crate::deflate::{self, Fragment};
use crate::packet::{self, Info, MAX_OUTPUT, MAX_PLAN, TARGET};
use crate::{format, structured, tokens, zip, Optimization, PackStats};
use rayon::{prelude::*, ThreadPool};
use std::ops::Range;

pub(crate) mod o3;

#[derive(Clone)]
enum Piece {
    Copy(usize),
    Deflate(usize, Fragment),
}
#[derive(Clone)]
struct Group {
    start: usize,
    end: usize,
    estimate: usize,
    pieces: Vec<Piece>,
    stored: bool,
    dedicated: Option<Encoded>,
}
struct Builder {
    groups: Vec<Group>,
    current: Group,
}
impl Group {
    fn at(start: usize) -> Self {
        Self {
            start,
            end: start,
            estimate: 0,
            pieces: Vec::new(),
            stored: false,
            dedicated: None,
        }
    }
}
impl Builder {
    fn flush(&mut self) {
        if self.current.start != self.current.end {
            let end = self.current.end;
            self.groups
                .push(std::mem::replace(&mut self.current, Group::at(end)));
        }
    }
    fn add(&mut self, n: usize, estimate: usize, p: Piece) {
        if self.current.end - self.current.start + n > TARGET
            || self.current.estimate + estimate + format::TABLE_BYTES > MAX_PLAN
        {
            self.flush();
        }
        self.current.end += n;
        self.current.estimate += estimate;
        self.current.pieces.push(p);
    }
    fn raw(&mut self, mut n: usize) {
        while n != 0 {
            let k = n.min(MAX_OUTPUT);
            self.add(k, k + 8, Piece::Copy(k));
            n -= k;
        }
    }
    fn stored(&mut self, len: usize, chunk: bool) {
        self.flush();
        let end = self.current.start + len;
        let step = if chunk { packet::STORED_CHUNK } else { len };
        while self.current.start < end {
            self.current.end = self.current.start + step.min(end - self.current.start);
            self.current.stored = true;
            self.flush();
        }
    }
    fn dedicated(&mut self, id: usize, best: Candidate) {
        self.flush();
        self.current.end += best.info.output;
        let entries = if matches!(best.info.mode, 0 | packet::STORED) {
            Vec::new()
        } else {
            vec![id]
        };
        self.current.dedicated = Some(Encoded { best, entries });
        self.flush();
    }
    fn fragment(&mut self, entry: usize, f: Fragment) {
        let n = f.range.len();
        let estimate = 16 + f.columns.sizes().iter().sum::<usize>();
        if n > MAX_OUTPUT || estimate + format::TABLE_BYTES > MAX_PLAN {
            self.raw(n);
        } else {
            self.add(n, estimate, Piece::Deflate(entry, f));
        }
    }
}

#[derive(Clone)]
struct Candidate {
    info: Info,
    frame: Vec<u8>,
}
impl Candidate {
    fn wire_len(&self) -> usize {
        self.info.header_len() + self.frame.len()
    }

    fn encode(
        z: &mut zstd::bulk::Compressor<'_>,
        mode: u8,
        output: usize,
        body: &[u8],
    ) -> Result<Self> {
        let frame = z.compress(body)?;
        Ok(Self {
            info: Info {
                mode,
                output,
                plan: body.len(),
                compressed: frame.len(),
                plain: 0,
                corrections: 0,
            },
            frame,
        })
    }
    fn consider(
        &mut self,
        z: &mut zstd::bulk::Compressor<'_>,
        mode: u8,
        body: &[u8],
    ) -> Result<()> {
        if body.len() <= MAX_PLAN {
            let alt = Self::encode(z, mode, self.info.output, body)?;
            if alt.frame.len() < self.frame.len() {
                *self = alt;
            }
        }
        Ok(())
    }
}
#[derive(Clone)]
struct Encoded {
    best: Candidate,
    entries: Vec<usize>,
}

// Each selected ZIP entry owns a single frame. Only its inner replay
// records are subdivided when the complete layout exceeds a client limit.
const STREAM_TARGET: usize = 4 << 20;

fn direct_entry(z: &mut zstd::bulk::Compressor<'_>, src: &[u8]) -> Result<Candidate> {
    let mode = if src.len() > MAX_OUTPUT {
        packet::STORED
    } else {
        0
    };
    Candidate::encode(z, mode, src.len(), src)
}

fn structured_entry<const DUAL: bool>(
    entry: &zip::Entry,
    raw: &[u8],
    level: i32,
) -> Result<Candidate> {
    let mut z = zstd::bulk::Compressor::new(level)?;
    z.include_checksum(true)?;
    let single =
        entry.expanded <= packet::MAX_PLAIN as u64 && (entry.stored || raw.len() <= MAX_OUTPUT);
    if !single {
        z.window_log(packet::streamed::WINDOW_LOG)?;
    }
    let try_layout = |z: &mut zstd::bulk::Compressor<'_>| -> Result<Candidate> {
        let kind = entry.kind.ok_or_else(|| invalid("missing entry kind"))?;
        if entry.expanded > u32::MAX as u64 || entry.expanded > isize::MAX as u64 {
            return Err(invalid("entry outside structured address space"));
        }
        if single {
            if let Some(candidate) = prepare_structured::<DUAL>(entry, raw, kind, z, false)? {
                return Ok(candidate);
            }
            z.window_log(packet::streamed::WINDOW_LOG)?;
        }
        prepare_structured::<DUAL>(entry, raw, kind, z, true)?
            .ok_or_else(|| invalid("invalid stream record size"))
    };
    // Unsupported layouts and unusual machine types still get one direct
    // Zstd frame. The ZIP payload is never rewritten by a standard deflater.
    match try_layout(&mut z) {
        Ok(candidate) => Ok(candidate),
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => direct_entry(&mut z, raw),
        Err(err) => Err(err),
    }
}

// Verify the actual bounded-memory client path, including the Zstd frame
// checksum, before admitting a new representation into a signed APK.
struct Compare<'a>(&'a [u8]);
impl std::io::Write for Compare<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or_else(|| invalid("structured replay differs from ZIP payload"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

// Keep the best structural transform fixed while comparing match predictors.
// A direct frame has no selected layout, so try the existing layouts once
// with the alternate corrections before giving up on prediction.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Operands {
    Original,
    Dex,
    Arm(u8),
}

// Compare the two correction streams on the same operand layout. Once a
// layout has been selected the new predictor costs only one extra Zstd
// compression. Large entries compare whole frames, never compressed slices.
struct Layouts<'a> {
    kind: structured::Kind,
    dex: Option<&'a [u8]>,
}

impl Layouts<'_> {
    fn encode(
        &self,
        z: &mut zstd::bulk::Compressor<'_>,
        info: Info,
        body: &[u8],
        selected: Option<Operands>,
    ) -> Result<Option<(Candidate, Operands)>> {
        use structured::arm::{split_operands, PROFILES};
        let mut best: Option<(Candidate, Operands)> = None;
        let mut consider = |choice, plan: &[u8]| -> Result<bool> {
            if info.mode != packet::STREAMED && plan.len() > MAX_PLAN {
                return Ok(false);
            }
            let mut other = Candidate::encode(z, info.mode, info.output, plan)?;
            other.info.plain = info.plain;
            other.info.corrections = info.corrections;
            if info.mode != packet::STREAMED && !other.info.fits_structured() {
                return Ok(false);
            }
            if best
                .as_ref()
                .is_none_or(|(old, _)| other.wire_len() < old.wire_len())
            {
                best = Some((other, choice));
            }
            Ok(true)
        };
        // The unsplit representation determines packet eligibility.
        if selected.is_none_or(|v| v == Operands::Original) && !consider(Operands::Original, body)?
        {
            return Ok(None);
        }
        if let Some(split) = self.dex {
            if selected.is_none_or(|v| v == Operands::Dex)
                && split != &body[info.corrections..]
                && info.corrections + split.len() <= MAX_PLAN
            {
                let mut plan = body[..info.corrections].to_vec();
                plan.extend_from_slice(split);
                consider(Operands::Dex, &plan)?;
            }
        } else if self.kind == structured::Kind::Arm64 {
            for &profile in PROFILES {
                if selected.is_some_and(|v| v != Operands::Arm(profile)) {
                    continue;
                }
                let alternate = if info.mode == packet::STREAMED {
                    packet::streamed::map_records(body, |record, corrections| {
                        split_operands(record, corrections, profile)
                    })?
                } else {
                    split_operands(body, info.corrections, profile)?
                };
                if let Some(plan) = alternate {
                    consider(Operands::Arm(profile), &plan)?;
                }
            }
        }
        Ok(best)
    }

    fn choose(
        &self,
        z: &mut zstd::bulk::Compressor<'_>,
        src: &[u8],
        direct: Candidate,
        info: Info,
        body: &[u8],
        context: Option<(&[u8], usize)>,
    ) -> Result<Option<Candidate>> {
        let Some((original, layout)) = self.encode(z, info, body, None)? else {
            return Ok(None);
        };
        let mut alternative = None;
        if let Some((bytes, corrections)) = context {
            let selected = (original.wire_len() < direct.wire_len()).then_some(layout);
            let updated = Info {
                corrections,
                plan: bytes.len(),
                ..info
            };
            alternative = self.encode(z, updated, bytes, selected)?.map(|(c, _)| c);
        }
        original.finish_entry(alternative, direct, src).map(Some)
    }
}

impl Candidate {
    // Compare wire bytes, including the outer header, and round-trip only
    // the winner. An invalid representation must never displace a valid one.
    fn finish_entry(self, alt: Option<Self>, direct: Self, src: &[u8]) -> Result<Self> {
        if let Some(other) = alt {
            if other.wire_len() < self.wire_len().min(direct.wire_len()) {
                match other.verify(src) {
                    Ok(()) => return Ok(other),
                    Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {}
                    Err(e) => return Err(e),
                }
            }
        }
        if self.wire_len() >= direct.wire_len() {
            return Ok(direct);
        }
        self.verify(src)?;
        Ok(self)
    }

    fn verify(&self, original: &[u8]) -> Result<()> {
        let mut check = Compare(original);
        self.info
            .transfer_inner::<true>(&mut self.frame.as_slice(), &mut check)?;
        if !check.0.is_empty() {
            return Err(invalid("short structured replay"));
        }
        Ok(())
    }
}

fn prepare_structured<const DUAL: bool>(
    entry: &zip::Entry,
    raw: &[u8],
    kind: structured::Kind,
    z: &mut zstd::bulk::Compressor<'_>,
    stream: bool,
) -> Result<Option<Candidate>> {
    let target = if stream {
        STREAM_TARGET
    } else {
        packet::MAX_PLAIN + 1
    };
    let expanded;
    let (data, pieces) = if entry.stored {
        if raw.len() as u64 != entry.expanded {
            return Err(invalid("inconsistent STORED sizes"));
        }
        let parts = (0..raw.len())
            .step_by(target)
            .map(|at| {
                let range = at..(at + target).min(raw.len());
                deflate::predict::Piece {
                    range: range.clone(),
                    plain: range,
                    corrections: Vec::new(),
                    context: Vec::new(),
                }
            })
            .collect();
        (raw, parts)
    } else {
        let (bytes, parts) = deflate::predict::expand::<DUAL>(raw, entry.expanded, target)?;
        expanded = bytes;
        (expanded.as_slice(), parts)
    };
    let layout = structured::Layout::parse(kind, data)?;
    if !stream && pieces.len() != 1 {
        return Ok(None);
    }
    let mut records = Vec::new();
    let mut context_records = Vec::new();
    for piece in pieces {
        let src = &raw[piece.range];
        let plain = piece.plain.len();
        let corrections = piece.corrections.len();
        let transformed = layout.encode(data, piece.plain.clone(), false)?;
        let body = if entry.stored {
            transformed
        } else {
            let mut body = piece.corrections;
            body.extend(transformed);
            body
        };
        let info = Info {
            mode: if entry.stored {
                packet::STRUCTURED
            } else {
                packet::PREDICTED
            },
            plain: if entry.stored { 0 } else { plain },
            output: src.len(),
            plan: body.len(),
            corrections,
            compressed: 0,
        };
        let direct = direct_entry(z, src)?;
        let mut context = piece.context;
        let prefix = context.len();
        if DUAL && !entry.stored {
            context.extend_from_slice(&body[corrections..]);
        }
        if !stream {
            let split = (kind == structured::Kind::Dex)
                .then(|| layout.encode(data, piece.plain, true))
                .transpose()?;
            let layouts = Layouts {
                kind,
                dex: split.as_deref(),
            };
            return layouts.choose(
                z,
                src,
                direct,
                info,
                &body,
                (DUAL && !entry.stored).then_some((&context, prefix)),
            );
        }
        // Local choices are only a prefilter. The final comparison covers
        // the entire shared Zstd frame with its original record boundaries.
        let predict = packet::streamed::fits(info) && z.compress(&body)?.len() < direct.frame.len();
        let (chosen, bytes) = if predict {
            (info, body.as_slice())
        } else {
            (
                Info {
                    compressed: 0,
                    ..direct.info
                },
                src,
            )
        };
        packet::streamed::append(&mut records, chosen, bytes)?;
        if DUAL && !entry.stored {
            let alt = Info {
                corrections: prefix,
                plan: context.len(),
                ..info
            };
            if packet::streamed::fits(alt)
                && (predict || z.compress(&context)?.len() < direct.frame.len())
            {
                packet::streamed::append(&mut context_records, alt, &context)?;
            } else {
                packet::streamed::append(&mut context_records, chosen, bytes)?;
            }
        }
    }
    let info = Info {
        mode: packet::STREAMED,
        output: raw.len(),
        plan: records.len(),
        plain: 0,
        corrections: 0,
        compressed: 0,
    };
    let direct = Candidate::encode(z, packet::STORED, raw.len(), raw)?;
    let alt = (!context_records.is_empty() && context_records != records)
        .then_some((context_records.as_slice(), 0));
    Layouts { kind, dex: None }.choose(z, raw, direct, info, &records, alt)
}

fn raw_candidates(
    z: &mut zstd::bulk::Compressor<'_>,
    raw: &[u8],
    best: &mut Candidate,
) -> Result<()> {
    if raw.len() < 128 {
        return Ok(());
    }
    // Screen permutations on representative page-aligned slices. The full frame
    // always decides; a poor sample can only skip a candidate, never enlarge it.
    let sample = if raw.len() > 256 << 10 {
        let mut sample = Vec::new();
        for at in [0, (raw.len() / 2) & !4095, (raw.len() - (64 << 10)) & !4095] {
            sample.extend_from_slice(&raw[at..at + (64 << 10)]);
        }
        Some(sample)
    } else {
        None
    };
    let sample_size = sample
        .as_deref()
        .map(|s| zstd::bulk::compress(s, 5).map(|f| f.len()))
        .transpose()?
        .unwrap_or(0);
    for mode in 64..=67 {
        if let Some(s) = &sample {
            let mut perm = vec![0; s.len()];
            packet::shuffle(s, &mut perm, mode, false);
            if zstd::bulk::compress(&perm, 5)?.len() >= sample_size {
                continue;
            }
        }
        let mut perm = vec![0; raw.len()];
        packet::shuffle(raw, &mut perm, mode, false);
        best.consider(z, mode, &perm)?;
    }
    Ok(())
}
fn columns_frame(fields: [&[u8]; 7]) -> Vec<u8> {
    let mut body =
        Vec::with_capacity(format::TABLE_BYTES + fields.iter().map(|s| s.len()).sum::<usize>());
    for f in &fields[..6] {
        body.extend_from_slice(&(f.len() as u32).to_le_bytes());
    }
    for f in fields {
        body.extend_from_slice(f);
    }
    body
}

fn encode_group(g: Group, apk: &[u8], level: i32, preferred: &[u8]) -> Result<Encoded> {
    let raw = &apk[g.start..g.end];
    let mut z = zstd::bulk::Compressor::new(level)?;
    z.include_checksum(true)?;
    let mode = if g.stored { packet::STORED } else { 0 };
    let mut best = Candidate::encode(&mut z, mode, raw.len(), raw)?;
    let mut entries = Vec::new();
    if g.stored {
        return Ok(Encoded { best, entries });
    }
    if !g.pieces.iter().any(|p| matches!(p, Piece::Deflate(..))) {
        raw_candidates(&mut z, raw, &mut best)?;
        return Ok(Encoded { best, entries });
    }
    let (mut records, mut copy) = (Vec::new(), Vec::new());
    let mut c = deflate::Columns::default();
    let mut at = g.start;
    let mut phases = Vec::new();
    for part in g.pieces {
        match part {
            Piece::Copy(n) => {
                var(&mut records, (n as u32) << 2);
                copy.extend_from_slice(&apk[at..at + n]);
                at += n;
            }
            Piece::Deflate(id, mut f) => {
                let n = f.range.len();
                let kind = if f.whole {
                    1
                } else if f.continuation {
                    3
                } else {
                    2
                };
                var(&mut records, ((n as u32) << 2) | kind);
                if !f.whole {
                    var(&mut records, f.blocks);
                    records.push(f.prefix);
                    if f.continuation {
                        phases.push((records.len(), f.phase));
                    }
                }
                c.headers.append(&mut f.columns.headers);
                c.runs.append(&mut f.columns.runs);
                c.lengths.append(&mut f.columns.lengths);
                c.distances.append(&mut f.columns.distances);
                c.literals.append(&mut f.columns.literals);
                c.positions.append(&mut f.columns.positions);
                entries.push(id);
                at += n;
            }
        }
    }
    debug_assert_eq!(at, g.end);
    let mut distances = vec![c.distances];
    let mut sequences = vec![(c.runs, c.lengths)];
    if !distances[0].is_empty() {
        let split = tokens::pack_distances(&distances[0])?;
        distances.extend(split);
        for bits in [4, 5] {
            sequences.push(tokens::pack_sequences(
                &sequences[0].0,
                &sequences[0].1,
                bits,
            )?);
        }
    }
    let mut aligned_records = Vec::with_capacity(records.len() + phases.len());
    let mut previous = 0;
    for (pos, phase) in phases {
        aligned_records.extend_from_slice(&records[previous..pos]);
        aligned_records.push(phase);
        previous = pos;
    }
    aligned_records.extend_from_slice(&records[previous..]);
    for literal_bits in 0..=3 {
        let sorted;
        let (rec, literals) = if literal_bits == 0 {
            (&records, &c.literals)
        } else {
            sorted = tokens::pack_literals(&c.literals, &c.positions, literal_bits);
            (&aligned_records, &sorted)
        };
        for (seq, (runs, lens)) in sequences.iter().enumerate() {
            for (di, dist) in distances.iter().enumerate() {
                let filters = tokens::Filters {
                    sequences: seq as u8,
                    distances: di as u8,
                    literal_bits,
                };
                if !preferred.is_empty() && !preferred.contains(&filters.mode()) {
                    continue;
                }
                let body = columns_frame([rec, &copy, &c.headers, runs, lens, dist, literals]);
                best.consider(&mut z, filters.mode(), &body)?;
            }
        }
    }
    if best.info.mode == 0 {
        entries.clear();
    }
    Ok(Encoded { best, entries })
}

/// Evaluate single groups and neighboring pairs, then choose the smallest
/// measured path. Keep the first packet independent for prompt first output.
fn select_packets(
    groups: &mut [Group],
    apk: &[u8],
    level: i32,
    pool: &ThreadPool,
) -> Result<Vec<Encoded>> {
    let singles = pool.install(|| {
        groups
            .par_iter_mut()
            .map(|g| match g.dedicated.take() {
                Some(p) => Ok(p),
                None => encode_group(g.clone(), apk, level, &[]),
            })
            .collect::<Result<Vec<_>>>()
    })?;
    let mut pairs = pool.install(|| {
        (0..groups.len())
            .into_par_iter()
            .map(|i| -> Result<Option<Encoded>> {
                if i < 2 {
                    return Ok(None);
                }
                let a = &groups[i - 1];
                let b = &groups[i];
                // Dedicated and STORED frames contain no ordinary pieces.
                if a.pieces.is_empty()
                    || b.pieces.is_empty()
                    || b.end - a.start > MAX_OUTPUT
                    || a.estimate + b.estimate + format::TABLE_BYTES > MAX_PLAN
                {
                    return Ok(None);
                }
                let modes = [
                    singles[i - 1].best.info.mode,
                    singles[i].best.info.mode,
                    11,
                    43,
                ];
                let mut pair = a.clone();
                pair.end = b.end;
                pair.pieces.extend_from_slice(&b.pieces);
                Ok(Some(encode_group(pair, apk, level, &modes)?))
            })
            .collect::<Result<Vec<_>>>()
    })?;
    let mut cost = vec![0u64; groups.len() + 1];
    let mut paired = vec![false; groups.len() + 1];
    for (i, single) in singles.iter().enumerate() {
        cost[i + 1] =
            cost[i] + single.best.frame.len() as u64 + single.best.info.header_len() as u64;
        if let Some(p) = &pairs[i] {
            let pair_cost = cost[i - 1] + p.best.frame.len() as u64 + 13;
            if pair_cost < cost[i + 1] {
                cost[i + 1] = pair_cost;
                paired[i + 1] = true;
            }
        }
    }
    let mut singles: Vec<_> = singles.into_iter().map(Some).collect();
    let mut selected = Vec::new();
    let mut end = groups.len();
    while end != 0 {
        if paired[end] {
            selected.push(pairs[end - 1].take().unwrap());
            end -= 2;
        } else {
            selected.push(singles[end - 1].take().unwrap());
            end -= 1;
        }
    }
    selected.reverse();
    Ok(selected)
}

fn prepare(
    apk: &[u8],
    level: i32,
    chunk_stored: bool,
    optimization: Optimization,
    pool: &ThreadPool,
) -> Result<(Vec<Encoded>, PackStats)> {
    enum Prepared {
        Dedicated(Candidate),
        Ordinary(Vec<Fragment>),
        Raw,
    }
    let entries = zip::entries(apk, MAX_OUTPUT, optimization != Optimization::O1)?;
    let stored = entries.iter().filter(|e| e.stored).count();
    let fragments = pool.install(|| {
        entries
            .par_iter()
            .with_max_len(if optimization != Optimization::O1 {
                4
            } else {
                usize::MAX
            })
            .map(|e| {
                let raw = &apk[e.range.clone()];
                if e.kind.is_some() {
                    let selected = if optimization == Optimization::O3 {
                        structured_entry::<true>(e, raw, level)
                    } else {
                        structured_entry::<false>(e, raw, level)
                    };
                    return selected.map(Prepared::Dedicated);
                }
                if !e.stored {
                    if let Ok(parts) = deflate::fragments(raw, e.expanded, TARGET) {
                        return Ok(Prepared::Ordinary(parts));
                    }
                }
                Ok(Prepared::Raw)
            })
            .collect::<Result<Vec<_>>>()
    })?;
    let mut builder = Builder {
        groups: Vec::new(),
        current: Group::at(0),
    };
    let mut pos = 0;
    for (id, (entry, parts)) in entries.iter().zip(fragments).enumerate() {
        let Range { start, end } = entry.range;
        if entry.stored && end - start <= MAX_OUTPUT && matches!(parts, Prepared::Raw) {
            continue;
        }
        builder.raw(start - pos);
        match parts {
            Prepared::Dedicated(candidate) => builder.dedicated(id, candidate),
            Prepared::Ordinary(parts) => {
                for part in parts {
                    builder.fragment(id, part);
                }
            }
            Prepared::Raw if entry.stored => builder.stored(end - start, chunk_stored),
            Prepared::Raw => builder.raw(end - start),
        }
        pos = end;
    }
    builder.raw(apk.len() - pos);
    builder.flush();
    let packets = select_packets(&mut builder.groups, apk, level, pool)?;
    let mut used = vec![false; entries.len()];
    let mut stats = PackStats {
        groups: packets.len(),
        deflate_entries: entries.len() - stored,
        transformed_entries: 0,
        plan_bytes: 0,
        structured_entries: 0,
        structured_stored_entries: 0,
    };
    for p in &packets {
        for &id in &p.entries {
            if !used[id]
                && matches!(
                    p.best.info.mode,
                    packet::STRUCTURED | packet::PREDICTED | packet::STREAMED
                )
            {
                stats.structured_entries += 1;
                stats.structured_stored_entries += usize::from(entries[id].stored);
            }
            used[id] = true;
        }
        stats.plan_bytes = stats
            .plan_bytes
            .checked_add(p.best.info.plan)
            .ok_or_else(|| invalid("plan size overflow"))?;
    }
    stats.transformed_entries =
        used.iter().filter(|&&yes| yes).count() - stats.structured_stored_entries;
    Ok((packets, stats))
}

pub(crate) fn pack(
    apk: &[u8],
    level: i32,
    chunk_stored: bool,
    optimization: Optimization,
    pool: &ThreadPool,
) -> Result<(Vec<u8>, PackStats)> {
    let (packets, stats) = prepare(apk, level, chunk_stored, optimization, pool)?;
    let cap = packets
        .iter()
        .try_fold(packet::ARCHIVE_HEADER, |n, p| {
            n.checked_add(p.best.info.header_len())?
                .checked_add(p.best.frame.len())
        })
        .ok_or_else(|| invalid("packet archive size overflow"))?;
    let mut wire = Vec::with_capacity(cap);
    packet::write_header(&mut wire, apk.len() as u64)?;
    for p in packets {
        p.best.info.write(&mut wire);
        wire.extend_from_slice(&p.best.frame);
    }
    Ok((wire, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bypass size-based fallback for this check. A copy of the input bytes
    // would pass the ZIP comparison without ever exercising Huffman replay.
    #[test]
    #[ignore = "run python3 tests/deflate/verify.py to fetch and verify the pinned inputs"]
    fn public_deflate_corpus() {
        use std::{fs, path::PathBuf};

        let root = PathBuf::from(std::env::var_os("STOREPACK_DEFLATE_DIR").unwrap());
        let server = crate::Codec::for_packing(6).unwrap();
        for (name, with_stored) in [
            ("deflate-corpus.zip", false),
            ("deflate-corpus-stored.zip", true),
        ] {
            let original = fs::read(root.join(name)).unwrap();
            if !with_stored {
                let entries = zip::entries(&original, MAX_OUTPUT, false).unwrap();
                assert_eq!(entries.len(), 74);
                for (i, entry) in entries.iter().enumerate() {
                    let raw = &original[entry.range.clone()];
                    let parts = deflate::fragments(raw, entry.expanded, usize::MAX)
                        .unwrap_or_else(|e| panic!("DEFLATE case {}: {e}", i + 1));
                    assert_eq!(parts.len(), 1);
                    assert_eq!(parts[0].range, 0..raw.len());
                    check_representations(raw, parts);
                }
            }
            let (wire, stats) = server.pack(&original, 19).unwrap();
            assert_eq!(&wire[..8], packet::MAGIC);
            assert_eq!(stats.deflate_entries, 74);
            assert_eq!(stats.transformed_entries, 74);
            #[cfg(unix)]
            let source = {
                use std::io::Write;
                let mut file = tempfile::tempfile().unwrap();
                file.write_all(&wire).unwrap();
                file
            };
            for threads in [1, 2, 4, 8] {
                let client = crate::Codec::new(threads).unwrap();
                let size = original.len();
                let same = |bytes: &[u8], api| {
                    assert!(bytes == original, "{name}, {api}, {threads} threads");
                };
                same(&client.restore(&wire, size).unwrap(), "restore");
                let mut buf = vec![0; size];
                client.restore_into(&wire, &mut buf).unwrap();
                same(&buf, "restore_into");
                buf.clear();
                assert_eq!(
                    client.restore_stream(&wire[..], &mut buf, size).unwrap(),
                    size
                );
                same(&buf, "restore_stream");
                #[cfg(unix)]
                {
                    use std::io::Read;
                    let mut file = tempfile::tempfile().unwrap();
                    assert_eq!(client.restore_file(&source, &file, size).unwrap(), size);
                    buf.clear();
                    file.read_to_end(&mut buf).unwrap();
                    same(&buf, "restore_file");
                }
            }
        }
    }

    #[test]
    fn each_match_representation_replays_unaligned_fragments() {
        // Every block after the first starts with a match referring to the previous block.
        // Literal 145 has a nine-bit fixed code. Length 258 alternates its two encodings.
        let (mut raw, mut bit) = (Vec::<u8>::new(), 0usize);
        let mut put = |v: u32, n: usize| {
            for k in 0..n {
                if bit % 8 == 0 {
                    raw.push(0);
                }
                raw[bit / 8] |= (((v >> k) & 1) as u8) << (bit % 8);
                bit += 1;
            }
        };
        let mut expanded = 0;
        for i in 0..12 {
            put(if i == 11 { 3 } else { 2 }, 3);
            if i == 0 {
                put(0x8e, 8);
                expanded += 1;
            }
            if i % 2 == 0 {
                put(0x23, 8);
                put(31, 5);
            } else {
                put(0xa3, 8);
            }
            put(0, 5);
            expanded += 258;
            put(0x191u32.reverse_bits() >> (32 - 9), 9);
            expanded += 1;
            put(0, 7);
        }
        if bit % 8 != 0 {
            let last = raw.last_mut().unwrap();
            *last |= 0xff << (bit % 8);
        }
        let parts = deflate::fragments(&raw, expanded, 3).unwrap();
        assert!(parts.len() > 2 && parts.iter().any(|f| f.prefix != 1));
        check_representations(&raw, parts);
    }

    #[test]
    fn two_literal_runs_and_quartets_replay_in_every_layout() {
        // Fixed codes: AB (5,2) CD (3,2) EFGHI (3,2) JKLMN. The second
        // two-literal run wraps from lane 7 to 0. Exercise a quartet both
        // before a match and in the block tail, with nonzero final padding.
        let raw = [
            0x73, 0x74, 0x02, 0x43, 0x67, 0x17, 0x20, 0x74, 0x75, 0x73, 0xf7, 0xf0, 0x04, 0x42,
            0x2f, 0x6f, 0x1f, 0x5f, 0x3f, 0xc0,
        ];
        let parts = deflate::fragments(&raw, 25, usize::MAX).unwrap();
        assert_eq!(parts[0].columns.runs, [2, 2, 5]);
        check_representations(&raw, parts);
    }

    #[test]
    fn dynamic_length_table_boundary_preserves_every_column_layout() {
        // A single dynamic block. Each sequence emits 'A', then a match of
        // length 3 and distance 1. Two sequences fit in one 0x33 byte.
        // The final bytes include EOB and padding for either match count.
        for (matches, end) in [(256, [0xb3, 0x00]), (257, [0x33, 0x0b])] {
            let mut raw = vec![
                0x0d, 0xc0, 0x81, 0, 0, 0, 0, 0x80, 0x20, 0xb6, 0xfc, 0xa5, 0x3e,
            ];
            raw.extend([0x33; 127]);
            raw.extend(end);
            let parts = deflate::fragments(&raw, matches * 4, usize::MAX).unwrap();
            assert_eq!(parts[0].columns.runs.len() as u64, matches);
            check_representations(&raw, parts);
        }
    }

    #[test]
    fn each_representation_preserves_stored_and_dynamic_blocks() {
        use flate2::{write::DeflateEncoder, Compression};
        use std::io::Write;
        let literals = b"this dynamic Huffman block contains repeated x86 and ARM data".repeat(313);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&literals).unwrap();
        let dynamic = enc.finish().unwrap();
        assert_eq!((dynamic[0] >> 1) & 3, 2);
        // Stored block, nonzero alignment padding, five bytes advancing the literal phase.
        let mut raw = vec![0xf8, 5, 0, 0xfa, 0xff, 42, 0, 2, 9, 255];
        raw.extend(dynamic);
        let expanded = (5 + literals.len()) as u64;
        for target in [1, raw.len() + 1] {
            check_representations(&raw, deflate::fragments(&raw, expanded, target).unwrap());
        }
    }

    fn check_representations(raw: &[u8], parts: Vec<Fragment>) {
        for f in parts {
            let n = f.range.len();
            let mut rec = vec![];
            var(
                &mut rec,
                ((n as u32) << 2) | if f.continuation { 3 } else { 2 },
            );
            var(&mut rec, f.blocks);
            rec.push(f.prefix);
            let c = f.columns;
            let mut ds = vec![c.distances.clone()];
            ds.extend(tokens::pack_distances(&c.distances).unwrap());
            let mut seq = vec![(c.runs.clone(), c.lengths.clone())];
            for bits in [4, 5] {
                seq.push(tokens::pack_sequences(&c.runs, &c.lengths, bits).unwrap());
            }
            assert_eq!((seq.len(), ds.len()), (3, 3));
            for bits in 0..=3 {
                let mut record = rec.clone();
                if bits != 0 && f.continuation {
                    record.push(f.phase);
                }
                let lit = if bits == 0 {
                    c.literals.clone()
                } else {
                    tokens::pack_literals(&c.literals, &c.positions, bits)
                };
                for (s, (r, l)) in seq.iter().enumerate() {
                    for (d, dist) in ds.iter().enumerate() {
                        let body = columns_frame([&record, &[], &c.headers, r, l, dist, &lit]);
                        let mut restored = vec![0; n];
                        format::replay_plan(
                            &body,
                            &mut restored,
                            tokens::Filters {
                                sequences: s as u8,
                                distances: d as u8,
                                literal_bits: bits,
                            },
                        )
                        .unwrap();
                        assert!(
                            restored == raw[f.range.clone()],
                            "fragment {:?}, literal_bits={bits}, sequences={s}, distances={d}",
                            f.range
                        );
                    }
                }
            }
        }
    }
}
