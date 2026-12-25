//! Columns that are large on the wire.

use super::*;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::parse;
use pscale_exec::types::Numeric;
use pscale_exec::types::array::{Dim, build};
use pscale_exec::types::{Datum, SqlType};
use pscale_wire::Out;

/// An array of `n` numbers of 16,000 digits each.
fn long(n: usize) -> Datum {
    let tiny = Numeric {
        mantissa: 1,
        scale: 16_000,
    };
    let dims = [Dim {
        len: n as i32,
        lower: 1,
    }];
    let each = |_| Ok::<_, pscale_exec::error::ExecError>(Datum::Numeric(tiny));
    let bytes = build(TypeKind::Numeric, &dims, each).expect("an array");
    Datum::Array(bytes)
}

#[test]
fn a_long_text_is_not_kept_whether_it_is_sent_or_refused() {
    let ty = SqlType::of(TypeKind::Numeric.array().expect("an array type"));
    let column = |n| Column::from_datums(ty, &[long(n)]).expect("a column");
    let mut sender = Sender::default();
    let budget = MemoryBudget::new(8 << 20);
    let mut send = |sizes: &[usize]| {
        let batch = Batch::new(sizes.iter().map(|n| column(*n)).collect(), 1);
        let mut out = Out::default();
        let mut out = Output::simple(&mut out);
        let sent = sender.send(
            &batch,
            (0, 1),
            &Style::default(),
            (&[], None),
            &budget,
            &mut out,
        );
        assert!(sender.columns.iter().all(|s| s.text.capacity() <= KEPT));
        assert!(sender.columns.iter().all(|s| s.data.capacity() <= KEPT));
        assert_eq!(budget.used(), 0);
        sent.map_err(|e| e.0.code)
    };
    assert_eq!(send(&[100]), Ok(()));
    for refused in [&[600][..], &[300, 300], &[1, 600]] {
        assert_eq!(send(refused), Err(*b"53200"));
    }
    assert_eq!(send(&[1, 2]), Ok(()));
}

/// Few bytes of a `jsonb` may be a long text.
#[test]
fn a_long_document_is_counted_as_it_is_written() {
    let column = |n: usize| {
        let text = format!("[{}0]", "1e-16000,".repeat(n));
        let document = parse(&text, SqlType::JSONB, &Env::default()).expect("a document");
        Column::from_datums(SqlType::JSONB, &[document]).expect("a column")
    };
    let mut sender = Sender::default();
    let budget = MemoryBudget::new(8 << 20);
    for (n, formats, expected) in [
        (100, &[][..], Ok(())),
        (600, &[], Err(*b"53200")),
        (600, &[Format::Binary], Err(*b"53200")),
        (100, &[Format::Binary], Ok(())),
    ] {
        let batch = Batch::new(vec![column(n)], 1);
        let mut out = Out::default();
        let mut out = Output::simple(&mut out);
        let style = Style::default();
        let sent = sender.send(&batch, (0, 1), &style, (formats, None), &budget, &mut out);
        assert_eq!(sent.map_err(|e| e.0.code), expected);
        assert!(sender.columns.iter().all(|s| s.data.capacity() <= KEPT));
        assert_eq!(budget.used(), 0);
    }
}

/// A bit string is eight times as long as text.
#[test]
fn the_text_of_bits_is_counted_and_not_kept() {
    let column = |n: usize| {
        let value = Datum::Packed(TypeKind::Varbit, vec![0; n / 8 + 1].into());
        Column::from_datums(SqlType::of(TypeKind::Varbit), &[value]).expect("a column")
    };
    let mut sender = Sender::default();
    let budget = MemoryBudget::new(8 << 20);
    for (n, formats, expected) in [
        (8 << 20, &[][..], Ok(())),
        ((8 << 20) + 8, &[], Err(*b"53200")),
        ((8 << 20) + 8, &[Format::Binary], Ok(())),
    ] {
        let batch = Batch::new(vec![column(n)], 1);
        let mut out = Out::default();
        let mut out = Output::simple(&mut out);
        let sent = sender.send(
            &batch,
            (0, 1),
            &Style::default(),
            (formats, None),
            &budget,
            &mut out,
        );
        assert_eq!(sent.map_err(|e| e.0.code), expected);
        assert!(sender.columns.iter().all(|s| s.text.capacity() <= KEPT));
        assert_eq!(budget.used(), 0);
    }
}
