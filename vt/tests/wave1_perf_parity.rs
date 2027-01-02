use std::num::NonZeroU16;

use retty_vt::{GridWireState, Parser, Screen};

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v).unwrap()
}

fn assert_screens_equal(a: &Screen, b: &Screen, ctx: &str) {
    assert_eq!(a.size(), b.size(), "{ctx}: size mismatch");
    assert_eq!(
        a.cursor_position(),
        b.cursor_position(),
        "{ctx}: cursor mismatch"
    );
    assert_eq!(
        a.alternate_screen(),
        b.alternate_screen(),
        "{ctx}: alt screen mismatch"
    );
    assert_eq!(a.hide_cursor(), b.hide_cursor(), "{ctx}: hide_cursor");
    assert_eq!(
        a.application_cursor(),
        b.application_cursor(),
        "{ctx}: app_cursor"
    );
    assert_eq!(
        a.application_keypad(),
        b.application_keypad(),
        "{ctx}: app_keypad"
    );
    assert_eq!(
        a.bracketed_paste(),
        b.bracketed_paste(),
        "{ctx}: bracketed_paste"
    );
    assert_eq!(a.autowrap(), b.autowrap(), "{ctx}: autowrap");
    assert_eq!(
        a.grapheme_cluster_mode(),
        b.grapheme_cluster_mode(),
        "{ctx}: dec2027"
    );
    assert_eq!(a.cursor_style(), b.cursor_style(), "{ctx}: cursor_style");
    assert_eq!(
        a.mouse_protocol_mode(),
        b.mouse_protocol_mode(),
        "{ctx}: mouse_mode"
    );
    assert_eq!(
        a.mouse_protocol_encoding(),
        b.mouse_protocol_encoding(),
        "{ctx}: mouse_enc"
    );
    assert_eq!(
        a.keyboard_flags(),
        b.keyboard_flags(),
        "{ctx}: keyboard_flags"
    );
    assert_eq!(
        a.modify_other_keys(),
        b.modify_other_keys(),
        "{ctx}: modify_other_keys"
    );

    let (rows, cols) = a.size();
    for r in 0..rows.get() {
        assert_eq!(a.row_wrapped(r), b.row_wrapped(r), "{ctx}: wrap row {r}");
        for c in 0..cols.get() {
            assert_eq!(a.cell(r, c), b.cell(r, c), "{ctx}: cell ({r},{c})");
        }
    }
}

fn snapshot_hashes(screen: &Screen) -> Vec<u64> {
    let rows = screen.size().0.get();
    (0..rows).map(|r| screen.visible_row_hash(r)).collect()
}

fn assert_row_gen_covers_all_hash_changes(
    prev_hashes: &[u64],
    prev_gens: &[u64],
    screen: &Screen,
    ctx: &str,
) {
    let rows = usize::from(screen.size().0.get());
    assert_eq!(screen.row_generations().len(), rows, "{ctx}: row_gen len");
    if prev_hashes.len() != rows {
        return;
    }
    for r in 0..rows {
        let cur_hash = screen.visible_row_hash(r as u16);
        let cur_gen = screen.row_generation(r as u16);
        assert_ne!(cur_gen, 0, "{ctx}: row {r} gen must be nonzero");
        if cur_hash != prev_hashes[r] {
            assert_ne!(
                cur_gen, prev_gens[r],
                "{ctx}: row {r} content hash changed ({:#x} -> {:#x}) without bumping row_gen ({})",
                prev_hashes[r], cur_hash, cur_gen
            );
        }
    }
}

#[test]
fn row_gen_invalidation_covers_every_mutation_and_scroll_path() {
    let mut p = Parser::new(nz(8), nz(20), 64);

    let ops: &[(&str, &[u8])] = &[
        ("ascii_write", b"hello world"),
        ("cjk_write", "中文测试".as_bytes()),
        ("combining", "e\u{0301}".as_bytes()),
        ("tab", b"\tX"),
        ("rep", b"\x1b[3b"),
        ("ich", b"\x1b[1;2H\x1b[2@"),
        ("dch", b"\x1b[1;2H\x1b[1P"),
        ("ech", b"\x1b[1;3H\x1b[2X"),
        ("el_right", b"\x1b[1;5H\x1b[0K"),
        ("el_left", b"\x1b[1;4H\x1b[1K"),
        ("el_all", b"\x1b[1;1H\x1b[2K"),
        (
            "fill_rows",
            b"\x1b[1;1Hr0\r\nr1\r\nr2\r\nr3\r\nr4\r\nr5\r\nr6\r\nr7",
        ),
        ("scroll_up_lf", b"\r\nr8"),
        ("scroll_up_su", b"\x1b[2S"),
        ("scroll_down_sd", b"\x1b[2T"),
        ("decstbm_il", b"\x1b[2;6r\x1b[3;1H\x1b[2L"),
        ("decstbm_dl", b"\x1b[3;1H\x1b[1M"),
        ("decstbm_ri", b"\x1b[2;1H\x1bM"),
        ("reset_margins", b"\x1b[r"),
        ("ed_below", b"\x1b[5;2H\x1b[0J"),
        ("ed_above", b"\x1b[3;2H\x1b[1J"),
        ("ed_row1_above", b"\x1b[2;1H\x1b[1J"),
        ("decaln", b"\x1b#8"),
        ("deccolm_on", b"\x1b[?3h"),
        ("deccolm_off", b"\x1b[?3l"),
        ("ed_all", b"abc\x1b[2J"),
        ("alt_1049_enter", b"prim\x1b[?1049halt_text"),
        ("alt_1049_exit", b"\x1b[?1049l"),
        ("alt_1047_enter", b"\x1b[?1047halt1047"),
        ("alt_1047_exit", b"\x1b[?1047l"),
        ("alt_47_enter", b"\x1b[?47halt47"),
        ("alt_47_exit", b"\x1b[?47l"),
        (
            "dec2027_widen_shrink",
            "\x1b[?2027h\x1b[1;1H\u{26A0}\u{FE0F}\u{FE0E}".as_bytes(),
        ),
        (
            "dec2027_widen_right_edge",
            "\x1b[8;20H\u{26A0}\u{FE0F}".as_bytes(),
        ),
        ("ris_reset", b"\x1bc"),
    ];

    for &(name, seq) in ops {
        let prev_h = snapshot_hashes(p.screen());
        let prev_g = p.screen().row_generations().to_vec();
        p.process(seq);
        assert_row_gen_covers_all_hash_changes(&prev_h, &prev_g, p.screen(), name);
    }

    // Also verify scrollback navigation, advance_image, and resize invalidate cleanly.
    for i in 0..20 {
        p.process(format!("hist-{i:02}\r\n").as_bytes());
    }
    let before_sb = p.screen().row_generations().to_vec();
    p.screen_mut().set_scrollback(5);
    assert_ne!(p.screen().row_generations(), before_sb.as_slice());

    let before_clear_sb = p.screen().row_generations().to_vec();
    p.screen_mut().clear_scrollback();
    assert_ne!(p.screen().row_generations(), before_clear_sb.as_slice());

    let before_img_seq = p.screen().scroll_seq();
    p.process(b"\x1b[8;1Hbottom");
    p.screen_mut().advance_image(2);
    assert!(p.screen().scroll_seq() > before_img_seq);

    let before_resize = p.screen().row_generations().to_vec();
    p.set_size(nz(10), nz(16));
    assert_eq!(p.screen().row_generations().len(), 10);
    assert_ne!(&p.screen().row_generations()[..8], before_resize.as_slice());

    // Untouched rows must keep their exact generation across targeted edits.
    let gens_before_row3 = p.screen().row_generations().to_vec();
    p.process(b"\x1b[4;1Hedited");
    for (r, &prev_gen) in gens_before_row3.iter().enumerate() {
        if r == 3 {
            assert_ne!(p.screen().row_generations()[r], prev_gen);
        } else {
            assert_eq!(
                p.screen().row_generations()[r],
                prev_gen,
                "untouched row {r} generation should not change"
            );
        }
    }
}

#[test]
fn zero_copy_row_cells_and_cell_ref_match_owned_cell_exactly() {
    let mut p = Parser::new(nz(6), nz(16), 32);
    p.process(
        "\x1b[?2027h\
\x1b[1;3;4:3;9;38;2;12;34;56;48;5;201mHi\x1b[m \x1b[2;7;8;4:2m中文\x1b[m\r\n\
\x1b[4:4;31;42me\u{0301}🚀👨‍👩‍👧‍👦\x1b[m\r\n\
\x1b[4:5;94;103m123456789012345中\x1b[m\r\n\
\tTAB\x1b[4:1mUNDER\x1b[m"
            .as_bytes(),
    );

    let s = p.screen();
    let (rows, cols) = s.size();
    for r in 0..rows.get() {
        let iter = s.visible_row_cells(r).expect("visible row");
        assert_eq!(iter.len(), usize::from(cols.get()));
        assert!(!iter.is_empty());

        let forward: Vec<_> = iter.clone().collect();
        let mut backward: Vec<_> = iter.clone().rev().collect();
        backward.reverse();
        assert_eq!(forward.len(), backward.len());

        for c in 0..cols.get() {
            let owned = s.cell(r, c).expect("owned cell");
            let cref = s.cell_ref(r, c).expect("cell_ref");
            let from_row = iter.get(usize::from(c)).expect("row_cells.get");
            let from_iter = forward[usize::from(c)];
            let from_rev = backward[usize::from(c)];

            for sample in [cref, from_row, from_iter, from_rev] {
                assert_eq!(sample.to_cell(), owned, "to_cell ({r},{c})");
                assert_eq!(sample.has_contents(), owned.has_contents());
                assert_eq!(sample.is_wide(), owned.is_wide());
                assert_eq!(sample.is_wide_continuation(), owned.is_wide_continuation());
                assert_eq!(sample.fgcolor(), owned.fgcolor());
                assert_eq!(sample.bgcolor(), owned.bgcolor());
                assert_eq!(sample.bold(), owned.bold());
                assert_eq!(sample.dim(), owned.dim());
                assert_eq!(sample.italic(), owned.italic());
                assert_eq!(sample.underline(), owned.underline());
                assert_eq!(sample.underline_style(), owned.underline_style());
                assert_eq!(sample.concealed(), owned.concealed());
                assert_eq!(sample.strikethrough(), owned.strikethrough());
                assert_eq!(sample.inverse(), owned.inverse());

                let mut s_buf = String::new();
                sample.write_contents(&mut s_buf);
                assert_eq!(s_buf, owned.contents(), "write_contents ({r},{c})");

                let mut stack = [0u8; 22];
                assert_eq!(
                    sample.encode_contents(&mut stack),
                    owned.contents(),
                    "encode_contents ({r},{c})"
                );
            }
        }
    }
    assert!(s.visible_row_cells(rows.get()).is_none());
    assert!(s.cell_ref(rows.get(), 0).is_none());
    assert!(s.cell_ref(0, cols.get()).is_none());
}

#[test]
fn grid_wire_v2_op_scroll_round_trips_up_down_partial_and_dirty_while_v1_stays_compat() {
    let mut src = Parser::new(nz(12), nz(30), 200);
    for r in 0..12 {
        src.process(format!("\x1b[{};1Hrow-{r:02} alpha beta gamma", r + 1).as_bytes());
    }

    // 1. v1 encoder MUST always emit version=1 even after scrolling (Protocol 23 compat).
    let mut st_v1 = GridWireState::default();
    let mut dst_v1 = Parser::new(nz(12), nz(30), 0);
    let (full_v1, inc) = src.screen().encode_viewport_patch(Some(&mut st_v1));
    assert!(!inc);
    assert_eq!(full_v1[1], 1);
    dst_v1.screen_mut().apply_viewport_patch(&full_v1).unwrap();

    // 2. v2 encoder starts with full frame (version=1), then uses version=2 OP_SCROLL on scrolls.
    let mut st_v2 = GridWireState::default();
    let mut dst_v2 = Parser::new(nz(12), nz(30), 0);
    let (full_v2, inc) = src.screen().encode_viewport_patch_v2(Some(&mut st_v2));
    assert!(!inc);
    dst_v2.screen_mut().apply_viewport_patch(&full_v2).unwrap();

    let steps: &[(&str, &[u8], bool)] = &[
        ("scroll_up_1_blank", b"\x1b[12;1H\n", true),
        (
            "scroll_up_1_with_text",
            b"\x1b[12;1H\nnew bottom line",
            true,
        ),
        ("scroll_up_3_coalesced", b"\x1b[12;1H\nL1\r\nL2\r\nL3", true),
        ("scroll_down_2", b"\x1b[2T", true),
        ("scroll_down_1_ri", b"\x1b[1;1H\x1bMtop_inserted", true),
        (
            "partial_decstbm_up",
            b"\x1b[3;10r\x1b[10;1H\ninside region\x1b[r",
            true,
        ),
        (
            "partial_decstbm_down",
            b"\x1b[3;10r\x1b[3;1H\x1bMtop of region\x1b[r",
            true,
        ),
        (
            "scroll_plus_extra_dirty_rows",
            b"\x1b[12;1H\nbottom_dirty\x1b[1;1Hheader_dirty\x1b[6;5Hmid_dirty",
            true,
        ),
        (
            "single_row_dirty_no_scroll",
            b"\x1b[4;1Hjust_one_row",
            false,
        ),
        ("noop_frame", b"", false),
    ];

    for &(label, bytes, expect_v2) in steps {
        src.process(bytes);

        let (p1, inc1) = src.screen().encode_viewport_patch(Some(&mut st_v1));
        assert!(inc1, "{label}: v1 should be incremental");
        assert_eq!(p1[1], 1, "{label}: v1 encoder must never emit version 2");
        assert_eq!(dst_v1.screen_mut().apply_viewport_patch(&p1), Ok(true));
        assert_screens_equal(src.screen(), dst_v1.screen(), &format!("v1:{label}"));

        let (p2, inc2) = src.screen().encode_viewport_patch_v2(Some(&mut st_v2));
        assert!(inc2, "{label}: v2 should be incremental");
        if expect_v2 {
            assert_eq!(p2[1], 2, "{label}: expected v2 OP_SCROLL packet");
            assert!(
                p2.len() < p1.len(),
                "{label}: expected v2 ({}) smaller than v1 ({})",
                p2.len(),
                p1.len()
            );
        } else {
            assert_eq!(p2[1], 1, "{label}: non-scroll patch should stay v1");
        }
        assert_eq!(dst_v2.screen_mut().apply_viewport_patch(&p2), Ok(true));
        assert_screens_equal(src.screen(), dst_v2.screen(), &format!("v2:{label}"));
    }

    // 3. Reusing GridWireState on a different Screen instance must force a full frame (no false hit).
    let mut other = Parser::new(nz(12), nz(30), 0);
    other.process(b"brand new screen");
    let (patch, inc) = other.screen().encode_viewport_patch_v2(Some(&mut st_v2));
    assert!(
        !inc,
        "different Screen instance must not use incremental state"
    );
    assert_eq!(dst_v2.screen_mut().apply_viewport_patch(&patch), Ok(false));
    assert_screens_equal(other.screen(), dst_v2.screen(), "different_screen");
}

#[test]
fn grid_wire_v2_rejects_malformed_scroll_ops_without_mutating_screen() {
    let mut src = Parser::new(nz(8), nz(16), 20);
    for r in 0..8 {
        src.process(format!("\x1b[{};1Hline-{r}", r + 1).as_bytes());
    }
    let mut st = GridWireState::default();
    let (full, _) = src.screen().encode_viewport_patch_v2(Some(&mut st));
    let mut dst = Parser::new(nz(8), nz(16), 0);
    dst.screen_mut().apply_viewport_patch(&full).unwrap();
    let snap = dst.screen().contents();

    src.process(b"\x1b[8;1H\nscrolled");
    let (valid_v2, inc) = src.screen().encode_viewport_patch_v2(Some(&mut st));
    assert!(inc);
    assert_eq!(valid_v2[1], 2);

    // Truncation at every byte must fail without mutating dst.
    for len in 0..valid_v2.len() {
        assert!(
            dst.screen_mut()
                .apply_viewport_patch(&valid_v2[..len])
                .is_err()
        );
        assert_eq!(dst.screen().contents(), snap);
    }

    // Unknown scroll opcode (offset 20).
    let mut bad_op = valid_v2.clone();
    bad_op[20] = 0x7f;
    assert!(dst.screen_mut().apply_viewport_patch(&bad_op).is_err());
    assert_eq!(dst.screen().contents(), snap);

    // Invalid top >= bottom (top=5, bottom=5).
    let mut bad_range = valid_v2.clone();
    bad_range[21..23].copy_from_slice(&5u16.to_be_bytes());
    bad_range[23..25].copy_from_slice(&5u16.to_be_bytes());
    assert!(dst.screen_mut().apply_viewport_patch(&bad_range).is_err());
    assert_eq!(dst.screen().contents(), snap);

    // Zero delta.
    let mut zero_delta = valid_v2.clone();
    zero_delta[25..27].copy_from_slice(&0i16.to_be_bytes());
    assert!(dst.screen_mut().apply_viewport_patch(&zero_delta).is_err());
    assert_eq!(dst.screen().contents(), snap);

    // Delta >= region height (height = 8, delta = 8).
    let mut huge_delta = valid_v2.clone();
    huge_delta[25..27].copy_from_slice(&8i16.to_be_bytes());
    assert!(dst.screen_mut().apply_viewport_patch(&huge_delta).is_err());
    assert_eq!(dst.screen().contents(), snap);

    // Non-incremental flag with scroll_count > 0.
    let mut non_inc = valid_v2.clone();
    non_inc[2] &= !1;
    assert!(dst.screen_mut().apply_viewport_patch(&non_inc).is_err());
    assert_eq!(dst.screen().contents(), snap);

    // Valid packet still applies cleanly after all rejected frames.
    assert_eq!(dst.screen_mut().apply_viewport_patch(&valid_v2), Ok(true));
    assert_screens_equal(src.screen(), dst.screen(), "after_malformed_v2");
}

#[test]
fn batch_ascii_and_utf8_match_single_byte_parsing_across_all_edge_cases() {
    let mut stream: Vec<u8> = Vec::new();
    // 1. Plain ASCII + wrap + scroll + CRLF
    for i in 0..30 {
        stream.extend_from_slice(
            format!(
                "line {i:02}: abcdefghijklmnopqrstuvwxyz 0123456789 ABCDEFGHIJKLMNOPQRSTUVWXYZ!\r\n"
            )
            .as_bytes(),
        );
    }
    // 2. DECAWM off + overwrite right margin + DECAWM on
    stream.extend_from_slice(b"\x1b[?7l\x1b[2;15HABCDEFGH\x1b[?7hXY");
    // 3. IRM insert mode + exit IRM
    stream.extend_from_slice(b"\x1b[4h\x1b[3;2HINS\x1b[4l");
    // 4. DEC Special Graphics charset via G0, G1, SO/SI, DECSC/DECRC
    stream.extend_from_slice(b"\x1b(0lqqk\x1b7\x1b(Bnorm\x1b8x\x1b)0\x0emqqj\x0f\x1b(Bback\r\n");
    // 5. SGR truecolor + underline color (template.extra = Some) + reset
    stream.extend_from_slice(b"\x1b[38;2;1;2;3;58:2::255:0:128;4:3mstyled ASCII run\x1b[m\r\n");
    // 6. Overwriting left half, right half, middle, and wrapped leading spacer of CJK wide chars
    stream.extend_from_slice("\x1b[5;1H中文测试ABCD".as_bytes());
    stream.extend_from_slice(b"\x1b[5;2HXX"); // splits '中' (spacer at col 1) and '文' (lead at col 2)
    stream.extend_from_slice("\x1b[6;20H中".as_bytes()); // wraps wide char onto row 7 with LEADING_WIDE_CHAR_SPACER on row 6 col 19
    stream.extend_from_slice(b"\x1b[7;1Hok"); // overwrites wrapped wide char at col 0..2, clearing prev leading spacer
    // 7. DEC 2027 grapheme clusters + Arabic Prepend before ASCII + Hangul + flags + ZWJ + VS16/VS15
    stream.extend_from_slice(
        "\x1b[?2027h\r\n中文混合 ASCII \u{0600}a \u{1100}\u{1161}\u{11A8} 🇺🇸🇯🇵 👍🏽 🚀👨‍👩‍👧‍👦 \u{26A0}\u{FE0F} \u{26A0}\u{FE0F}\u{FE0E} क\u{094D}ष\r\n"
            .as_bytes(),
    );
    // 8. Truncated/invalid UTF-8 followed immediately by printable ASCII + ESC
    stream.extend_from_slice(b"\xe4\xb8hello\xffworld\xc2\x1b[32mgreen\x1b[m");
    // 9. LNM mode (\n implies \r\n)
    stream.extend_from_slice(b"\x1b[20hfirst\nsecond\x1b[20l");
    // 10. Non-Kitty APC / SOS / PM / unknown DCS followed by ASCII
    stream.extend_from_slice(
        b"\x1b_ignored\x1b\\after_apc\x1bXsos\x1b\\after_sos\x1b^pm\x1b\\after_pm",
    );

    let mut bulk = Parser::new(nz(10), nz(20), 100);
    let mut byte_by_byte = Parser::new(nz(10), nz(20), 100);

    bulk.process(&stream);
    for &b in &stream {
        byte_by_byte.process(&[b]);
    }
    assert_screens_equal(bulk.screen(), byte_by_byte.screen(), "bulk_vs_1byte");
    assert_eq!(
        bulk.screen().history_text(None, false),
        byte_by_byte.screen().history_text(None, false),
        "history mismatch"
    );

    // Also test active OSC 8 hyperlink and scrolled-back display_offset > 0 parity.
    bulk.screen_mut().set_active_hyperlink(42);
    byte_by_byte.screen_mut().set_active_hyperlink(42);
    let linked = b"linked ASCII text";
    bulk.process(linked);
    for &b in linked {
        byte_by_byte.process(&[b]);
    }
    assert_screens_equal(bulk.screen(), byte_by_byte.screen(), "hyperlink_parity");
    for c in 0..20 {
        assert_eq!(
            bulk.screen().hyperlink(9, c),
            byte_by_byte.screen().hyperlink(9, c)
        );
    }
    bulk.screen_mut().set_active_hyperlink(0);
    byte_by_byte.screen_mut().set_active_hyperlink(0);

    bulk.screen_mut().set_scrollback(4);
    byte_by_byte.screen_mut().set_scrollback(4);
    let while_sb = b"written while scrolled back\r\nsecond line";
    bulk.process(while_sb);
    for &b in while_sb {
        byte_by_byte.process(&[b]);
    }
    assert_screens_equal(bulk.screen(), byte_by_byte.screen(), "scrollback_parity");

    // 1-column terminal edge case.
    let mut narrow_bulk = Parser::new(nz(4), nz(1), 10);
    let mut narrow_1b = Parser::new(nz(4), nz(1), 10);
    let narrow_in = b"abcdef\r\nghi";
    narrow_bulk.process(narrow_in);
    for &b in narrow_in {
        narrow_1b.process(&[b]);
    }
    assert_screens_equal(narrow_bulk.screen(), narrow_1b.screen(), "cols_1_parity");
}

#[test]
fn dec_2027_zwj_does_not_falsely_join_non_extended_pictographic_symbols() {
    // U+1F700 (Alchemical Symbol) and U+1F800 (Supplemental Arrows-C) are NOT
    // Extended_Pictographic; per UAX #29 GB11 they must NOT join across ZWJ.
    for &(label, input, first_cell, second_col, second_cell) in &[
        (
            "emoji_zwj_alchemical",
            "\x1b[?2027h\u{1F600}\u{200D}\u{1F700}",
            "\u{1F600}\u{200D}",
            2u16,
            "\u{1F700}",
        ),
        (
            "alchemical_zwj_emoji",
            "\x1b[?2027h\u{1F700}\u{200D}\u{1F600}",
            "\u{1F700}\u{200D}",
            1u16,
            "\u{1F600}",
        ),
        (
            "alchemical_zwj_alchemical",
            "\x1b[?2027h\u{1F700}\u{200D}\u{1F700}",
            "\u{1F700}\u{200D}",
            1u16,
            "\u{1F700}",
        ),
        (
            "emoji_zwj_arrow_c",
            "\x1b[?2027h\u{1F600}\u{200D}\u{1F800}",
            "\u{1F600}\u{200D}",
            2u16,
            "\u{1F800}",
        ),
    ] {
        let mut p = Parser::new(nz(4), nz(16), 0);
        p.process(input.as_bytes());
        assert_eq!(
            p.screen().cell(0, 0).unwrap().contents(),
            first_cell,
            "{label}: first cell mismatch"
        );
        assert_eq!(
            p.screen().cell(0, second_col).unwrap().contents(),
            second_cell,
            "{label}: second cell mismatch"
        );
    }

    // Genuine Extended_Pictographic ZWJ family still joins into a single wide cell.
    let mut p = Parser::new(nz(4), nz(16), 0);
    p.process("\x1b[?2027h👨\u{200D}👩\u{200D}👧".as_bytes());
    assert_eq!(
        p.screen().cell(0, 0).unwrap().contents(),
        "👨\u{200D}👩\u{200D}👧"
    );
    assert!(p.screen().cell(0, 0).unwrap().is_wide());
    assert!(!p.screen().cell(0, 2).unwrap().has_contents());
}

#[test]
fn resize_reflow_pretrim_and_single_pass_match_untrimmed_reference() {
    for &(blank_bottom, with_cjk) in &[(false, false), (true, false), (false, true), (true, true)] {
        let cap = 400usize;
        let ref_cap = 10_000usize;
        let mut p = Parser::new(nz(20), nz(60), cap);
        let mut reference = Parser::new(nz(20), nz(60), ref_cap);

        let mut payload = Vec::new();
        for i in 0..600 {
            if with_cjk && i % 3 == 0 {
                payload.extend_from_slice(
                    format!("行{i:04}: 中文重排测试 alpha beta gamma delta epsilon zeta eta!\r\n")
                        .as_bytes(),
                );
            } else if i % 5 == 0 {
                // Soft-wrapped multi-row logical line (> 60 cols).
                payload.extend_from_slice(
                    format!("wrap-{i:04}: 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789\r\n")
                        .as_bytes(),
                );
            } else {
                payload.extend_from_slice(
                    format!("row-{i:04}: alpha beta gamma delta epsilon zeta eta theta iota!\r\n")
                        .as_bytes(),
                );
            }
        }
        if blank_bottom {
            payload.extend_from_slice(b"\x1b[10;1H\x1b[J");
        }

        p.process(&payload);
        reference.process(&payload);
        assert_eq!(p.screen().scrollback_len(), cap);

        p.set_size(nz(20), nz(35));
        reference.set_size(nz(20), nz(35));

        assert_eq!(
            p.screen().scrollback_len(),
            cap,
            "cap preserved (blank={blank_bottom}, cjk={with_cjk})"
        );
        assert_eq!(
            p.screen().cursor_position(),
            reference.screen().cursor_position(),
            "cursor mismatch (blank={blank_bottom}, cjk={with_cjk})"
        );

        let actual_hist = p.screen().history_text(None, false);
        let ref_hist = reference.screen().history_text(None, false);
        let expected_tail = &ref_hist[ref_hist.len() - actual_hist.len()..];
        assert_eq!(
            actual_hist, expected_tail,
            "reflow history tail mismatch (blank={blank_bottom}, cjk={with_cjk})"
        );

        // Visible viewport must match cell-for-cell.
        assert_screens_equal(
            p.screen(),
            reference.screen(),
            &format!("reflow_viewport(blank={blank_bottom},cjk={with_cjk})"),
        );
    }
}

#[test]
fn randomized_mutations_maintain_row_gen_and_grid_wire_v2_equivalence() {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let mut src = Parser::new(nz(12), nz(28), 64);
    let mut dst_v2 = Parser::new(nz(12), nz(28), 0);
    let mut wire_v2 = GridWireState::default();
    let (full, _) = src.screen().encode_viewport_patch_v2(Some(&mut wire_v2));
    dst_v2.screen_mut().apply_viewport_patch(&full).unwrap();

    for step in 0..400 {
        let prev_h = snapshot_hashes(src.screen());
        let prev_g = src.screen().row_generations().to_vec();

        let r = (next_u64() % 12) as u16 + 1;
        let c = (next_u64() % 28) as u16 + 1;
        let seq: Vec<u8> = match next_u64() % 14 {
            0 => format!("hello-{step:03}\r\n").into_bytes(),
            1 => format!(
                "\x1b[{r};{c}H\x1b[38;5;{}mASCII{step}\x1b[m",
                next_u64() % 256
            )
            .into_bytes(),
            2 => format!("\x1b[{r};{c}H中文{step}🚀").into_bytes(),
            3 => b"\x1b[1S".to_vec(),
            4 => b"\x1b[2T".to_vec(),
            5 => b"\x1b[3;9r\x1b[9;1H\nregion_up\x1b[r".to_vec(),
            6 => b"\x1b[3;9r\x1b[3;1H\x1bMregion_dn\x1b[r".to_vec(),
            7 => format!("\x1b[{r};{c}H\x1b[{}K", next_u64() % 3).into_bytes(),
            8 => format!("\x1b[{r};{c}H\x1b[{}J", next_u64() % 3).into_bytes(),
            9 => format!("\x1b[{r};{c}H\x1b[2@\x1b[1P\x1b[2X").into_bytes(),
            10 => format!("\x1b[{r};1H\x1b[1L").into_bytes(),
            11 => format!("\x1b[{r};1H\x1b[1M").into_bytes(),
            12 => "\x1b[?2027h\x1b[1;1He\u{0301}👨‍👩‍👧‍👦".as_bytes().to_vec(),
            _ => b"\x1b[?1049hALT\x1b[?1049l".to_vec(),
        };

        src.process(&seq);
        assert_row_gen_covers_all_hash_changes(
            &prev_h,
            &prev_g,
            src.screen(),
            &format!("step {step}"),
        );

        let (patch, _inc) = src.screen().encode_viewport_patch_v2(Some(&mut wire_v2));
        dst_v2
            .screen_mut()
            .apply_viewport_patch(&patch)
            .expect("apply v2");
        assert_screens_equal(
            src.screen(),
            dst_v2.screen(),
            &format!("fuzz_v2 step {step}"),
        );
    }
}
