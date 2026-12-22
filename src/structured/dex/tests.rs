use super::*;

#[test]
fn optional_offset_delta_has_no_sentinel_collision() {
    let input = [
        0,
        0x8000_0000,
        1,
        0,
        0x8000_0001,
        u32::MAX,
        u32::MAX,
        0,
        0x7fff_ffff,
        0x8000_0000,
    ];
    let mut bytes = Vec::new();
    let mut prev = 0;
    for v in input {
        delta(&mut bytes, &mut prev, v);
    }
    let mut stream = Cursor(&bytes);
    prev = 0;
    for v in input {
        assert_eq!(undelta(&mut stream, &mut prev).unwrap(), v);
    }
    assert!(stream.0.is_empty());
}

#[test]
fn directory_derives_offsets_and_local_member_ranks() {
    fn set(d: &mut [u8], i: usize, v: usize) {
        d[i..i + 4].copy_from_slice(&(v as u32).to_le_bytes());
    }
    // One prototype, three fields and methods, and a single class.
    let mut bytes = vec![0; 204];
    for (offset, count, start) in [(72, 1, 112), (80, 3, 124), (88, 3, 148), (96, 1, 172)] {
        set(&mut bytes, offset, count);
        set(&mut bytes, offset + 4, start);
    }
    for base in [124, 148] {
        bytes[base + 8] = 1;
        bytes[base + 16] = 1;
    }
    bytes[124 + 16 + 2] = 1;
    bytes[172] = 1;
    let start = bytes.len();
    // One instance receiver v1. iget-object v0,v1,field@2 then
    // invoke-virtual {v0},method@2. Both references are relative.
    for h in [
        2u16, 1, 1, 0, 0, 0, 8, 0, 0x1054, 2, 0x106e, 2, 0, 0x001a, 19, 0xe,
    ] {
        bytes.extend(h.to_le_bytes());
    }
    let split = bytes.len();
    set(&mut bytes, 172 + 24, split);
    bytes.extend([0, 1, 1, 0, 1, 2, 1, 1]);
    var(&mut bytes, start as u32);
    let end = bytes.len();
    let code = Section {
        range: start..split,
        tag: CODE,
        ends: vec![start, split],
    };
    let members = Section {
        range: split..end,
        tag: MEMBERS,
        ends: vec![split, end],
    };
    let layout = super::super::Layout::Dex(Layout(vec![code, members]));
    {
        let body = layout.encode(&bytes, 0..end).unwrap();
        let mut dst = vec![0; end];
        super::super::restore(&body, &mut dst).unwrap();
        assert_eq!(dst, bytes);
        let mut cur = Cursor(&body[1..]);
        assert_eq!(cur.byte().unwrap(), 0);
        let n = cur.var().unwrap();
        cur.take(n as usize).unwrap();
        assert_eq!(cur.byte().unwrap(), DIRECTORY_CODE);
        assert_eq!(cur.var().unwrap(), 32);
        let n = cur.var().unwrap();
        let mut ops = Cursor(cur.take(n as usize).unwrap());
        assert_eq!(ops.var().unwrap(), 1);
        let cols = columns::<N>(ops.0).unwrap();
        assert_eq!(cols[member_column(0x54)].0, [0, 1]);
        assert_eq!(cols[member_column(0x6e)].0, [0, 1]);
        for n in 0..body.len() {
            assert!(super::super::restore(&body[..n], &mut dst).is_err());
        }
        for i in 0..body.len() {
            let mut mutated = body.clone();
            mutated[i] ^= 0xff;
            let _ = super::super::restore(&mutated, &mut dst);
        }
    }
}

#[test]
fn switch_array_payloads_and_exception_bytes_remain_opaque() {
    let units = [
        0x0100u16, 1, 0, 0, 0x006e, 0, 0x0200, 1, 0, 0, 0x006e, 0, 0x0300, 1, 3, 0, 0x0052, 0xff01,
        0x000e,
    ];
    let mut record = vec![0; 16];
    record[6] = 1;
    record[12] = units.len() as u8;
    for word in units {
        record.extend(word.to_le_bytes());
    }
    // Nonzero alignment, try item and a catch-all handler.
    record.extend([0x7a, 0x62, 0, 0, 0, 0, 1, 0, 1, 0, 1, 0, 4]);
    let mut cursor = Cursor(&record);
    skip_record(&mut cursor, CODE, &mut true).unwrap();
    assert!(cursor.0.is_empty());
    {
        let plan = encode_code(&record, &[0, record.len()], None).unwrap();
        let mut dst = vec![0; record.len()];
        restore_code(&plan, &mut dst, None).unwrap();
        assert_eq!(dst, record);
    }
}

fn put32(bytes: &mut [u8], at: usize, n: usize) {
    bytes[at..at + 4].copy_from_slice(&(n as u32).to_le_bytes());
}

#[test]
fn strings_rebuild_utf16_lengths_across_byte_prefixes() {
    let mut data = Vec::new();
    let mut ids = Vec::new();
    let prefix = vec![b'A'; 512];
    // The last two strings differ in the last byte of a surrogate pair.
    let examples: &[(&[u8], u32)] = &[
        (&[], 0),
        (&[0xc0, 0x80], 1),
        (&[0xe4, 0xb8, 0xad], 1),
        (&[0xe4, 0xb8, 0xb0], 1),
        (&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x80], 2),
        (&[0xed, 0xa0, 0xbd, 0xed, 0xb8, 0x81], 2),
    ];
    for &(s, units) in examples {
        ids.extend((777 + data.len() as u32).to_le_bytes());
        var(&mut data, prefix.len() as u32 + units);
        data.extend(&prefix);
        data.extend(s);
        data.push(0);
    }
    let wire = encode_strings(&data).unwrap();
    let [mut common, _] = columns(&wire).unwrap();
    for n in [0, 512, 512, 514, 512, 517] {
        assert_eq!(common.var().unwrap(), n);
    }
    let mut dst = vec![0xa5; data.len()];
    let mut offsets = vec![0; ids.len()];
    restore_strings(&wire, &mut dst, Some(&mut offsets), 777).unwrap();
    assert_eq!(offsets, ids);
    assert_eq!(dst, data);
    for short in [0, 1, wire.len() - 1] {
        assert!(restore_strings(&wire[..short], &mut dst, None, 777).is_err());
    }
    assert!(restore_strings(&wire, &mut dst, Some(&mut offsets[..4]), 777).is_err());
    let bad = join(&[vec![1], vec![0]]);
    assert!(restore_strings(&bad, &mut dst, None, 0).is_err());
    let bytes: Vec<u8> = (0..=255).collect();
    for a in 0..8 {
        for b in 248..=256 {
            let s = &bytes[a..b];
            assert_eq!(units_in(s), s.iter().filter(|&&v| v & 0xc0 != 0x80).count());
        }
    }
}

#[test]
fn nul_scan_and_unit_count_match_a_scalar_oracle() {
    // Include invalid sequences: exact byte preservation also matters for
    // noncanonical input. Runs of 0x01 exercise subtraction across bytes.
    for len in 0..=72 {
        for fill in [1, 0x7f, 0x80, 0x81, 0xbf, 0xc0, 0xff] {
            let mut data = vec![fill; len];
            for (i, v) in data.iter_mut().enumerate().step_by(3) {
                *v = ((i * 37) % 255 + 1) as u8;
            }
            assert!(string_data(&mut Cursor(&data)).is_err());
            let expected = data.iter().filter(|&&b| b & 0xc0 != 0x80).count();
            assert_eq!(units_in(&data), expected);
            for tail in [&[][..], &[1, 1, 1, 1, 0x80, 0xbf, 0x80, 0, 0]] {
                let mut terminated = data.clone();
                terminated.push(0);
                terminated.extend(tail);
                let mut src = Cursor(&terminated);
                let (text, units) = string_data(&mut src).unwrap();
                assert_eq!(text, data);
                assert_eq!(units, expected);
                assert_eq!(src.0, tail);
            }
        }
    }
}

#[test]
fn noncanonical_string_lengths_keep_original_bytes_and_ids() {
    for text in [&[0x81, 0, b'a', 0][..], &[2, 0xc0, 0x80, 0], &[0, b'a', 0]] {
        let mut data = vec![0u8; 116];
        data[..8].copy_from_slice(b"dex\n039\0");
        put32(&mut data, 36, 112);
        put32(&mut data, 40, 0x12345678);
        put32(&mut data, 112, 116);
        data.extend(text);
        let at = data.len();
        put32(&mut data, 52, at);
        for v in [3, 1, 1, 112, 0x2002, 1, 116, 0x1000, 1, at] {
            data.extend((v as u32).to_le_bytes());
        }
        let end = data.len();
        put32(&mut data, 32, end);
        let layout = Layout::parse(&data).unwrap();
        assert_eq!(layout.0.len(), 1);
        assert_eq!(layout.0[0].tag, STRING_ID);
        let body = super::super::Layout::Dex(layout)
            .encode(&data, 0..end)
            .unwrap();
        let mut out = vec![0; end];
        super::super::restore(&body, &mut out).unwrap();
        assert_eq!(out, data);
        put32(&mut data, at + 16, 1);
        assert!(Layout::parse(&data).is_err());
    }
}

#[test]
fn metadata_preserves_extremes_zero_offsets_and_unusual_name_order() {
    let values = [0, 1, 0xffff, 0x10000, u32::MAX, u32::MAX, 2, 0x8000_0000];
    for tag in [STRING_ID, TYPE_ID, PROTO, CLASS] {
        let mut data = Vec::new();
        for i in 0..values.len() {
            for j in 0..stride(tag) / 4 {
                data.extend(values[(i + j) % values.len()].to_le_bytes());
            }
        }
        let body = encode_table(tag, &data).unwrap();
        let mut out = vec![0; data.len()];
        restore(tag, &body, &mut out).unwrap();
        assert_eq!(out, data);
        assert!(restore(tag, &body, &mut out[1..]).is_err());
    }
    let mut data = Vec::new();
    for (i, v) in values.into_iter().enumerate() {
        data.extend(((i / 3) as u16).to_le_bytes());
        data.extend((i as u16).to_le_bytes());
        data.extend(v.to_le_bytes());
    }
    let bytes = encode_refs(&data).unwrap();
    let [_, mut counts, _, mut heads, mut gaps] = columns(&bytes).unwrap();
    for (n, head) in [(3, 0), (3, 65536), (2, 2)] {
        assert_eq!(counts.var().unwrap(), (n - 1) << 1);
        assert_eq!(read_compact(&mut heads).unwrap(), head);
    }
    assert_eq!(gaps.var().unwrap(), 1);
    assert_eq!(gaps.var().unwrap(), 65534);
    for tag in [FIELD, METHOD] {
        let mut out = vec![0; data.len()];
        restore(tag, &bytes, &mut out).unwrap();
        assert_eq!(out, data);
        assert!(restore(tag, &bytes, &mut out[8..]).is_err());
    }
}

#[test]
fn lists_preserve_annotation_offsets_and_nonzero_alignment() {
    let cases = [
        (TYPES, vec![1u32, 0xabba_0003, 0], 8),
        (ANNOTATIONS, vec![3, 0, 0x8000_0000, u32::MAX, 1, 0], 16),
        (
            DIRECTORY,
            vec![0, 1, 1, 1, 0, 4, 2, 8, 2, 12, 7, 0, 0, 0],
            40,
        ),
    ];
    for (tag, values, at) in cases {
        let data: Vec<_> = values.into_iter().flat_map(u32::to_le_bytes).collect();
        let encoded = encode_lists(tag, &data, &[0, at, data.len()]).unwrap();
        let mut dst = vec![0; data.len()];
        restore(tag, &encoded, &mut dst).unwrap();
        assert_eq!(dst, data);
        assert!(restore(tag, &encoded[..encoded.len() - 1], &mut dst).is_err());
    }
}

// A body shared by two methods, a code-less declaration, and a second
// method with a different caller. Exercise a transformed section in the gap.
fn separated(code_first: bool) -> (Vec<u8>, super::super::Layout) {
    let mut data = vec![0u8; 320];
    for (at, n, off) in [(72, 1, 112), (80, 4, 124), (88, 4, 156), (96, 2, 188)] {
        put32(&mut data, at, n);
        put32(&mut data, at + 4, off);
    }
    for i in [124, 156] {
        for j in 0..4 {
            data[i + j * 8] = if j < 3 { 1 } else { 2 };
        }
    }
    let (code, members) = if code_first { (256, 352) } else { (352, 256) };
    data.resize(416, 0);
    let mut ends = vec![members];
    let mut entries = vec![0, 0, 3, 0];
    for (id, at) in [(0, code), (1, code), (1, 0)] {
        entries.extend([id, 1]);
        var(&mut entries, at as u32);
    }
    ends.push(members + entries.len());
    entries.extend([0, 0, 1, 0, 3, 1]);
    var(&mut entries, (code + 24) as u32);
    ends.push(members + entries.len());
    data[members..members + entries.len()].copy_from_slice(&entries);
    for (i, start) in ends[..2].iter().enumerate() {
        put32(&mut data, 188 + 32 * i, i + 1);
        put32(&mut data, 188 + 32 * i + 24, *start);
        let p = code + 24 * i;
        put32(&mut data, p + 12, 4);
        data[p + 16..p + 24].copy_from_slice(&[0x6e, 0x10, (i * 3) as u8, 0, 0, 0, 14, 0]);
    }
    data[320..328].copy_from_slice(&[2, 0, 0, 0, 1, 0, 2, 0]);
    let mut records = vec![
        Section {
            range: code..code + 48,
            tag: CODE,
            ends: vec![code, code + 24, code + 48],
        },
        Section {
            range: members..ends[2],
            tag: MEMBERS,
            ends,
        },
        Section {
            range: 320..328,
            tag: TYPES,
            ends: vec![320, 328],
        },
    ];
    records.sort_by_key(|s| s.range.start);
    (data, super::super::Layout::Dex(Layout(records)))
}

#[test]
fn directory_crosses_sections_in_either_order_but_never_crosses_records() {
    for order in [false, true] {
        let (data, layout) = separated(order);
        {
            let body = layout.encode(&data, 0..data.len()).unwrap();
            let mut cur = Cursor(&body[1..]);
            let mut tags = Vec::new();
            while !cur.0.is_empty() {
                let t = cur.byte().unwrap();
                let n = cur.var().unwrap();
                let n = if t == 0 { n } else { cur.var().unwrap() };
                cur.take(n as usize).unwrap();
                if t != 0 {
                    tags.push(t);
                }
            }
            let code = DIRECTORY_CODE;
            let expected = if order {
                [code, TYPES, DIRECTORY_MEMBERS]
            } else {
                [DIRECTORY_MEMBERS, TYPES, code]
            };
            assert_eq!(tags, expected);
            let mut out = vec![0xa5; data.len()];
            for cut in 0..=data.len() {
                for r in [0..cut, cut..data.len()] {
                    if r.is_empty() {
                        continue;
                    }
                    let part = layout.encode(&data, r.clone()).unwrap();
                    out[r.clone()].fill(0xa5);
                    super::super::restore(&part, &mut out[r]).unwrap();
                }
                assert_eq!(out, data);
            }
        }
    }
}

#[test]
fn offset_runs_follow_displacements_and_detect_malformed_lengths() {
    let starts: Vec<usize> = (0..300).map(|i| i * 13 + 120).collect();
    let bytes = |bias: fn(usize) -> u32| -> Vec<u8> {
        starts
            .iter()
            .enumerate()
            .map(|(i, &start)| (start as u32).wrapping_add(bias(i)))
            .flat_map(u32::to_le_bytes)
            .collect()
    };
    let ordered = bytes(|_| 0);
    let ids = bytes(|i| match i {
        0..20 => 42,
        20..170 => 0,
        170..240 => u32::MAX,
        287 => 0x8000_0001,
        _ => 0,
    });
    let runs = offset_runs(&ids, &starts);
    let mut out = ordered.clone();
    apply_runs(&mut out, &runs).unwrap();
    assert_eq!(out, ids);
    // The displacement changes to 0x8000_0001 and back each need five bytes.
    assert_eq!(
        runs,
        [
            0, 84, 20, 83, 0x96, 1, 1, 70, 2, 47, 0xfd, 0xff, 0xff, 0xff, 15, 1, 0xfe, 0xff, 0xff,
            0xff, 15, 12
        ]
    );
    assert_eq!(offset_runs(&ordered, &starts), [0xac, 0x02]);
    for n in 0..runs.len() {
        assert!(apply_runs(&mut out, &runs[..n]).is_err());
    }
    for bad in [&[0, 1, 0][..], &[0, 7, 0xad, 2], &[0xad, 2], &[0xac, 2, 0]] {
        assert!(apply_runs(&mut out, bad).is_err());
    }
    // A single exception does not disable projection of the other 299 ids.
    let mut data = Vec::new();
    let mut offsets = Vec::new();
    let mut ends = Vec::new();
    let first = 300usize * 4;
    for i in 0..300 {
        let offset = first + data.len();
        ends.push(offset);
        offsets.extend(((offset + usize::from(i == 178)) as u32).to_le_bytes());
        data.extend([1, b'x', 0]);
    }
    offsets.extend(data);
    let size = offsets.len();
    ends.push(size);
    let layout = super::super::Layout::Dex(Layout(vec![
        Section {
            tag: STRING_ID,
            range: 0..first,
            ends: Vec::new(),
        },
        Section {
            tag: STRING,
            range: first..size,
            ends,
        },
    ]));
    let plan = layout.encode(&offsets, 0..size).unwrap();
    assert_eq!(plan[1], OFFSET_RUNS);
    let mut dst = vec![0; size];
    super::super::restore(&plan, &mut dst).unwrap();
    assert_eq!(dst, offsets);
}

#[test]
fn quartet_and_header_spills_recover_full_widths() {
    let mut packed: [Vec<u8>; 2] = Default::default();
    let cases = [[0, 1, 2, 3], [3, 4, 5, 6], [128, 32768, 65536, u32::MAX]];
    for a in cases {
        pack_counts(&mut packed, a);
    }
    let mut cols = packed.each_ref().map(|v| Cursor(v));
    for a in cases {
        assert_eq!(unpack_counts::<4>(&mut cols).unwrap(), a);
    }
    finish(&cols).unwrap();
    let mut bad = [Cursor(&[0x40]), Cursor(&[])];
    assert!(unpack_counts::<3>(&mut bad).is_err());
    let mut overflow = [Cursor(&[3]), Cursor(&[255, 255, 255, 255, 15])];
    assert!(unpack_counts::<4>(&mut overflow).is_err());
    let mut method = Vec::new();
    let mut ends = vec![0];
    for (r, i, o, t) in [
        (14u16, 14u16, 14u16, 0u16),
        (65535, 15, 65535, 15),
        (0, 65535, 15, 16),
        (15, 0, 0, 1),
    ] {
        for v in [r, i, o, t] {
            method.extend(v.to_le_bytes());
        }
        method.extend([0; 8]);
        if t != 0 {
            method.extend(std::iter::repeat_n(117, t as usize * 8));
            method.push(0);
        }
        ends.push(method.len());
    }
    let plan = encode_code(&method, &ends, None).unwrap();
    let mut out = vec![7; method.len()];
    restore_code(&plan, &mut out, None).unwrap();
    assert_eq!(out, method);
    let mut large = Vec::new();
    var(&mut large, 65521);
    assert!(size_field(15, &mut Cursor(&large)).is_err());
}

#[test]
fn references_preserve_rare_ids_deltas_ranges_and_empty_tables() {
    // The 256th distinct use cannot fit in the one-byte table. All
    // identifiers, including 65535, remain representable with escapes.
    let mut cols: [Vec<u8>; N] = Default::default();
    let mut raw = Vec::new();
    for _ in 0..5 {
        raw.extend((0..=255u16).flat_map(u16::to_le_bytes));
    }
    raw.extend(
        [u16::MAX, 0, 0x8000, 123]
            .into_iter()
            .flat_map(u16::to_le_bytes),
    );
    for c in &mut cols[STR..] {
        c.clone_from(&raw);
    }
    references::pack(&mut cols, false);
    let mut streams = cols.each_ref().map(|v| Cursor(v));
    let mut lookup = references::Reader::open(&mut streams, false).unwrap();
    for (i, lane) in streams.iter_mut().enumerate().skip(STR) {
        for &id in raw.as_chunks::<2>().0 {
            assert_eq!(lookup.read(i, lane).unwrap(), u16::from_le_bytes(id));
        }
    }
    lookup.finish().unwrap();
    finish(&streams).unwrap();
    for op in 0x6e..=0x72 {
        assert_eq!(site_column(op), site_column(op + 6));
    }
    assert_eq!(site_column(0x23), site_column(0x25));
    assert_ne!(site_column(0x1c), site_column(0x22));
    let mut broken = cols.each_ref().map(|v| Cursor(v));
    broken[STR] = Cursor(&[0, 1, 0]);
    let mut lookup = references::Reader::open(&mut broken, false).unwrap();
    assert!(lookup.read(STR, &mut broken[STR]).is_err());
}

#[test]
fn assigning_different_registers_cannot_change_member_labels() {
    let (mut bytes, layout) = separated(true);
    let mut baseline = None;
    for register in 0..16 {
        // Two invoke-virtual instructions with unchanged method ids. Move
        // their operands across all 4-bit register values and change the
        // local/argument boundary in the method header at the same time.
        for start in [256, 280] {
            bytes[start] = 16;
            bytes[start + 2] = 16 - register;
            bytes[start + 20] = register;
        }
        let plan = layout.encode(&bytes, 0..bytes.len()).unwrap();
        let mut src = Cursor(&plan[1..]);
        assert_eq!(src.byte().unwrap(), 0);
        let n = src.var().unwrap();
        src.take(n as usize).unwrap();
        assert_eq!(src.byte().unwrap(), DIRECTORY_CODE);
        src.var().unwrap();
        let n = src.var().unwrap();
        let mut body = Cursor(src.take(n as usize).unwrap());
        assert_eq!(body.var().unwrap(), 2);
        let lanes = columns::<N>(body.0).unwrap();
        let ids = lanes[site_column(0x6e)].0;
        assert_eq!(ids, baseline.get_or_insert_with(|| ids.to_vec()).as_slice());
        let mut dst = vec![0; bytes.len()];
        super::super::restore(&plan, &mut dst).unwrap();
        assert_eq!(dst, bytes);
    }
}
