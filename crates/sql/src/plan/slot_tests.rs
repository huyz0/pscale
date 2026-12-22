//! A slot's value as its type.

use pscale_exec::scalar::eval::{Env, Init};
use pscale_exec::types::Datum;

use super::Slot;
use crate::ir::Value;
use crate::types::{INT4, INT8, NUMERIC, SqlType, TEXT};

fn datum(value: Value, ty: u32) -> Datum {
    let env = Env {
        params: &[],
        init: Init::Values(&[]),
        style: Default::default(),
        now: None,
        session: None,
        budget: None,
        patterns: None,
    };
    let slot = Slot {
        loc: 0,
        value: value.clone(),
        ty: SqlType::new(ty),
    };
    slot.datum(&value, &env).expect("converts")
}

/// Each value converts to its slot's type, by the fast paths or by evaluation.
#[test]
fn values_convert_to_their_slots_type() {
    assert!(matches!(datum(Value::Int(5), INT4), Datum::Int4(5)));
    assert!(matches!(datum(Value::Int(5), INT8), Datum::Int8(5)));
    assert!(matches!(datum(Value::Int(5), NUMERIC), Datum::Numeric(_)));
    assert!(matches!(
        datum(Value::Str("12".into()), INT4),
        Datum::Int4(12)
    ));
    assert!(matches!(
        datum(Value::Str("x".into()), TEXT),
        Datum::Text(_)
    ));
}
