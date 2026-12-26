//! `ALTER TABLE` (`tablecmds.c`).

pub(super) mod add;
mod constraint;
mod partition;
pub(super) mod rename;
pub(super) mod retype;

use std::collections::BTreeSet;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    AlterTableCmd, AlterTableStmt, AlterTableType as T, DefElem, DropBehavior, Node, RoleSpecType,
};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;

use add::WrittenColumn;
use constraint::constraint;
pub use partition::Detached;
use partition::partition;
use rename::{Kind, kind};
use retype::WrittenType;

use super::define::{Bound, NewSequence, TableName, table_name, type_schema};
use super::foreign::NewForeign;
use super::sequence::SequenceOptions;
use super::{default, view};
use crate::bind::inner;
use crate::catalog::{ColumnDef, TableDef, ViewOptions};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::Oid;

/// `ALTER TABLE`, and what of `ALTER SEQUENCE` and `ALTER VIEW` Postgres reads as one.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    /// The table.
    pub table: TableName,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// What it is written as, which only matters for a sequence and a view.
    pub of: Kind,
    /// Its actions in the order in which they are done, which is not that in which they are written.
    pub steps: Vec<(Pass, Action)>,
    /// What the first that is written calls itself if only a table has it.
    pub of_tables: Option<&'static str>,
    /// The same if a view does not have it either.
    pub not_of_views: Option<&'static str>,
    /// What it does that a materialized view has none of.
    pub not_of_materialized: Option<&'static str>,
    sql: String,
}

/// When an action is done (`AlterTablePass`): all of one pass before any of the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pass {
    /// What goes.
    Drop,
    /// Types.
    Types,
    /// New columns.
    Columns,
    /// `NOT NULL`.
    Attributes,
    /// Keys.
    Indexes,
    /// Defaults and identities.
    Others,
    /// `CHECK`s and foreign keys.
    Checks,
    /// The rest.
    Rest,
}

/// What an `ALTER TABLE` does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// `ADD COLUMN [IF NOT EXISTS] ...`.
    AddColumn {
        /// The column.
        column: WrittenColumn,
        /// `IF NOT EXISTS`.
        if_not_exists: bool,
    },
    /// `DROP COLUMN [IF EXISTS] name [CASCADE]`.
    DropColumn {
        /// The column.
        column: String,
        /// `IF EXISTS`.
        if_exists: bool,
        /// `CASCADE`.
        cascade: bool,
    },
    /// `DROP CONSTRAINT [IF EXISTS] name [CASCADE]`.
    DropConstraint {
        /// Its name.
        name: String,
        /// `IF EXISTS`.
        if_exists: bool,
        /// `CASCADE`.
        cascade: bool,
    },
    /// `ALTER COLUMN name TYPE type [USING ...]`.
    Retype(String, WrittenType),
    /// `ALTER COLUMN name DROP DEFAULT`.
    DropDefault(String),
    /// `ALTER COLUMN name DROP NOT NULL`.
    DropNotNull(String),
    /// `ALTER COLUMN name DROP IDENTITY [IF EXISTS]`.
    DropIdentity {
        /// The column.
        column: String,
        /// `IF EXISTS`.
        if_exists: bool,
    },
    /// `ALTER COLUMN name SET NOT NULL`.
    SetNotNull(String),
    /// `ALTER COLUMN name SET DEFAULT ...`.
    SetDefault(String, Expression),
    /// `ALTER COLUMN name ADD GENERATED ... AS IDENTITY`.
    AddIdentity {
        /// The column.
        column: String,
        /// `ALWAYS`, not `BY DEFAULT`.
        always: bool,
        /// Those of its sequence.
        options: Written,
    },
    /// `ALTER COLUMN name SET GENERATED ...`, `SET sequence option` or `RESTART`.
    SetIdentity {
        /// The column.
        column: String,
        /// `ALWAYS` or `BY DEFAULT`, if it says.
        always: Option<bool>,
        /// Those of its sequence.
        options: Written,
    },
    /// `ADD [CONSTRAINT name] UNIQUE (...)`, or `PRIMARY KEY`.
    AddKey {
        /// Whether it is the primary key.
        primary: bool,
        /// The name given.
        name: Option<String>,
        /// Its columns.
        columns: Vec<String>,
        /// Where it stands in the text.
        at: i32,
    },
    /// `ADD [CONSTRAINT name] CHECK (...)`.
    AddCheck {
        /// The name given.
        name: Option<String>,
        /// Its condition.
        condition: Expression,
        /// `NOT VALID`.
        not_valid: bool,
        /// `NO INHERIT`.
        no_inherit: bool,
    },
    /// `ADD [CONSTRAINT name] FOREIGN KEY ...`.
    AddForeign(Box<NewForeign>),
    /// `ALTER CONSTRAINT name [DEFERRABLE] [INITIALLY DEFERRED]`.
    AlterConstraint {
        /// Its name.
        name: String,
        /// `DEFERRABLE`.
        deferrable: bool,
        /// `INITIALLY DEFERRED`.
        deferred: bool,
    },
    /// `VALIDATE CONSTRAINT name`.
    Validate(String),
    /// `ALTER COLUMN name SET STATISTICS`, which only has to name a column.
    SetStatistics(String),
    /// `SET` or `RESET` of the options that are given of a view.
    Options {
        /// Those.
        options: ViewOptions,
        /// `RESET`.
        reset: bool,
    },
    /// `OWNER TO` a role, or the current one.
    Owner(Option<String>),
    /// `ATTACH PARTITION`, of a table or of an index. It is all that its command does.
    Attach(TableName, Option<Bound>),
    /// `DETACH PARTITION`.
    Detach(TableName, Detached),
}

/// An expression as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Expression(Box<Node>);

/// Options of a sequence as written.
#[derive(Clone, Debug, PartialEq)]
pub struct Written(Vec<Node>);

pub(super) fn alter(a: &AlterTableStmt, sql: &str) -> SqlResult<AlterTable> {
    let of = kind(a.objtype)?;
    let mut steps = Vec::with_capacity(a.cmds.len());
    for c in &a.cmds {
        let Some(N::AlterTableCmd(c)) = inner(c) else {
            return Err(refused());
        };
        steps.push(match of {
            Kind::View => view_step(c, sql)?,
            _ => step(c, sql)?,
        });
    }
    let owner = |a: &Action| matches!(a, Action::Owner(_) | Action::Options { .. });
    let of_tables = steps.iter().find(|s| !owner(&s.2)).map(|s| s.1);
    let default = |a: &Action| matches!(a, Action::SetDefault(..) | Action::DropDefault(_));
    let not_of_views = { steps.iter() }
        .find(|s| !owner(&s.2) && !default(&s.2))
        .map(|s| s.1);
    let statistics = |a: &Action| matches!(a, Action::SetStatistics(_));
    let not_of_materialized = { steps.iter() }
        .find(|s| !owner(&s.2) && !statistics(&s.2))
        .map(|s| s.1);
    let attaches = matches!(&steps[..], [(_, _, Action::Attach(..))]);
    if of == Kind::Index && !attaches || of == Kind::Sequence && of_tables.is_some() {
        return Err(refused());
    }
    steps.sort_by_key(|s| s.0);
    Ok(AlterTable {
        table: table_name(sql, a.relation.as_ref())?,
        if_exists: a.missing_ok,
        of,
        steps: steps.into_iter().map(|s| (s.0, s.2)).collect(),
        of_tables,
        not_of_views,
        not_of_materialized,
        sql: sql.to_string(),
    })
}

fn refused() -> SqlError {
    SqlError::unsupported("this ALTER TABLE")
}

/// [`step`] of an `ALTER VIEW`.
fn view_step(c: &AlterTableCmd, sql: &str) -> SqlResult<(Pass, &'static str, Action)> {
    let reset = match T::try_from(c.subtype) {
        Ok(T::AtSetRelOptions) => false,
        Ok(T::AtResetRelOptions) => true,
        _ => return step(c, sql),
    };
    let Some(N::List(all)) = c.def.as_deref().and_then(inner) else {
        return Err(refused());
    };
    let options = match reset {
        true => view::reset(&all.items)?,
        false => view::options(&all.items)?,
    };
    Ok((Pass::Rest, "SET", Action::Options { options, reset }))
}

/// When an action is done, what it is called in the error that a relation of another kind has none, and
/// the action.
fn step(c: &AlterTableCmd, sql: &str) -> SqlResult<(Pass, &'static str, Action)> {
    let (column, if_exists) = (c.name.clone(), c.missing_ok);
    let list = || match c.def.as_deref().and_then(inner) {
        Some(N::List(l)) => l.items.clone(),
        _ => Vec::new(),
    };
    let ty = T::try_from(c.subtype).unwrap_or(T::Undefined);
    let cascade = c.behavior == DropBehavior::DropCascade as i32;
    Ok(match ty {
        T::AtDropColumn => {
            let action = Action::DropColumn {
                column,
                if_exists,
                cascade,
            };
            (Pass::Drop, "DROP COLUMN", action)
        }
        T::AtDropConstraint => {
            let action = Action::DropConstraint {
                name: column,
                if_exists,
                cascade,
            };
            (Pass::Drop, "DROP CONSTRAINT", action)
        }
        T::AtColumnDefault => {
            let (pass, action) = match &c.def {
                Some(e) => {
                    let e = Expression(e.clone());
                    (Pass::Others, Action::SetDefault(column, e))
                }
                None => (Pass::Drop, Action::DropDefault(column)),
            };
            (pass, "ALTER COLUMN ... SET DEFAULT", action)
        }
        T::AtDropNotNull => {
            let name = "ALTER COLUMN ... DROP NOT NULL";
            (Pass::Drop, name, Action::DropNotNull(column))
        }
        T::AtSetNotNull => {
            let name = "ALTER COLUMN ... SET NOT NULL";
            (Pass::Attributes, name, Action::SetNotNull(column))
        }
        T::AtDropIdentity => {
            let action = Action::DropIdentity { column, if_exists };
            (Pass::Drop, "ALTER COLUMN ... DROP IDENTITY", action)
        }
        T::AtAddIdentity => {
            let Some(N::Constraint(k)) = c.def.as_deref().and_then(inner) else {
                return Err(refused());
            };
            let action = Action::AddIdentity {
                column,
                always: k.generated_when == "a",
                options: Written(k.options.clone()),
            };
            (Pass::Others, "ALTER COLUMN ... ADD IDENTITY", action)
        }
        T::AtSetIdentity => {
            let (generated, options): (Vec<_>, _) = { list().into_iter() }
                .partition(|n| matches!(inner(n), Some(N::DefElem(d)) if d.defname == "generated"));
            if generated.len() > 1 {
                let e = "conflicting or redundant options";
                return Err(SqlError::new(SqlState::SYNTAX_ERROR, e));
            }
            let action = Action::SetIdentity {
                column,
                always: generated.first().and_then(inner).and_then(|n| match n {
                    N::DefElem(d) => always(d),
                    _ => None,
                }),
                options: Written(options),
            };
            (Pass::Rest, "ALTER COLUMN ... SET", action)
        }
        T::AtSetStatistics if !column.is_empty() => {
            let target = c.def.as_deref().and_then(inner);
            if let Some(N::Integer(i)) = target
                && i.ival < -1
            {
                let e = format!("statistics target {} is too low", i.ival);
                return Err(SqlError::new(SqlState::INVALID_PARAMETER_VALUE, e));
            }
            let name = "ALTER COLUMN ... SET STATISTICS";
            (Pass::Rest, name, Action::SetStatistics(column))
        }
        T::AtAddConstraint => {
            let Some(N::Constraint(k)) = c.def.as_deref().and_then(inner) else {
                return Err(refused());
            };
            let (pass, action) = constraint(k, sql)?;
            (pass, "ADD CONSTRAINT", action)
        }
        T::AtValidateConstraint => {
            let action = Action::Validate(column);
            (Pass::Rest, "VALIDATE CONSTRAINT", action)
        }
        T::AtAlterConstraint => {
            let Some(N::Constraint(k)) = c.def.as_deref().and_then(inner) else {
                return Err(refused());
            };
            let action = Action::AlterConstraint {
                name: k.conname.clone(),
                deferrable: k.deferrable,
                deferred: k.initdeferred,
            };
            (Pass::Rest, "ALTER CONSTRAINT", action)
        }
        T::AtChangeOwner => {
            let role = c.newowner.as_ref().ok_or_else(refused)?;
            let name = match RoleSpecType::try_from(role.roletype) {
                Ok(RoleSpecType::RolespecCstring) => Some(role.rolename.clone()),
                Ok(RoleSpecType::RolespecPublic) => Some("public".into()),
                _ => None,
            };
            (Pass::Rest, "OWNER TO", Action::Owner(name))
        }
        T::AtAddColumn => {
            let Some(N::ColumnDef(d)) = c.def.as_deref().and_then(inner) else {
                return Err(refused());
            };
            let action = Action::AddColumn {
                column: WrittenColumn(d.clone()),
                if_not_exists: if_exists,
            };
            (Pass::Columns, "ADD COLUMN", action)
        }
        T::AtAlterColumnType => {
            let Some(N::ColumnDef(d)) = c.def.as_deref().and_then(inner) else {
                return Err(refused());
            };
            let action = Action::Retype(column, WrittenType(d.clone()));
            (Pass::Types, "ALTER COLUMN ... SET DATA TYPE", action)
        }
        T::AtAttachPartition | T::AtDetachPartition | T::AtDetachPartitionFinalize => {
            partition(c, ty, sql)?
        }
        _ => return Err(refused()),
    })
}

/// What `GENERATED` says of an identity column.
fn always(d: &DefElem) -> Option<bool> {
    match d.arg.as_deref().and_then(inner)? {
        N::Integer(i) => Some(i.ival == i32::from(b'a')),
        _ => None,
    }
}

/// Its text is not at hand when Postgres reads an expression of an `ALTER TABLE`.
fn nowhere(mut e: SqlError) -> SqlError {
    e.position = None;
    e
}

impl AlterTable {
    /// The schema in which the type of a new column is looked for, if that is written, and the error
    /// if there is none.
    pub fn added_schema<'a>(&self, c: &'a WrittenColumn) -> Option<(&'a str, SqlError)> {
        type_schema(c.0.type_name.as_ref(), &self.sql)
    }

    /// The same of a type that a column is to have.
    pub fn retyped_schema<'a>(&self, w: &'a WrittenType) -> Option<(&'a str, SqlError)> {
        type_schema(w.type_name(), &self.sql).map(|(schema, e)| (schema, nowhere(e)))
    }

    /// Whether its expressions may look for objects by their names, as
    /// [`CreateTable::may_name_objects`](super::CreateTable::may_name_objects) has it.
    pub fn may_name_objects(&self) -> bool {
        // A literal beside a column of the table may be read as its type.
        self.steps.iter().any(|(_, a)| match a {
            Action::SetDefault(..) | Action::AddCheck { .. } => true,
            Action::AddColumn { column, .. } => column.has_expressions(),
            Action::Retype(_, to) => to.has_expression(),
            _ => false,
        })
    }

    /// The text of a new default of `column`, if it is not null, read under `style` and `now` as
    /// [`NewTable::settle`](super::NewTable::settle) reads one.
    pub fn default_text(
        &self,
        e: &Expression,
        column: &ColumnDef,
        (style, now): (&Style, Option<i64>),
    ) -> SqlResult<Option<String>> {
        let env = &Env {
            style,
            now,
            ..Env::default()
        };
        default::default_text(&self.sql, &e.0, column, env).map_err(nowhere)
    }

    /// The text of a new `CHECK` of `table` likewise, and the columns it reads.
    pub fn check_text(
        &self,
        e: &Expression,
        table: &TableDef,
        (style, now): (&Style, Option<i64>),
    ) -> SqlResult<(String, BTreeSet<usize>)> {
        let env = &Env {
            style,
            now,
            ..Env::default()
        };
        default::check_text(&self.sql, &e.0, table, env).map_err(nowhere)
    }

    /// The sequence of `column`, one of type `ty` that becomes an identity column.
    pub fn new_sequence(
        &self,
        w: &Written,
        (column, ty, always): (usize, Oid, bool),
    ) -> SqlResult<NewSequence> {
        let mut options = SequenceOptions::new(&w.0, &self.sql, Some(ty), true);
        Ok(NewSequence {
            column,
            name: options.take_name()?,
            options,
            always: Some(always),
        })
    }

    /// The options that the sequence of an identity column is given.
    pub fn sequence_options(&self, w: &Written) -> SequenceOptions {
        SequenceOptions::new(&w.0, &self.sql, None, true)
    }
}
