use super::Zone;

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

/// The index gives the same place as a search does, at every transition of
/// every zone and beside it.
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
