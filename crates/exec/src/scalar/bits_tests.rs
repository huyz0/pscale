use super::super::bits_find::find;
use super::super::bits_made::*;
use super::*;

fn bits(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    parse(s, &mut out).unwrap();
    out
}

fn text(b: &[u8]) -> String {
    let mut out = String::from("<");
    Bits::checked(b).expect("a whole value").write(&mut out);
    out.split_off(1)
}

/// Digits that no period of eight, or of 64, hides.
fn digits(n: usize) -> String {
    let mut v = 0x9E37_79B9_7F4A_7C15_u64;
    (0..n)
        .map(|_| {
            v = v.wrapping_mul(0xD134_2543_DE82_EF95).wrapping_add(1);
            char::from(b'0' + (v >> 63) as u8)
        })
        .collect()
}

#[test]
fn what_is_read_is_written() {
    for n in 0..70 {
        let s = digits(n);
        let b = bits(&s);
        assert_eq!((b.len(), text(&b)), (size(n), s.clone()));
        assert_eq!(Bits::of(&b).len(), n);
        assert_eq!(bits(&format!("B{s}")), b);
    }
    assert_eq!(text(&bits("Xa5F")), "101001011111");
    for v in 0..=255u8 {
        assert_eq!(text(&[v, 0]), format!("{v:08b}"));
        assert_eq!(bits(&format!("{v:08b}")), [v, 0]);
        assert_eq!(bits(&format!("x{v:02x}")), [v, 0]);
    }
    // Behind what is there.
    let mut out = vec![7];
    parse("1", &mut out).unwrap();
    assert_eq!(out, [7, 128, 7]);
}

/// Pieces from every bit on and to every bit, behind every number of others.
#[test]
fn pieces_are_put_together_bit_by_bit() {
    let s = digits(40);
    let b = bits(&s);
    for from in 0..=s.len() {
        for n in 0..=(s.len() - from).min(27) {
            for before in 0..10 {
                let mut out = vec![0xFF];
                let mut w = Writer::new(&mut out);
                w.same(true, before);
                w.bits(Bits::of(&b).data, from, n);
                w.same(false, 1);
                w.end();
                let wanted = "1".repeat(before) + &s[from..from + n] + "0";
                assert_eq!((out[0], text(&out[1..])), (0xFF, wanted));
            }
        }
    }
    // Past the end are zeros.
    let mut out = Vec::new();
    let mut w = Writer::new(&mut out);
    w.bits(&[0xFF, 0xFF], 11, 21);
    w.same(true, 130);
    w.end();
    let wanted = "1".repeat(5) + &"0".repeat(16) + &"1".repeat(130);
    assert_eq!(text(&out), wanted);
}

#[test]
fn a_part_is_found_where_it_first_stands() {
    let s = digits(200);
    let b = bits(&s);
    for n in [
        0, 1, 5, 7, 8, 9, 16, 57, 63, 64, 65, 66, 71, 72, 73, 100, 199, 200,
    ] {
        for from in (0..=200 - n).step_by(3) {
            let part = &s[from..from + n];
            let wanted = s.find(part).unwrap() + 1;
            let part = bits(part);
            assert_eq!(Bits::of(&b).position(Bits::of(&part)), wanted, "{from} {n}");
        }
    }
    // One that stands there but for its last bit, or that would go on past the end.
    for n in [3, 8, 64, 65, 72, 80] {
        for from in 200 - n..200 {
            let mut part = s[from..].to_string();
            let last = if part.pop() == Some('0') { '1' } else { '0' };
            part.push(last);
            let wanted = s.find(&part).map_or(0, |at| at + 1);
            assert_eq!(Bits::of(&b).position(Bits::of(&bits(&part))), wanted);
            part.push('0');
            let wanted = s.find(&part).map_or(0, |at| at + 1);
            assert_eq!(Bits::of(&b).position(Bits::of(&bits(&part))), wanted);
        }
    }
}

#[test]
fn bytes_that_are_no_value_are_told() {
    for b in [&[][..], &[1], &[8], &[0, 8], &[1, 1], &[0xFF, 1]] {
        assert_eq!(Bits::checked(b), None, "{b:?}");
    }
    for b in [&[0][..], &[2, 1], &[0xFF, 0], &[0x80, 7]] {
        assert!(Bits::checked(b).is_some(), "{b:?}");
    }
    // A null row holds none.
    assert!(Bits::of(&[]).is_empty());
}

#[test]
fn the_longest_are_refused() {
    let most = i32::MAX as usize - 7;
    assert_eq!(joined(most, 0), Ok(268_435_456));
    let e = joined(most, 1).unwrap_err();
    assert_eq!(e.state, SqlState::ProgramLimitExceeded);
    assert_eq!(
        e.message,
        "bit string length exceeds the maximum allowed (2147483640)"
    );
    // A length past it is none, and of a number it is one bit.
    let v = bits("101");
    let v = Bits::of(&v);
    assert_eq!(to_length(v, i32::MAX - 6, true), Ok(3));
    assert_eq!(to_length(v, i32::MAX - 7, true), Ok(most));
    assert_eq!((length(i32::MAX - 6), length(i32::MAX - 7)), (1, most));
}

/// Every short bit string in every other, by both searches.
#[test]
fn both_searches_find_what_a_text_search_does() {
    let all = |most: u32| (0..=most).flat_map(|n| (0..1u32 << n).map(move |v| (n as usize, v)));
    let text = |(n, v): (usize, u32)| (0..n).map(move |i| if v >> i & 1 == 1 { '1' } else { '0' });
    let parts: Vec<String> = all(6).map(|b| text(b).collect()).collect();
    for s in all(9).map(|b| text(b).collect::<String>()) {
        let held = bits(&s);
        for part in &parts {
            let wanted = s.find(part.as_str()).filter(|_| !s.is_empty());
            let part = bits(part);
            let (s, part) = (Bits::of(&held), Bits::of(&part));
            assert_eq!(s.position(part), wanted.map_or(0, |at| at + 1));
            if !part.is_empty() && !s.is_empty() {
                assert_eq!(find(s, part, 0), wanted);
            }
        }
    }
}

/// Long parts that are nearly there at each place: comparing all of them would take hours.
#[test]
fn a_search_among_what_is_alike_is_soon_over() {
    let n = 4_000_000;
    let zeros = "0".repeat(n);
    let half = &zeros[..n / 2];
    let ones = "01".repeat(n / 4);
    for (s, part, wanted) in [
        (zeros.clone(), format!("{half}1"), 0),
        (format!("{zeros}1"), format!("{half}1"), n / 2 + 1),
        (zeros.clone(), format!("1{half}"), 0),
        (format!("{ones}{ones}1"), format!("{ones}1"), n / 2 + 1),
        (format!("{zeros}{ones}"), format!("{half}{ones}"), n / 2 + 1),
        (
            format!("{zeros}1{half}"),
            format!("{half}1{half}"),
            n / 2 + 1,
        ),
        (format!("{zeros}1{half}"), format!("{half}11"), 0),
    ] {
        assert_eq!(Bits::of(&bits(&s)).position(Bits::of(&bits(&part))), wanted);
    }
}

#[test]
fn a_long_one_is_cut_at_a_byte() {
    let some = bits("0000000000000101111");
    let some = Bits::of(&some);
    let shown = |b: Bits<'_>| {
        let mut out = String::new();
        b.write(&mut out);
        out
    };
    assert_eq!(shown(some.first(8)), "00000000");
    assert_eq!(shown(some.first(9)), "0000000000000101");
    assert_eq!(shown(some.first(17)), shown(some));
    assert_eq!(shown(some.first(100)), shown(some));
    assert_eq!(shown(some.after_zeros()), "00000101111");
    let none = bits("0000000000");
    assert_eq!(shown(Bits::of(&none).after_zeros()), "");
    // No more room is taken than was counted.
    let long = bits(&"1".repeat((8 << 10) + 8));
    let mut out = String::new();
    Bits::of(&long).write(&mut out);
    assert!(out.capacity() < 9 << 10);
}
