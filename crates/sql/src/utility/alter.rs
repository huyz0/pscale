//! `ALTER TABLE` (`tablecmds.c`).

pub(super) mod add;
pub(super) mod rename;
pub(super) mod retype;

use std::collections::BTreeSet;

use pg_query::protobuf::node::Node as N;
use pg_query::protobuf::{
    AlterTableCmd, AlterTableStmt, AlterTableType as T, ConstrType, Constraint, DefElem,
    DropBehavior, Node, RoleSpecType,
};
use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;

use add::WrittenColumn;
use rename::{Kind, kind};
use retype::WrittenType;

use super::default;
use super::define::{MAX_KEYS, NewSequence, TableName, table_name, too_many_keys};
use super::sequence::SequenceOptions;
use crate::bind::{inner, string};
use crate::catalog::{ColumnDef, TableDef};
use crate::error::{SqlError, SqlResult, SqlState};
use crate::types::Oid;

/// `ALTER TABLE`, and `ALTER SEQUENCE ... OWNER TO`, which Postgres reads as one.
#[derive(Clone, Debug, PartialEq)]
pub struct AlterTable {
    /// The table.
    pub table: TableName,
    /// `IF EXISTS`.
    pub if_exists: bool,
    /// Written `ALTER SEQUENCE`.
    pub sequence: bool,
    /// Its actions in the order in which they are done, which is not that in which they are written.
    pub steps: Vec<(Pass, Action)>,
    /// What the first that is written calls itself if only a table has it.
    pub of_tables: Option<&'static str>,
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
    /// `CHECK`s.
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
    /// `VALIDATE CONSTRAINT name`.
    Validate(String),
    /// `ALTER COLUMN name SET STATISTICS`, which only has to name a column.
    SetStatistics(String),
    /// `OWNER TO` a role, or the current one.
    Owner(Option<String>),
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
        steps.push(step(c)?);
    }
    let owner = |a: &Action| matches!(a, Action::Owner(_));
    if !(of == Kind::Table || of == Kind::Sequence && steps.iter().all(|s| owner(&s.2))) {
        return Err(refused());
    }
    let of_tables = steps.iter().find(|s| !owner(&s.2)).map(|s| s.1);
    steps.sort_by_key(|s| s.0);
    Ok(AlterTable {
        table: table_name(sql, a.relation.as_ref())?,
        if_exists: a.missing_ok,
        sequence: of == Kind::Sequence,
        steps: steps.into_iter().map(|s| (s.0, s.2)).collect(),
        of_tables,
        sql: sql.to_string(),
    })
}

fn refused() -> SqlError {
    SqlError::unsupported("this ALTER TABLE")
}

/// When an action is done, what it is called in the error that a relation of another kind has none, and
/// the action.
fn step(c: &AlterTableCmd) -> SqlResult<(Pass, &'static str, Action)> {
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
            let (pass, action) = constraint(k)?;
            (pass, "ADD CONSTRAINT", action)
        }
        T::AtValidateConstraint => {
            let action = Action::Validate(column);
            (Pass::Rest, "VALIDATE CONSTRAINT", action)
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

fn constraint(k: &Constraint) -> SqlResult<(Pass, Action)> {
    let name = (!k.conname.is_empty()).then(|| k.conname.clone());
    let feature = match ConstrType::try_from(k.contype) {
        Ok(ConstrType::ConstrCheck) => {
            let condition = Expression(k.raw_expr.clone().ok_or_else(refused)?);
            let action = Action::AddCheck {
                name,
                condition,
                not_valid: k.skip_validation,
                no_inherit: k.is_no_inherit,
            };
            return Ok((Pass::Checks, action));
        }
        Ok(t @ (ConstrType::ConstrPrimary | ConstrType::ConstrUnique)) => {
            let feature = [
                (!k.indexname.is_empty(), "ADD CONSTRAINT USING INDEX"),
                (k.deferrable || k.initdeferred, "a deferrable constraint"),
                (k.nulls_not_distinct, "NULLS NOT DISTINCT"),
                (!k.including.is_empty(), "INCLUDE"),
                (!k.indexspace.is_empty(), "TABLESPACE"),
                (!k.options.is_empty(), "index storage parameters"),
            ];
            match feature.into_iter().find(|(given, _)| *given) {
                Some((_, feature)) => feature,
                None => {
                    let action = Action::AddKey {
                        primary: t == ConstrType::ConstrPrimary,
                        name,
                        columns: k.keys.iter().filter_map(string).map(Into::into).collect(),
                        at: k.location,
                    };
                    return Ok((Pass::Indexes, action));
                }
            }
        }
        Ok(ConstrType::ConstrForeign) => "FOREIGN KEY",
        Ok(ConstrType::ConstrExclusion) => "EXCLUDE",
        _ => return Err(refused()),
    };
    Err(SqlError::unsupported(feature))
}

/// Its text is not at hand when Postgres reads an expression of an `ALTER TABLE`.
fn nowhere(mut e: SqlError) -> SqlError {
    e.position = None;
    e
}

impl AlterTable {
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

    /// `transformIndexConstraint` and `DefineIndex`: the `columns` of `table` that a new key has.
    pub fn key_columns(
        &self,
        (columns, at): (&[String], i32),
        primary: bool,
        table: &TableDef,
    ) -> SqlResult<Vec<usize>> {
        let kind = if primary { "primary key" } else { "unique" };
        for (i, n) in columns.iter().enumerate() {
            if columns[..i].contains(n) {
                let e = format!("column \"{n}\" appears twice in {kind} constraint");
                return Err(SqlError::at(SqlState::DUPLICATE_COLUMN, e, &self.sql, at));
            }
        }
        if columns.len() > MAX_KEYS {
            return Err(too_many_keys());
        }
        let mut out = Vec::with_capacity(columns.len());
        for n in columns {
            let is = |c: &ColumnDef| !c.is_hidden() && *c.name == **n;
            out.push(match table.columns.iter().position(is) {
                Some(i) => i,
                // The columns of a primary key are first made NOT NULL.
                None if super::is_system_column(n) && primary => {
                    let e = format!("cannot alter system column \"{n}\"");
                    return Err(SqlError::new(SqlState::FEATURE_NOT_SUPPORTED, e));
                }
                None if super::is_system_column(n) => return Err(super::on_system_column()),
                None => {
                    let e = match primary {
                        true => format!(
                            "column \"{n}\" of relation \"{}\" does not exist",
                            table.name
                        ),
                        false => format!("column \"{n}\" named in key does not exist"),
                    };
                    return Err(SqlError::new(SqlState::UNDEFINED_COLUMN, e));
                }
            });
        }
        Ok(out)
    }
}
