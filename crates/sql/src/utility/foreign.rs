//! `FOREIGN KEY` and `REFERENCES` as written.

use pg_query::protobuf::{Constraint, Node};

use super::define::{TableName, table_name};
use crate::bind::string;
use crate::error::{SqlError, SqlResult};
use crate::foreign::RefAction;

/// A foreign key to be made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewForeign {
    /// The name given.
    pub name: Option<String>,
    /// The columns that refer.
    pub columns: Vec<String>,
    /// The table referred to.
    pub of: TableName,
    /// Its columns; none for its primary key.
    pub keys: Vec<String>,
    /// `MATCH FULL`.
    pub full: bool,
    /// `ON UPDATE`.
    pub on_update: RefAction,
    /// `ON DELETE`.
    pub on_delete: RefAction,
    /// The columns of `ON DELETE SET`.
    pub set: Vec<String>,
    /// `DEFERRABLE`.
    pub deferrable: bool,
    /// `INITIALLY DEFERRED`.
    pub deferred: bool,
    /// `NOT VALID`.
    pub not_valid: bool,
}

impl NewForeign {
    /// Reads `k`; `column` is the one that it follows, if it does.
    pub(super) fn read(k: &Constraint, sql: &str, column: Option<&str>) -> SqlResult<NewForeign> {
        let names = |all: &[Node]| all.iter().filter_map(string).map(Into::into).collect();
        let action = |letter: &str| {
            let unknown = || SqlError::internal("a foreign key without its actions");
            RefAction::of_letter(letter).ok_or_else(unknown)
        };
        Ok(NewForeign {
            name: (!k.conname.is_empty()).then(|| k.conname.clone()),
            columns: column.map_or_else(|| names(&k.fk_attrs), |c| vec![c.to_string()]),
            of: TableName {
                position: None,
                ..table_name(sql, k.pktable.as_ref())?
            },
            keys: names(&k.pk_attrs),
            full: k.fk_matchtype == "f",
            on_update: action(&k.fk_upd_action)?,
            on_delete: action(&k.fk_del_action)?,
            set: names(&k.fk_del_set_cols),
            deferrable: k.deferrable,
            deferred: k.initdeferred,
            not_valid: k.skip_validation,
        })
    }
}
