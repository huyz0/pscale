//! `CREATE INDEX`. An ordered index gets its entries here, in the statement; a search index gets
//! a row in the catalog, and is built after the commit by the service that keeps them.

use pscale_exec::scalar::Style;
use pscale_exec::scalar::eval::Env;
use pscale_exec::types::Datum;
use pscale_sql::search::{Key, SearchIndex, check_build};
use pscale_sql::utility::{
    CreateIndex, class_schema, is_system_column, key_class, on_system_column,
};
use pscale_sql::{ColumnDef, IndexDef, SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::{Notice, error, exists, skipped_existing};
use crate::relations::{Kind, Relation};
use crate::stored::{SEARCHES, UNREADY, corrupt, id_datum, ordinals, text};
use crate::table::Table;
use crate::{Building, Database, Error};

/// The columns that an index names, by ordinal.
fn columns_of(table: &Table, names: &[&str]) -> Result<Vec<usize>, Error> {
    columns(table, names.iter().map(|n| (*n, None)))
}

/// The same with what else may be wrong with one, which is said if it is there.
fn columns<'a>(
    table: &Table,
    names: impl Iterator<Item = (&'a str, Option<&'a SqlError>)>,
) -> Result<Vec<usize>, Error> {
    let mut system = false;
    let mut out = Vec::with_capacity(names.size_hint().0);
    for (name, refused) in names {
        if let Some(e) = refused.filter(|_| name.is_empty()) {
            return Err(e.clone().into());
        }
        match column_of(table, name)? {
            Some(at) => out.push(at),
            None => system = true,
        }
        if let Some(e) = refused {
            return Err(e.clone().into());
        }
    }
    if system {
        return Err(on_system_column().into());
    }
    Ok(out)
}

/// The column `name` by ordinal, `None` if it is a system column.
fn column_of(table: &Table, name: &str) -> Result<Option<usize>, Error> {
    let visible = |d: &ColumnDef| !d.is_hidden() && *d.name == *name;
    match table.def.columns.iter().position(visible) {
        None if !is_system_column(name) => Err(error(
            SqlState::UNDEFINED_COLUMN,
            format!("column \"{name}\" does not exist"),
        )),
        at => Ok(at),
    }
}

/// What became of a `CREATE INDEX`.
pub(crate) enum Defined {
    /// There is an ordered index of this table and number.
    Index(u32, u32),
    /// All is done, perhaps because there was one of that name.
    Done(Option<Notice>),
}

impl Database {
    /// `CREATE INDEX`: once no transaction that wrote the table is open, gives every newest row
    /// an entry.
    pub async fn create_index(
        &self,
        txn: &Txn,
        c: &CreateIndex,
        path: &[String],
        by: Building<'_>,
    ) -> Result<Option<Notice>, Error> {
        match self.define_index(txn, c, path, by, true).await? {
            Defined::Index(..) => Ok(None),
            Defined::Done(notice) => Ok(notice),
        }
    }

    /// The same, but if it is not `filled`, an ordered index of a table that has rows itself gets no entries,
    /// and is unready.
    pub(crate) async fn define_index(
        &self,
        txn: &Txn,
        c: &CreateIndex,
        path: &[String],
        by: Building<'_>,
        filled: bool,
    ) -> Result<Defined, Error> {
        // Nothing has to be written for a search index before its commit, so writers go on.
        let mode = match c.using {
            Some(_) => LockMode::Share,
            None => LockMode::NoKeyUpdate,
        };
        let found = self.find_and_lock(txn, &c.table, path, mode).await?;
        let Some(found) = found else {
            return Err(self.undefined(txn, "relation", &c.table).await);
        };
        if !found.has_rows() {
            let refused = match found.kind() {
                Kind::Sequence | Kind::View => "cannot create index on",
                _ => "cannot open",
            };
            return Err(SqlError::new(
                SqlState::WRONG_OBJECT_TYPE,
                format!("{refused} relation \"{}\"", c.table.name),
            )
            .with_detail(found.kind().unfit())
            .into());
        }
        let table = self.table(txn, found.id).await?;
        if table.is_divided() && c.concurrently {
            let e = "cannot create index on partitioned table \"{}\" concurrently";
            let e = e.replace("{}", &table.def.name);
            return Err(error(SqlState::FEATURE_NOT_SUPPORTED, e));
        }
        let included = c.included.iter().map(|i| &i.name);
        let names: Vec<&str> = c.columns.iter().chain(included).map(|n| &**n).collect();
        if c.using.is_some() {
            let made = self.create_search(txn, c, by.style, (&found, &table, &names));
            return Ok(Defined::Done(made.await?));
        }
        // One key after another (`ComputeIndexAttrs`).
        let (mut columns, mut classes) = (Vec::new(), Vec::new());
        let mut system = false;
        for (name, class) in names.iter().zip(&c.classes) {
            let Some(at) = column_of(&table, name)? else {
                system = true;
                continue;
            };
            self.have_schemas(txn, class_schema(class)).await?;
            classes.push(key_class(class, table.def.columns[at].ty.oid)?);
            columns.push(at);
        }
        if system {
            return Err(on_system_column().into());
        }
        if c.unique {
            table.may_have_key(&columns, false)?;
        }
        let (id, name) = match self.name_index(txn, c, (&found, &table, &names)).await? {
            Ok(made) => made,
            Err(notice) => return Ok(Defined::Done(Some(notice))),
        };
        let index = IndexDef {
            id,
            name,
            columns,
            classes,
            unique: c.unique,
            moved: 0,
        };
        if table.is_divided() {
            self.put_index(txn, found.id, &index, false)?;
            if !c.table.only {
                Box::pin(self.index_parts(txn, &table, &index, by)).await?;
            }
            self.bump(txn).await?;
            return Ok(Defined::Done(None));
        }
        if filled {
            self.build(txn, &table, &index, by).await?;
        } else {
            UNREADY.put(txn, self.id(), &[id_datum(found.id), id_datum(id)])?;
        }
        self.put_index(txn, found.id, &index, false)?;
        self.fence(txn, (found.id, found.group)).await?;
        self.bump(txn).await?;
        Ok(Defined::Index(found.id, id))
    }

    /// An id for a new index and its name, or that there is one of that name.
    async fn name_index(
        &self,
        txn: &Txn,
        c: &CreateIndex,
        (found, table, names): (&Relation, &Table, &[&str]),
    ) -> Result<Result<(u32, String), Notice>, Error> {
        let id = self.take_id(txn)?;
        let (schema, ids) = (&*found.schema, (id, found.id));
        let given = c.name.as_deref();
        let made_up = (&*table.def.name, names, "idx");
        let taken = self
            .claim_index(txn, schema, given, made_up, ids, &|_| false)
            .await?;
        match (taken, given) {
            (Some(name), _) => Ok(Ok((id, name))),
            (None, Some(n)) if c.if_not_exists => {
                self.give_back(txn, id);
                Ok(Err(skipped_existing(n)))
            }
            (None, Some(n)) => Err(exists(n)),
            (None, None) => Err(corrupt()),
        }
    }

    /// A search index of a table that is locked. The checks come in Postgres's and pgvector's order.
    async fn create_search(
        &self,
        txn: &Txn,
        c: &CreateIndex,
        style: &Style,
        (found, table, names): (&Relation, &Table, &[&str]),
    ) -> Result<Option<Notice>, Error> {
        let using = c.using.as_deref().ok_or_else(corrupt)?;
        if table.is_divided() {
            return Err(SqlError::unsupported("a search index on a partitioned table").into());
        }
        let expr = c.expr.as_ref().map(|e| {
            let env = Env::default();
            e.read(&table.def, &Env { style, ..env })
        });
        let expr = expr.transpose()?;
        let (method, options) = using.read(c.unique, c.columns.len())?;
        let key = match expr {
            Some(key) => key,
            None => {
                let column = columns_of(table, &names[..1])?[0];
                Key::of_column(column, table.def.columns[column].ty)
            }
        };
        self.have_schemas(txn, using.class_schema()).await?;
        let holds = using.holds((method, &options), &key)?;
        let included = c.included.iter().map(|i| (&*i.name, i.refused.as_ref()));
        let included = columns(table, included)?;
        let (id, name) = match self.name_index(txn, c, (found, table, names)).await? {
            Ok(made) => made,
            Err(notice) => return Ok(Some(notice)),
        };
        check_build((method, holds), key.ty, &options)?;
        if found.group != self.home() {
            let e = "a search index on a table outside its database's anchor group";
            return Err(SqlError::unsupported(e).into());
        }
        let index = SearchIndex {
            id,
            name,
            method,
            holds,
            columns: key.column.into_iter().chain(included).collect(),
            options,
            moved: 0,
        };
        self.put_search(txn, found.id, &index)?;
        self.bump(txn).await?;
        Ok(None)
    }

    pub(crate) fn put_search(
        &self,
        txn: &Txn,
        table: u32,
        index: &SearchIndex,
    ) -> Result<(), Error> {
        let config = index.holds.config();
        SEARCHES.put(
            txn,
            self.id(),
            &[
                id_datum(table),
                id_datum(index.id),
                text(&index.name),
                text(index.method.name()),
                text(index.holds.class()),
                ordinals(&index.columns),
                text(&index.options.text()),
                config.map_or(Datum::Null, id_datum),
            ],
        )
    }
}
