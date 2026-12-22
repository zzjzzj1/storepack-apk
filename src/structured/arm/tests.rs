use super::*;
fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|w| w.to_le_bytes()).collect()
}

#[test]
fn branch_opcodes_stay_in_the_main_stream() {
    let pc = 0xffff_fff0u32;
    let dest = 0x01fe_dcbau32;
    let mut insns: Vec<u32> = (0..16)
        .map(|i| {
            let op = if i % 2 == 0 { B } else { BL };
            op | (dest.wrapping_sub((pc >> 2) + i) & MASK)
        })
        .collect();
    insns.extend([B | MASK, B | 0x200_0000, BL | 1, BL | MASK, B, BL]);
    let raw = words(&insns);
    let dict = dictionary(&raw, pc);
    assert_eq!(dict, [dest]);
    for refs in [&[][..], &dict] {
        let plan = encode_text(&raw, pc, refs).unwrap();
        let [_, _, jumps, calls, _, code] = columns(&plan).unwrap();
        assert!(!jumps.0.is_empty() && !calls.0.is_empty());
        for (src, dst) in insns.iter().zip(code.0.as_chunks::<4>().0) {
            assert_eq!(*src & !MASK, u32::from_le_bytes(*dst) & !MASK);
        }
        let mut out = vec![0; raw.len()];
        restore_text::<false>(&plan, &mut out).unwrap();
        assert_eq!(out, raw);
        for len in 0..plan.len() {
            assert!(restore_text::<false>(&plan[..len], &mut out).is_err());
        }
    }
}

#[test]
fn pages_and_low_operands_have_no_pairing_state() {
    let mut data = vec![
        0xb000_0001,
        0x910a_ac21,
        0xf940_8402,
        0xd65f_03c0,
        0xffff_ffff,
    ];
    data.extend([0x910a_ac21; 16]);
    data.extend([
        0xf0ff_ffe0,
        0x9000_001f,
        0x5400_0021,
        0xd2bf_ffe0,
        0xd100_03e0,
    ]);
    let raw = words(&data);
    for pc in [0, 0xffc, 0xffff_fff0] {
        let text = encode_text(&raw, pc, &[]).unwrap();
        let [_, _, _, _, _, code] = columns(&text).unwrap();
        assert_eq!(&code.0[4..84], &raw[4..84]);
        let mut out = vec![0; raw.len()];
        restore_text::<false>(&text, &mut out).unwrap();
        assert_eq!(out, raw);
        for &profile in PROFILES {
            let mut split = operands::encode(&text, profile).unwrap().unwrap();
            restore_text::<true>(&split, &mut out).unwrap();
            assert_eq!(out, raw);
            for at in 0..split.len() {
                assert!(restore_text::<true>(&split[..at], &mut out).is_err())
            }
            split.push(1);
            assert!(restore_text::<true>(&split, &mut out).is_err());
        }
    }
}

#[test]
fn invalid_labels_and_displacements_are_rejected() {
    fn bad(w: u32, refs: &[u32], value: u32) {
        let mut lane = Vec::new();
        var(&mut lane, value);
        let [mut b, mut bl, mut pages] = std::array::from_fn(|_| Vec::new());
        if adrp(w) {
            pages = lane
        } else if w & !MASK == B {
            b = lane
        } else {
            bl = lane
        }
        let mut table = Vec::new();
        var(&mut table, refs.len() as u32);
        for &v in refs {
            var(&mut table, v);
        }
        let data = join(&[words(&[0]), table, b, bl, pages, words(&[w])]);
        assert!(restore_text::<false>(&data, &mut [0; 4]).is_err());
    }
    bad(B | 2, &[1], 3);
    bad(B | 1, &[], 0);
    bad(BL, &[], MASK + 1);
    bad(BL, &[MASK + 1], 1);
    bad(PAGE, &[], PAGE_MASK + 1);
    bad(PAGE | (1 << 5), &[], 0);
}

#[test]
fn split_only_replaces_text_in_a_mixed_plan() {
    let mut data = vec![0xab; 8];
    for _ in 0..2 {
        data.extend(0x54ff_ffe1u32.to_le_bytes());
        data.extend([0xcd; 4]);
    }
    let mut plan = Plan {
        data: &data,
        pos: 0,
        end: data.len(),
        out: vec![0xff, 0xff, 0xff, 0xff, 0xff, super::super::SCHEMA],
    };
    for i in [8, 16] {
        let text = encode_text(&data[i..i + 4], i as u32, &[]).unwrap();
        plan.push(i..i + 4, TEXT, &text).unwrap();
    }
    plan.raw(data.len()).unwrap();
    let alt = split_operands(&plan.out, 5, PROFILES[0]).unwrap().unwrap();
    assert_eq!(&alt[..5], &[0xff; 5]);
    let mut out = vec![0; data.len()];
    super::super::restore(&alt[5..], &mut out).unwrap();
    assert_eq!(out, data);
    assert!(split_operands(&alt, 5, PROFILES[0]).unwrap().is_none());
}

#[test]
fn unwind_records_include_indices_outside_the_fragment() {
    let frames = [
        8u32,
        0,
        0xfeed,
        16,
        16,
        0xffff_fffe,
        12,
        0x9876,
        12,
        36,
        44,
        48,
    ];
    let data: Vec<_> = frames.into_iter().flat_map(u32::to_le_bytes).collect();
    for bounds in [&[0, 12, 32, 48][..], &[12, 32, 48]] {
        let body = encode_eh(&data, bounds).unwrap();
        let src = &data[bounds[0]..];
        let mut out = vec![0; src.len()];
        restore_eh(&body, &mut out).unwrap();
        assert_eq!(src, out);
    }
}

#[test]
fn label_deltas_cover_zero_last_and_reject_wraparound() {
    let raw = words(&[BL, B | (MASK - 1), BL | MASK, B | 0x0200_0000]);
    let bytes = encode_text(&raw, 0, &[0, MASK]).unwrap();
    let [_, table, _, _, _, code] = columns(&bytes).unwrap();
    assert_eq!(read_dictionary(table, 4).unwrap(), [0, MASK]);
    assert_eq!(dword(code.0, 0).unwrap(), BL | 1);
    assert_eq!(dword(code.0, 4).unwrap(), B | 2);
    let mut out = vec![0; raw.len()];
    restore_text::<false>(&bytes, &mut out).unwrap();
    assert_eq!(raw, out);

    for nums in [
        &[2u32, 0, 0][..],
        &[2, MASK, 1],
        &[1, MASK + 1],
        &[0, 1],
        &[1],
        &[65536],
    ] {
        let mut data = Vec::new();
        for &v in nums {
            var(&mut data, v);
        }
        assert!(read_dictionary(Cursor(&data), 4).is_err());
    }
}

#[test]
fn opcode_bits_and_page_boundaries_are_independent_of_following_words() {
    let pc = 0xffff_fffc;
    let mut insns = vec![B, BL, BL | MASK, B | MASK];
    for page in [0, 1, 2, 3, 4, 0x0f_ffff, 0x10_0000, PAGE_MASK] {
        for register in 0..=31 {
            insns.push(PAGE | ((page & 3) << 29) | ((page >> 2) << 5) | register);
            insns.push(0x9100_0000 | (4095 << 10) | (register << 5) | register);
            insns.push(0xf940_0000 | (4095 << 10) | (register << 5) | register);
        }
    }
    let bytes = words(&insns);
    let plan = encode_text(&bytes, pc, &[0, MASK]).unwrap();
    let [_, _, _, _, _, text] = columns(&plan).unwrap();
    for (index, &v) in insns.iter().enumerate().skip(4) {
        let actual = dword(text.0, index * 4).unwrap();
        assert_eq!(actual, if adrp(v) { PAGE | (v & 31) } else { v });
    }
    let mut out = vec![0; bytes.len()];
    restore_text::<false>(&plan, &mut out).unwrap();
    assert_eq!(out, bytes);
    let split = operands::encode(&plan, *PROFILES.last().unwrap())
        .unwrap()
        .unwrap();
    restore_text::<true>(&split, &mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn unwind_columns_preserve_arbitrary_words_and_discontiguous_coverage() {
    let data = words(&[
        4,
        0,
        12,
        12,
        u32::MAX,
        0,
        12,
        28,
        0x8000_0000,
        u32::MAX,
        8,
        0,
        0xff00_00ff,
        16,
        16,
        1,
        0x8000_0000,
        0xdead_beef,
    ]);
    let ends = [0, 8, 24, 40, 52, 72];
    for lo in 0..ends.len() - 1 {
        for hi in lo + 1..ends.len() {
            let blob = encode_eh(&data, &ends[lo..=hi]).unwrap();
            let expected = &data[ends[lo]..ends[hi]];
            let mut out = vec![0; expected.len()];
            restore_eh(&blob, &mut out).unwrap();
            assert_eq!(out, expected);
            for j in 0..blob.len() {
                assert!(restore_eh(&blob[..j], &mut out).is_err());
            }
            assert!(restore_eh(&blob, &mut out[1..]).is_err());
        }
    }
    // Tagging an FDE whose decoded CIE id is zero would turn it into a CIE.
    let bad = join(&[vec![1], vec![8], vec![0], vec![0], vec![], vec![]]);
    assert!(restore_eh(&bad, &mut [0; 16]).is_err());
}

#[test]
fn unwind_records_straddling_cuts_and_terminators_are_copied_verbatim() {
    // A section-name table, an executable word and an .eh_frame section.
    for sentinel in [0, u32::MAX, 3, 900] {
        let mut bytes = vec![0u8; 340];
        bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
        bytes[18] = 183;
        bytes[40] = 64;
        bytes[58] = 64;
        bytes[60] = 4;
        bytes[62] = 1;
        bytes[320..331].copy_from_slice(b"\0.eh_frame\0");
        for (index, name, typ, flags, addr, offset, n) in [
            (1, 0, 3, 0, 0, 320, 11),
            (2, 0, 1, 4, 0x1000, 336, 4),
            (3, 1, 1, 2, 0x2000, 340, 36),
        ] {
            for (p, v) in [
                (0, name),
                (4, typ),
                (8, flags),
                (16, addr),
                (24, offset),
                (32, n),
            ] {
                put(&mut bytes, 64 + index * 64 + p, v);
            }
        }
        put(&mut bytes, 336, BL | 1);
        bytes.extend(words(&[8, 0, 0x1234, 12, 16, 0xffff_0078, 51, sentinel, 0]));
        let elf = Layout::parse(&bytes).unwrap();
        assert_eq!(elf.0[1].frames, [340, 352, 368]);
        let layout = super::super::Layout::Arm64(elf);
        for cut in 336..bytes.len() {
            let mut out = vec![0x55; bytes.len()];
            for range in [0..cut, cut..bytes.len()] {
                let plan = layout.encode(&bytes, range.clone()).unwrap();
                super::super::restore(&plan, &mut out[range]).unwrap();
            }
            assert_eq!(out, bytes);
        }
    }
}

#[test]
fn immediate_reader_agrees_with_the_wire_reader_on_short_long_and_invalid_inputs() {
    fn check(bytes: &[u8]) {
        let mut fast = Cursor(bytes);
        let mut ordinary = fast;
        let a = immediate(&mut fast).map_err(|e| e.kind());
        let b = ordinary.var().map_err(|e| e.kind());
        assert_eq!(a, b);
        assert_eq!(fast.0, ordinary.0);
    }
    // Include every possible two-byte prefix followed by both types of
    // third byte, as well as bounded tails and an overflowing fifth byte.
    for head in 0u16..=u16::MAX {
        let [a, b] = head.to_le_bytes();
        check(&[a, b]);
        check(&[a, b, 0x7f, 0xaa]);
        check(&[a, b, 0x80, 0x7f]);
    }
    for bytes in [
        &[][..],
        &[0],
        &[0x80],
        &[0xff; 5],
        &[0xff, 0xff, 0xff, 0xff, 0x0f],
        &[0xff, 0xff, 0xff, 0xff, 0x10],
    ] {
        check(bytes);
    }
}
