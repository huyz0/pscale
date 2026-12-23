use super::Zone;
use super::state::State;

/// What Postgres 17.12 answers to `SET TIME ZONE '<spec>'` (`pg_tzset`),
/// recorded live: date input splits a field at `,` so these rules never
/// reach `tzparse` from a date literal.
#[test]
fn posix_zone_specs_follow_tzparse() {
    let ok = [
        "EST5EDT,M3.2.0,M11.1.0",
        "EST5EDT,M3.2.0/2,M11.1.0/2:30:00",
        "<+03>-3",
        "<+0330>-3:30<+0430>,J79/24,J263/24",
        "EST5EDT,60,300",
        "EST5EDT4,M3.2.0,M11.1.0",
        "<>3",
        "FOO5BAR",
        "FOO5:30:60",
        "FOO-5BAR-4",
        "FOO5BAR,J1/-2,J2/+3",
        "FOO5BAR,J1/24:59,J2",
        "FOO5BAR,0,365",
        "FO5",
        "FOO5<BAR>",
        "FOO5<BAR>4,M3.2.0,M11.1.0",
        "FOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOOO5",
        "america/new_york",
        "America/New_York",
    ];
    let bad = [
        "EST5EDT,J60,J300,",
        "EST5EDT;M3.2.0,M11.1.0",
        "EST5EDT,M13.2.0,M11.1.0",
        "EST5EDT,M3.6.0,M11.1.0",
        "EST5EDT,M3.2.7,M11.1.0",
        "EST5EDT,J0,J300",
        "EST5EDT,366,300",
        "EST5EDT,X3,300",
        "EST5EDT,M3.2.0",
        "EST5EDT,M3.2,M11.1.0",
        "<+03",
        "FOO5:30:61",
        "FOO5BAR,J1/168,J2",
        "FOO5BAR,J1/169,J2",
        "FOO5BAR,M3.2.0/2",
        "FOO5BAR,M3.2.0,",
        "FOO",
        "FOO5<BAR",
        "FOO5BAR4:00:00:00",
    ];
    for z in ok {
        assert!(
            Zone::named(z.as_bytes()).is_some(),
            "{z} should be accepted"
        );
    }
    for z in bad {
        assert!(Zone::named(z.as_bytes()).is_none(), "{z} should be refused");
    }
}

#[test]
fn a_zone_is_found_in_any_case_and_keeps_its_own() {
    let zone = Zone::named(b"aMERICA/nEW_yORK").unwrap();
    assert_eq!(zone.name(), "America/New_York");
    assert_eq!(Zone::named(b"gmt").unwrap().name(), "GMT");
    assert_eq!(Zone::named(b"foo5bar").unwrap().name(), "FOO5BAR");
    for none in ["", ":UTC", "Mars/Base", &"A".repeat(256)] {
        assert!(Zone::named(none.as_bytes()).is_none(), "{none}");
    }
    assert!(Zone::named(b"\xff5").is_none());
}

/// Every packed zone reads, and its first name is what it was listed by.
#[test]
fn every_zone_of_the_release_reads() {
    let mut n = 0;
    for name in Zone::names() {
        let zone = Zone::named(name.as_bytes()).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(zone.name(), name);
        for t in [i64::MIN / 2, 0, 946_684_800, i64::MAX / 2] {
            assert!(zone.offset_at(t).abs() < 86_400, "{name} at {t}");
        }
        n += 1;
    }
    assert!(n > 500, "{n} zones");
}

#[test]
fn a_fixed_offset_is_named_as_postgres_names_it() {
    for (west, name) in [
        (0, "<+00>-00"),
        (5 * 3600, "<-05>+05"),
        (-(5 * 3600 + 1800), "<+05:30>-05:30"),
        (3 * 3600 + 45, "<-03:00:45>+03:00:45"),
    ] {
        let zone = Zone::fixed(west).unwrap();
        assert_eq!((zone.name(), zone.offset_at(0)), (name, -west));
        assert_eq!(zone.constant(), Some(-west));
    }
    assert!(Zone::fixed(168 * 3600).is_none());
    assert!(Zone::named(b"Europe/Paris").unwrap().constant().is_none());
}

/// Clocks in Paris went from 02:00 to 03:00 on 2024-03-31 and from 03:00 to
/// 02:00 on 2024-10-27.
#[test]
fn a_skipped_time_reads_by_the_old_offset_and_a_repeated_one_by_the_new() {
    let paris = Zone::named(b"Europe/Paris").unwrap();
    let skipped = 1_711_852_200; // 2024-03-31 02:30, as if UTC
    let twice = 1_729_996_200; // 2024-10-27 02:30, as if UTC
    assert_eq!(paris.of_local(skipped).offset, 3600);
    assert_eq!(paris.of_local(twice).offset, 3600);
    assert_eq!(paris.of_local(twice - 3600).abbreviation, "CEST");
    assert_eq!(paris.of_local(twice + 3600).abbreviation, "CET");
}

#[test]
fn strings_from_rows_leave_room_for_others() {
    let kept = Zone::named(b"KEPT5").unwrap();
    for i in 0..3 * super::MOST_STRINGS {
        let name = format!("<x{i}>{}", i % 24);
        let zone = Zone::named(name.as_bytes()).unwrap();
        assert_eq!(zone.offset_at(0), -3600 * (i as i32 % 24));
    }
    let hours = |n: i32| Zone::fixed(n * 3600).unwrap();
    assert_eq!(hours(-3).name(), "<+03>-03");
    assert_eq!(kept.offset_at(0), -5 * 3600);
    assert_eq!(kept, Zone::named(b"kept5").unwrap());
    assert_ne!(kept, hours(5));
}

/// The index gives the same place as a search does, at every transition of
/// every zone and beside it.
#[test]
fn a_time_is_found_in_its_step() {
    let posix = [
        "EST5EDT",
        "<+03>-3",
        "FOO5BAR,J60,J300",
        "A0B-160,J1/160,J365/160",
    ];
    for name in Zone::names().chain(posix) {
        let zone = Zone::named(name.as_bytes()).unwrap();
        let state = zone.state();
        let ends = [i64::MIN, -(1 << 40), 0, 1 << 40, i64::MAX];
        for &at in state.ats.iter().chain(&ends) {
            for t in [at.saturating_sub(1), at, at.saturating_add(1)] {
                let want = state.ats.partition_point(|&a| a <= t);
                assert_eq!(state.before(t), want, "{name} at {t}");
            }
        }
    }
}

/// A block of a compiled zone file: its header with the counts of `ut`, `std` and `leap`
/// entries, then transitions of `wide` bytes, types and abbreviations.
fn block(
    wide: usize,
    [ut, std, leap]: [usize; 3],
    ats: &[(i64, u8)],
    kinds: &[(i32, bool, u8)],
    chars: &[u8],
) -> Vec<u8> {
    let mut b = b"TZif2".to_vec();
    b.resize(20, 0);
    for n in [ut, std, leap, ats.len(), kinds.len(), chars.len()] {
        b.extend((n as u32).to_be_bytes());
    }
    for (at, _) in ats {
        b.extend(&at.to_be_bytes()[8 - wide..]);
    }
    b.extend(ats.iter().map(|a| a.1));
    for (offset, dst, name) in kinds {
        b.extend(offset.to_be_bytes());
        b.extend([u8::from(*dst), *name]);
    }
    b.extend(chars);
    b.resize(b.len() + leap * (wide + 4) + std + ut, 9);
    b
}

const KINDS: [(i32, bool, u8); 3] = [(600, false, 0), (3600, false, 4), (7200, true, 8)];
const CHARS: &[u8] = b"LMT\0ONE\0TWO\0";

/// What the file of `ats` and `kinds` says, after a first block of `counts`.
fn read(first: [usize; 3], second: [usize; 3], ats: &[(i64, u8)], rule: &[u8]) -> Option<State> {
    let mut file = block(4, first, ats, &KINDS, CHARS);
    file.extend(block(8, second, ats, &KINDS, CHARS));
    file.extend(rule);
    super::tzif::read(&file)
}

#[test]
fn the_parts_of_a_zone_file_are_found_whatever_is_between() {
    let ats = [(1000, 1), (2000, 2), (3000, 1)];
    let rule = b"\nONE-1TWO,M3.5.0,M10.5.0/3\n";
    let plain = read([0; 3], [0; 3], &ats, rule).unwrap();
    assert_eq!(&plain.ats[..3], &[1000, 2000, 3000]);
    assert_eq!(plain.at(999).offset, 600);
    assert_eq!((plain.at(1000).offset, plain.at(1000).dst), (3600, false));
    assert_eq!((plain.at(2500).offset, plain.at(2500).dst), (7200, true));
    assert_eq!(plain.abbreviation(plain.at(2500)), "TWO");
    // The rule goes on where the table ends: 2024-07-01 and 2024-12-01.
    assert_eq!(plain.at(1_719_792_000).offset, 7200);
    assert_eq!(plain.at(1_733_011_200).offset, 3600);
    for first in [[3, 0, 0], [0, 3, 0], [0, 0, 2], [3, 3, 5]] {
        for second in [[0, 0, 0], [3, 0, 0], [0, 3, 0], [3, 3, 0]] {
            let s = read(first, second, &ats, rule).unwrap();
            assert_eq!((&s.ats, &s.types), (&plain.ats, &plain.types));
            assert_eq!((&s.kinds, &s.chars), (&plain.kinds, &plain.chars));
        }
    }
    // Leap seconds are not counted.
    assert!(read([0; 3], [0, 0, 1], &ats, rule).is_none());
    // A transition to a type that is not there, and a file cut short.
    assert!(read([0; 3], [0; 3], &[(1000, 3)], b"").is_none());
    let file = block(4, [0; 3], &ats, &KINDS, CHARS);
    assert!(super::tzif::read(&file).is_none());
    assert!(super::tzif::read(b"TZix").is_none());
}

#[test]
fn a_time_before_the_first_change_has_the_type_the_table_does_not_give() {
    let first = |ats: &[(i64, u8)]| read([0; 3], [0; 3], ats, b"").unwrap().first;
    assert_eq!(first(&[(1000, 1), (2000, 2)]), 0);
    // Type 0 is in the table and no daylight time comes first: the first standard type.
    assert_eq!(first(&[(1000, 1), (2000, 0)]), 0);
    // Daylight time comes first: the standard type nearest below it.
    assert_eq!(first(&[(1000, 2), (2000, 0)]), 1);
}

/// A `timestamp` whose time in UTC is past the range compares beside the infinity, not as it.
#[test]
fn a_time_past_the_range_is_not_infinite() {
    use crate::scalar::timestamptz::comparable;
    const DAY: i64 = 86_400_000_000;
    let first = -211_813_488_000_000_000; // 4714-11-24 BC
    let past = 9_223_371_331_200_000_000; // 294277-01-01
    let (east, west) = (
        Zone::fixed(-15 * 3600).unwrap(),
        Zone::fixed(15 * 3600).unwrap(),
    );
    assert_eq!(comparable(first, &east), i64::MIN + 1);
    assert_eq!(comparable(first, &west), first + DAY / 24 * 15);
    assert_eq!(comparable(past - 1, &west), i64::MAX - 1);
    assert_eq!(comparable(past - 1, &east), past - 1 - DAY / 24 * 15);
    for end in [i64::MIN, i64::MAX] {
        assert_eq!(comparable(end, &east), end);
    }
}

/// A `time` takes the offset its zone has at that time today, also where the clocks change today.
#[test]
fn a_time_of_day_takes_the_offset_of_today() {
    use crate::scalar::datetime::Clock;
    use crate::scalar::time::time_to_timetz;
    const HOUR: i64 = 3_600_000_000;
    let zone = Zone::named(b"America/New_York").unwrap();
    // 2024-03-10 03:00 UTC is the evening of the 9th there; the clocks change on the 10th.
    let evening = 763_354_800_000_000;
    let at = |now: i64, hour: i64| {
        let clock = Clock {
            zone: &zone,
            now: Some(now),
        };
        time_to_timetz(hour * HOUR, clock).unwrap().zone / 3600
    };
    assert_eq!((at(evening, 1), at(evening, 23)), (5, 5));
    let morning = evening + 9 * HOUR;
    assert_eq!((at(morning, 1), at(morning, 13)), (5, 4));
}
