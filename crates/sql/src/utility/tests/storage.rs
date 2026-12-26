use super::*;

#[test]
fn a_table_names_its_group() {
    let read = |with: &str| {
        let sql = format!("create table t (a int) with ({with})");
        let Utility::CreateTable(t) = ok(&sql) else {
            panic!()
        };
        let mut n = t.read().map_err(|e| (e.code.to_string(), e.message))?;
        n.settle("public", <&Style>::default(), None, &mut named)
            .map_err(|e| (e.code.to_string(), e.message))?;
        Ok::<_, (String, String)>(n.lies)
    };
    assert_eq!(read("fillfactor = 90"), Ok(None));
    assert_eq!(
        read("pscale.group = 7, fillfactor = 90"),
        Ok(Some(Lies::In(7)))
    );
    for all in ["'all_groups'", "all_groups", "'All_Groups'"] {
        let with = format!("pscale.replicate = {all}");
        assert_eq!(read(&with), Ok(Some(Lies::Everywhere)), "{all}");
    }
    let bad = "must be the number of a group";
    let copies = "must be \"all_groups\"";
    for (with, code, message) in [
        ("pscale.group = 0", "22023", bad),
        ("pscale.group = -1", "22023", bad),
        ("pscale.group = 'x'", "22023", bad),
        ("pscale.group", "22023", bad),
        (
            "pscale.group = 1, pscale.group = 1",
            "22023",
            "specified more than once",
        ),
        ("pscale.replicate = 'some'", "22023", copies),
        ("pscale.replicate = 3", "22023", copies),
        ("pscale.replicate", "22023", copies),
        (
            "pscale.replicate = all_groups, pscale.replicate = all_groups",
            "22023",
            "specified more than once",
        ),
        (
            "pscale.group = 1, pscale.replicate = all_groups",
            "22023",
            "cannot be used together",
        ),
        ("\"group\" = 1", "0A000", "this storage parameter"),
        ("toast.group = 1", "0A000", "this storage parameter"),
        ("pscale.other = 1", "0A000", "this storage parameter"),
        ("pscale.fillfactor = 1", "0A000", "this storage parameter"),
    ] {
        let e = read(with).unwrap_err();
        assert_eq!(e.0, code, "{with}");
        assert!(e.1.contains(message), "{with}: {e:?}");
    }
}
