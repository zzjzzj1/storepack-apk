//! Server-only order search. Measure potential savings using suffix neighbours
//! from *other* records. Discount matches already available in this record.
//! The search only ranks candidates: actual Brotli bytes determine the winner.
use super::Record;
use crate::bytes::{invalid, Result};
use rand_mt::Mt;
use std::{io, ops::Range, ptr};

const MIB: usize = 1 << 20;
const MAX_UNITS: usize = 1024;
const HORIZON: usize = 32 * MIB;
const BUCKETS: usize = 129;
const STEPS: usize = 85_000;

struct Unit {
    records: Range<usize>,
    size: usize,
}
fn units(records: &[Record]) -> Vec<Unit> {
    // Keep small headers, local gaps and their following body next to one another.
    let mut parts = Vec::new();
    let mut start = 0;
    while start < records.len() {
        let mut end = start + 1;
        let mut size = records[start].plan.len();
        while end < records.len() && records[end - 1].plan.len() <= 10_000 && size <= 192 << 10 {
            size += records[end].plan.len();
            end += 1;
        }
        parts.push(Unit {
            records: start..end,
            size,
        });
        start = end;
    }
    parts
}
#[derive(Clone, Copy, Default)]
struct Edge {
    gain: f64,
    distance: f64,
}

fn prefix(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len()).min(128);
    let mut i = 0;
    while i + 8 <= n {
        let u = |bytes: &[u8]| u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let xor = u(a) ^ u(b);
        if xor != 0 {
            return i + (xor.trailing_zeros() / 8) as usize;
        }
        i += 8;
    }
    while i < n && a[i] == b[i] {
        i += 1
    }
    i
}

fn suffixes(input: &[u8]) -> Result<Vec<i32>> {
    let n = i32::try_from(input.len()).map_err(|_| invalid("O4 suffix input too long"))?;
    let mut sa = Vec::new();
    sa.try_reserve_exact(input.len())
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    // SAFETY: libsais receives n bytes and space for n i32s, no extra
    // workspace and no frequency array. It initializes every index on success.
    unsafe {
        if libsais_sys::libsais::libsais(input.as_ptr(), sa.as_mut_ptr(), n, 0, ptr::null_mut())
            != 0
        {
            return Err(io::Error::other("could not construct suffix array"));
        }
        sa.set_len(input.len());
    }
    Ok(sa)
}

fn graph(r: &[Record], u: &[Unit], data: &[u8]) -> Result<Vec<Edge>> {
    let sa = suffixes(data)?;
    let mut owner = Vec::new();
    owner
        .try_reserve_exact(data.len())
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    for (i, record) in r.iter().enumerate() {
        owner.resize(record.plan.end, i as u16)
    }
    let mut map = vec![0; r.len()];
    for (i, unit) in u.iter().enumerate() {
        map[unit.records.clone()].fill(i)
    }
    let mut edges = vec![Edge::default(); u.len() * u.len()];
    let mut best = vec![(0usize, 0usize); r.len()];
    let mut matches = Vec::with_capacity(96);
    for (at, &pos) in sa.iter().enumerate() {
        // A deterministic 1/32 sample of start positions. Neighbours still
        // come from the full suffix array; sampling both sides loses matches.
        if (pos as u32).wrapping_mul(2_654_435_761) >> 27 != 0 {
            continue;
        }
        let p = pos as usize;
        let dst = owner[p] as usize;
        let end = r[dst].plan.end;
        if end - p < 5 || r[dst].plan.len() <= 512 {
            continue;
        }
        let mut local = 4;
        let mut longest = 4;
        for dir in [-1isize, 1] {
            for step in 1..=48 {
                let Some(&v) = sa.get(at.wrapping_add_signed(dir * step)) else {
                    break;
                };
                let q = v as usize;
                let src = owner[q] as usize;
                let common = prefix(&data[p..end], &data[q..]);
                if common <= local {
                    break;
                }
                let len = common.min(r[src].plan.end - q);
                if len <= local {
                    continue;
                }
                if src == dst {
                    if q < p {
                        local = len
                    }
                    continue;
                }
                longest = longest.max(len);
                if best[src].0 == 0 {
                    matches.push(src)
                }
                best[src] = best[src].max((len, q));
            }
        }
        let useful = |l: usize| l > local && l * 2 >= longest;
        let count = matches.iter().filter(|&&i| useful(best[i].0)).count();
        let divisor = (count as f64).powf(0.92);
        for src in matches.drain(..) {
            let (l, q) = std::mem::take(&mut best[src]);
            if !useful(l) || map[src] == map[dst] {
                continue;
            }
            let weight =
                (1. - local as f64 / l as f64) * (l as f64 / longest as f64).powf(1.2) / divisor;
            let edge = &mut edges[map[src] * u.len() + map[dst]];
            edge.gain += weight;
            edge.distance += weight * (r[src].plan.end - q + p - r[dst].plan.start) as f64;
        }
    }
    Ok(edges)
}

// Quantized gap costs keep the inner search free of logarithms. The horizon
// includes a soft band beyond the Brotli window to rank near-boundary moves.
struct Weights {
    index: Vec<usize>,
    scores: Vec<[f64; BUCKETS]>,
}
impl Weights {
    fn new(u: &[Unit], edges: &[Edge], local: bool) -> Self {
        let mut index = vec![0; edges.len()];
        let mut scores = vec![[0.; BUCKETS]];
        for (k, e) in edges.iter().enumerate() {
            if e.gain == 0. {
                continue;
            }
            let src = &u[k / u.len()];
            let dst = &u[k % u.len()];
            let cost = if local {
                (1. + dst.size as f64 / MIB as f64).powf(-0.45)
            } else {
                1.
            };
            let width = (0.33 * (src.size + dst.size) as f64 / MIB as f64).max(0.1);
            index[k] = scores.len();
            scores.push(std::array::from_fn(|bucket| {
                let gap = bucket as f64 * 0.25;
                if gap >= 32. {
                    return 0.;
                }
                let distance = e.distance / e.gain / MIB as f64 + gap;
                let visible = ((32. + width - distance) / (2. * width)).clamp(0., 1.);
                let decay = if local {
                    (-0.21 * distance).exp()
                } else {
                    (1. + distance / 3.5).powf(-0.66)
                };
                e.gain * cost * decay * visible
            }));
        }
        Self { index, scores }
    }
    fn score(&self, u: &[Unit], order: &[usize], local: bool) -> f64 {
        let mut score = 0.;
        for (k, &dst) in order.iter().enumerate() {
            let (mut sum, mut top, mut second, mut gap) = (0., 0., 0., 0usize);
            for &src in order[..k].iter().rev() {
                if gap >= HORIZON {
                    break;
                }
                let bucket = (gap + (1 << 17)) >> 18;
                let weight = self.scores[self.index[src * u.len() + dst]][bucket];
                sum += weight;
                if weight > top {
                    second = top;
                    top = weight
                } else if weight > second {
                    second = weight
                }
                gap += u[src].size;
            }
            score += if local {
                0.15 * sum + 0.85 * top
            } else {
                0.26 * sum + 0.58 * top + 0.16 * second
            };
        }
        score
    }
}

fn optimize(u: &[Unit], edges: &[Edge], local: bool) -> Vec<usize> {
    let weights = Weights::new(u, edges, local);
    let n = u.len();
    let mut order: Vec<usize> = (0..n).collect();
    let mut trial = order.clone();
    let mut answer = order.clone();
    let mut best = weights.score(u, &order, local);
    let mut current = best;
    // A fixed generator and proposal count keep the result independent of
    // thread scheduling. Allow downhill steps early, then finish greedily.
    let mut rng = Mt::new(7234 + n as u32 * 7 + if local { 265 } else { 159 });
    for t in 0..STEPS {
        let mut i = rng.next_u32() as usize % n;
        let mut j = rng.next_u32() as usize % n;
        let op = rng.next_u32() % 5;
        if t % 3 == 0 {
            j = (i + rng.next_u32() as usize % 15)
                .saturating_sub(7)
                .min(n - 1)
        }
        if i == j {
            continue;
        }
        if i > j {
            std::mem::swap(&mut i, &mut j)
        }
        trial.copy_from_slice(&order);
        match op {
            0 => trial.swap(i, j),
            1 => trial[i..=j].reverse(),
            2 => trial[i..=j].rotate_left(1),
            3 => trial[i..=j].rotate_right(1),
            _ => trial[i..=j].rotate_left(1 + rng.next_u32() as usize % (j - i)),
        }
        let score = weights.score(u, &trial, local);
        let accept = score > current + 1e-14
            || (score > 0. && t * 4 < STEPS * 3 && {
                let heat = best / n.max(6) as f64 * 0.13 * (-7. * t as f64 / STEPS as f64).exp();
                let x = rng.next_u32() as u64 | ((rng.next_u32() as u64) << 32);
                let p = x as f64 / 18446744073709551616.;
                score >= current + heat * (1. - p).ln()
            });
        if accept {
            std::mem::swap(&mut order, &mut trial);
            current = score
        }
        if current > best + 1e-14 {
            best = current;
            answer.copy_from_slice(&order)
        }
    }
    answer
}

// Bounded alternative for very large packages. Cluster by the minimum
// content fingerprint sampled from each unit, without a quadratic graph.
fn sketch(u: &[Unit], r: &[Record], data: &[u8]) -> Vec<usize> {
    let mut order: Vec<_> = (0..u.len()).collect();
    order.sort_by_cached_key(|&i| {
        let unit = &u[i];
        let start = r[unit.records.start].plan.start;
        data[start..start + unit.size]
            .as_chunks::<8>()
            .0
            .iter()
            .step_by(8)
            .map(|s| {
                let x = u64::from_le_bytes(*s);
                (x ^ (x >> 29)).wrapping_mul(0x9e3779b97f4a7c15)
            })
            .filter(|&x| x != 0)
            .min()
            .unwrap_or(0)
    });
    order
}

pub(super) fn candidates(r: &[Record], data: &[u8]) -> Result<Vec<Vec<usize>>> {
    let u = units(r);
    if u.len() < 2 {
        return Ok(Vec::new());
    }
    let expand = |v: Vec<usize>| {
        v.into_iter()
            .flat_map(|i| u[i].records.clone())
            .collect::<Vec<_>>()
    };
    if u.len() > MAX_UNITS || data.len() > i32::MAX as usize || usize::BITS == 32 {
        return Ok(vec![expand(sketch(&u, r, data))]);
    }
    let edges = graph(r, &u, data)?;
    if !edges.iter().any(|e| e.gain > 0.) {
        return Ok(vec![expand(sketch(&u, r, data))]);
    }
    let mut orders = vec![
        expand(optimize(&u, &edges, false)),
        expand(optimize(&u, &edges, true)),
    ];
    orders.dedup();
    Ok(orders)
}
