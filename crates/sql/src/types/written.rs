//! A type's name on its own, as `regtype` reads it (`typeStringToTypeName`).

use pg_query::NodeEnum as N;
use pg_query::protobuf::{AConst, TypeName, a_const};

use crate::error::{SqlError, SqlResult, SqlState};
use crate::parse::parse;

/// A type's name as it is written, not looked up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The name with its schema, or its database and schema, if it has them.
    pub names: Vec<String>,
    /// What stands in parentheses behind it.
    pub modifiers: Vec<i32>,
    /// Whether it is of an array.
    pub array: bool,
}

/// What stands around a type's name for the grammar to read it.
const BEFORE: &str = "SELECT ROW(CAST(NULL AS ";

/// Reads the type's name that all of `text` is.
pub fn read(text: &str) -> SqlResult<Written> {
    let invalid = || {
        let e = format!("invalid type name \"{text}\"");
        SqlError::new(SqlState::SYNTAX_ERROR, e)
    };
    if text.bytes().all(|b| matches!(b, b' ' | b'\t'..=b'\r')) {
        return Err(invalid());
    }
    // The line may end in a comment.
    let sql = format!("{BEFORE}{text}\n))");
    let stmts = parse(&sql, true).map_err(|mut e| {
        let at_end = e.position.map(|p| p as usize) == Some(sql.chars().count() - 1);
        if at_end && e.message.starts_with("syntax error") {
            e.message = "syntax error at end of input".to_string();
        }
        SqlError {
            position: None,
            context: Some(format!("invalid type name \"{text}\"")),
            ..e
        }
    })?;
    // Text that closes the parenthesis and goes on is no name.
    let Some(t) = only_cast(&stmts) else {
        let e = SqlError::new(SqlState::SYNTAX_ERROR, "syntax error at or near \")\"");
        return Err(SqlError {
            context: Some(format!("invalid type name \"{text}\"")),
            ..e
        });
    };
    if t.setof {
        return Err(invalid());
    }
    if t.pct_type {
        return Err(SqlError::unsupported("%TYPE"));
    }
    let names = t.names.iter().filter_map(|n| match &n.node {
        Some(N::String(s)) => Some(s.sval.clone()),
        _ => None,
    });
    Ok(Written {
        names: names.collect(),
        modifiers: modifiers(t).ok_or_else(|| {
            let e = "type modifiers must be simple constants or identifiers";
            SqlError::new(SqlState::SYNTAX_ERROR, e)
        })?,
        array: !t.array_bounds.is_empty(),
    })
}

/// The type of the one cast in the one row that the statements are.
fn only_cast(stmts: &[pg_query::protobuf::RawStmt]) -> Option<&TypeName> {
    let [one] = stmts else {
        return None;
    };
    let Some(N::SelectStmt(s)) = &one.stmt.as_ref()?.node else {
        return None;
    };
    let Some(N::ResTarget(target)) = &s.target_list.first()?.node else {
        return None;
    };
    let Some(N::RowExpr(row)) = &target.val.as_ref()?.node else {
        return None;
    };
    let [value] = &row.args[..] else {
        return None;
    };
    match &value.node {
        // A cast of the cast is more than a name.
        Some(N::TypeCast(c)) if matches!(c.arg.as_ref()?.node, Some(N::AConst(_))) => {
            c.type_name.as_ref()
        }
        _ => None,
    }
}

/// The whole numbers in parentheses behind a type's name; `None` if anything else is there.
pub(crate) fn modifiers(t: &TypeName) -> Option<Vec<i32>> {
    let one = |m: &pg_query::Node| match &m.node {
        Some(N::AConst(AConst {
            val: Some(a_const::Val::Ival(i)),
            ..
        })) => Some(i.ival),
        _ => None,
    };
    t.typmods.iter().map(one).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_read_by_the_grammar() {
        let name = |names: &[&str], modifiers: &[i32], array| Written {
            names: names.iter().map(|n| n.to_string()).collect(),
            modifiers: modifiers.to_vec(),
            array,
        };
        let int = name(&["pg_catalog", "int4"], &[], false);
        assert_eq!(read("INTEGER"), Ok(int.clone()));
        assert_eq!(read(" int -- so"), Ok(int));
        assert_eq!(
            read("varchar(3)[]"),
            Ok(name(&["pg_catalog", "varchar"], &[3], true))
        );
        assert_eq!(read("a.\"B c\""), Ok(name(&["a", "B c"], &[], false)));
    }

    #[test]
    fn what_is_no_name_is_refused_as_postgres_does() {
        for (text, message) in [
            ("", "invalid type name \"\""),
            (" \n", "invalid type name \" \n\""),
            ("setof int", "invalid type name \"setof int\""),
            ("int4[", "syntax error at end of input"),
            ("int4, int8", "syntax error at or near \",\""),
            ("int4 as x", "syntax error at or near \"as\""),
            ("int4)", "syntax error at or near \")\""),
            ("int4), (1", "syntax error at or near \")\""),
            ("int4) + (1", "syntax error at or near \")\""),
            ("int4)::varchar(1", "syntax error at or near \")\""),
            ("int4); select (1", "syntax error at or near \";\""),
            ("int4) limit (1", "syntax error at or near \"limit\""),
            (
                "int4(a)",
                "type modifiers must be simple constants or identifiers",
            ),
        ] {
            let e = read(text).unwrap_err();
            assert_eq!((&*e.message, e.code), (message, SqlState::SYNTAX_ERROR));
        }
        let e = read("a b").unwrap_err();
        assert_eq!(e.context.as_deref(), Some("invalid type name \"a b\""));
    }
}
