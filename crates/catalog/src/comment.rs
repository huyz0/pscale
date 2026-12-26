//! `COMMENT ON` (`CommentObjectCommand`, `CreateComments`).

use std::collections::BTreeMap;
use std::sync::Arc;

use pscale_exec::types::Datum;
use pscale_sql::utility::{CommentOn, Commented, Fixed, TableName};
use pscale_sql::{SqlError, SqlState};
use pscale_store::Txn;
use pscale_txn::LockMode;

use crate::define::error;
use crate::relations::{Kind, Relation};
use crate::schema::NAMESPACE;
use crate::snapshot::Snapshot;
use crate::stored::{At, COMMENTS, Cursor, FIRST_ID, corrupt, id_datum, text};
use crate::{Database, Error};

/// The system tables whose rows are what a comment is on: `pg_class`, and `pg_constraint`.
const RELATION: u32 = 1259;
const CONSTRAINT: u32 = 2606;

/// The longest comment, which with its key is one row of the store. A catalog is kept in memory with
/// all of them.
const MOST: usize = (1 << 20) - 256;
/// What is longer than this counts towards [`MOST_OF_ALL`]; shorter ones are bounded as the objects are
/// that have them.
const LONG: usize = 4 << 10;
const MOST_OF_ALL: usize = 16 << 20;

/// The comments of a database by what they are on: its number, its system table and, of a column, that
/// one's number. One that is none hides what every database has there.
#[derive(Debug, Default)]
pub(crate) struct Comments(BTreeMap<(u32, u32, i32), Option<Arc<str>>>);

impl Comments {
    /// Reads those on what `of` has.
    pub async fn load(txn: &Txn, db: u64, at: At, of: &Snapshot) -> Result<Comments, Error> {
        let mut all = BTreeMap::new();
        for row in COMMENTS.all(txn, db, at, None).await?.iter() {
            let mut c = Cursor::new(row);
            let (owner, class, id, place) = (c.id()?, c.id()?, c.id()?, c.int()?);
            let comment = c.text_or_null()?.map(Arc::from);
            if let Some(sub) = of.commented(owner, class, id, place) {
                all.insert((id, class, sub), comment);
            }
        }
        Ok(Comments(all))
    }
}

impl Snapshot {
    /// The number of the column that is at `place`, from 1 on, of what was commented, or 0 for all of it;
    /// none if that is gone, which only a transaction that drops it now comes to see.
    fn commented(&self, owner: u32, class: u32, id: u32, place: i32) -> Option<i32> {
        let table = self.by_id(owner);
        let is = match (class, place) {
            _ if owner == 0 => true,
            (RELATION, 1..) => {
                let at = place as usize - 1;
                if let Some(t) = table {
                    let mut columns = t.attributes();
                    let (at, _) = columns.find(|(i, c)| *i == at && !c.is_hidden())?;
                    return Some(t.attnum(at).into());
                }
                self.view_with(owner)?.columns.get(at).is_some()
            }
            (RELATION, _) if id == owner => self.relation_name(id).is_some(),
            (RELATION, _) => {
                let t = table?;
                let ordered = t.indexes.iter().map(|i| i.id);
                let all = ordered.chain(t.searches.iter().map(|i| i.id));
                all.chain(t.primary_key_id).any(|i| i == id)
            }
            (NAMESPACE, _) => self.schemas().any(|(_, s)| s.id == owner),
            (CONSTRAINT, _) => {
                let t = table?;
                let made = |name: &String| t.unique_constraints.contains(name);
                t.primary_key_id == Some(id)
                    || t.indexes.iter().any(|i| i.id == id && made(&i.name))
                    || t.def.checks.iter().any(|c| c.id == id)
                    || t.foreign.iter().any(|k| k.id == id)
            }
            _ => false,
        };
        is.then_some(place)
    }

    /// Every comment of this database by the numbers of the system table and of the object, and of its
    /// column or 0. One that is none hides what every database has there.
    pub fn comments(&self) -> impl Iterator<Item = ((u32, u32, i32), Option<&str>)> {
        let all = self.comments.0.iter();
        all.map(|(&(id, class, sub), c)| ((class, id, sub), c.as_deref()))
    }

    /// Those on objects of number `id`, whatever system tables they are in.
    pub fn comments_on(&self, id: u32) -> impl Iterator<Item = ((u32, i32), Option<&str>)> {
        let all = self.comments.0.range((id, 0, 0)..=(id, u32::MAX, i32::MAX));
        all.map(|(&(_, class, sub), c)| ((class, sub), c.as_deref()))
    }

    /// That on one object, if this database says something of it.
    pub fn comment(&self, class: u32, id: u32, sub: i32) -> Option<Option<&str>> {
        self.comments.0.get(&(id, class, sub)).map(Option::as_deref)
    }
}

impl Database {
    /// `COMMENT ON` a relation, a column, a constraint or a schema that is not the system's: `to` is it.
    pub async fn comment(
        &self,
        txn: &Txn,
        on: &CommentOn,
        to: Option<&str>,
        path: &[String],
    ) -> Result<(), Error> {
        let (name, kind) = match on {
            CommentOn::Relation(kind, name) => (name, Some(*kind)),
            CommentOn::Column(name, _) | CommentOn::Constraint(name, _) => (name, None),
            CommentOn::Fixed(Fixed::Schema, name) => {
                let id = self.named_schema(txn, name).await?;
                return self.put_schema_comment(txn, id, to).await;
            }
            CommentOn::Fixed(..) => return Err(corrupt()),
        };
        // Against nothing but its going: who writes to it goes on.
        let mode = LockMode::KeyShare;
        let found = match kind {
            Some(Commented::Index) => self.find_index_and_lock(txn, name, path, mode).await?,
            _ => self.find_and_lock(txn, name, path, mode).await?,
        };
        let Some(found) = found else {
            return Err(self.undefined(txn, "relation", name).await);
        };
        let owner = match found.kind() {
            Kind::Index => found.table,
            _ => found.id,
        };
        let (class, id, place) = match on {
            CommentOn::Column(_, column) => {
                let at = self.column_of(txn, &found, name, column).await?;
                (RELATION, owner, at + 1)
            }
            CommentOn::Constraint(_, constraint) => {
                let id = self.constraint_of(txn, &found, name, constraint).await?;
                (CONSTRAINT, id, 0)
            }
            _ => {
                if let Some(kind) = kind {
                    is_a(&found, kind, name)?;
                }
                (RELATION, found.id, 0)
            }
        };
        self.put_comment(txn, (owner, class, id, place), to).await
    }

    /// The same on what every database has: `id` in system table `class`.
    pub async fn comment_fixed(
        &self,
        txn: &Txn,
        (class, id): (u32, u32),
        to: Option<&str>,
    ) -> Result<(), Error> {
        self.put_comment(txn, (0, class, id, 0), to).await
    }

    /// Writes the comment on schema `id`, which is locked: the first one has one in every database.
    pub(crate) async fn put_schema_comment(
        &self,
        txn: &Txn,
        id: u32,
        to: Option<&str>,
    ) -> Result<(), Error> {
        let owner = if id < FIRST_ID { 0 } else { id };
        self.put_comment(txn, (owner, NAMESPACE, id, 0), to).await
    }

    /// Schema `id` goes, or its number does.
    pub(crate) async fn forget_schema_comment(&self, txn: &Txn, id: u32) -> Result<(), Error> {
        match id {
            ..FIRST_ID => self.put_schema_comment(txn, id, None).await,
            _ => self.forget_comments(txn, id).await,
        }
    }

    async fn put_comment(
        &self,
        txn: &Txn,
        (owner, class, id, place): (u32, u32, u32, i32),
        to: Option<&str>,
    ) -> Result<(), Error> {
        let comment = to.filter(|c| !c.is_empty());
        let key = [
            id_datum(owner),
            id_datum(class),
            id_datum(id),
            Datum::Int4(place),
        ];
        let at = COMMENTS.key(self.id(), &key)?;
        txn.lock_object(&at, LockMode::NoKeyUpdate).await?;
        let len = comment.map_or(0, str::len);
        if len > LONG {
            // One at a time, or two would not count each other's. On nothing there is no comment.
            let nothing = [id_datum(0), id_datum(0), id_datum(0), Datum::Int4(0)];
            let counting = COMMENTS.key(self.id(), &nothing)?;
            txn.lock_object(&counting, LockMode::NoKeyUpdate).await?;
            let mut all = len;
            for row in COMMENTS.all(txn, self.id(), At::Latest, None).await?.iter() {
                if let Some(Datum::Text(c)) = row.last()
                    && c.len() > LONG
                    && row[..4] != key
                {
                    all += c.len();
                }
            }
            if len > MOST || all > MOST_OF_ALL {
                let e = "a comment is too long, or all long ones of the database are";
                let detail = format!(
                    "One may have {MOST} bytes, and all that have more than {LONG} together {MOST_OF_ALL}."
                );
                let e = SqlError::new(SqlState::PROGRAM_LIMIT_EXCEEDED, e);
                return Err(e.with_detail(detail).into());
            }
        }
        if comment.is_none() && owner != 0 {
            txn.write(&at, None)?;
        } else {
            let [owner, class, id, place] = key;
            let row = [owner, class, id, place, comment.map_or(Datum::Null, text)];
            COMMENTS.put(txn, self.id(), &row)?;
        }
        self.bump(txn).await
    }

    /// The place of the column that `COMMENT ON COLUMN` names.
    async fn column_of(
        &self,
        txn: &Txn,
        found: &Relation,
        name: &TableName,
        column: &str,
    ) -> Result<i32, Error> {
        let at = match found.kind() {
            Kind::Table | Kind::Materialized => {
                let t = self.table(txn, found.id).await?;
                let mut columns = t.def.columns.iter();
                columns.position(|c| !c.is_hidden() && *c.name == *column)
            }
            Kind::View => {
                let v = self.view(txn, found.id).await?;
                v.columns.iter().position(|c| *c.name == *column)
            }
            other => {
                let e = format!("cannot set comment on relation \"{}\"", name.name);
                return Err(SqlError::new(SqlState::WRONG_OBJECT_TYPE, e)
                    .with_detail(other.unfit())
                    .into());
            }
        };
        let at = at.ok_or_else(|| {
            let e = format!(
                "column \"{column}\" of relation \"{}\" does not exist",
                name.name
            );
            error(SqlState::UNDEFINED_COLUMN, e)
        })?;
        i32::try_from(at).map_err(|_| corrupt())
    }

    /// The number of the constraint that `COMMENT ON CONSTRAINT` names.
    async fn constraint_of(
        &self,
        txn: &Txn,
        found: &Relation,
        name: &TableName,
        constraint: &str,
    ) -> Result<u32, Error> {
        let id = match found.is_table() {
            true => {
                let t = self.table(txn, found.id).await?;
                let key = t.primary_key_id.zip(t.primary_key_name.as_deref());
                let made = |n: &str| t.unique_constraints.contains(n);
                let unique = t.indexes.iter().filter(|i| made(&i.name));
                let unique = unique.map(|i| (i.id, &*i.name));
                let checks = t.def.checks.iter().map(|c| (c.id, &*c.name));
                let foreign = t.foreign.iter().map(|k| (k.id, &*k.name));
                let mut all = key.into_iter().chain(unique).chain(checks).chain(foreign);
                all.find(|(_, n)| *n == constraint).map(|(id, _)| id)
            }
            false => None,
        };
        id.ok_or_else(|| {
            let of = &name.name;
            let e = format!("constraint \"{constraint}\" for table \"{of}\" does not exist");
            error(SqlState::UNDEFINED_OBJECT, e)
        })
    }

    /// Removes the comments on relation `of`, which goes, and on all that it has.
    pub(crate) async fn forget_comments(&self, txn: &Txn, of: u32) -> Result<(), Error> {
        for row in COMMENTS
            .all(txn, self.id(), At::Latest, Some(of))
            .await?
            .iter()
        {
            txn.write(&COMMENTS.key(self.id(), &row)?, None)?;
        }
        Ok(())
    }

    /// Removes the comments on what table `of` has no more, with its indexes, columns and constraints.
    pub(crate) async fn sweep_comments(&self, txn: &Txn, of: u32) -> Result<(), Error> {
        let rows = COMMENTS.all(txn, self.id(), At::Latest, Some(of)).await?;
        if rows.iter().next().is_none() {
            return Ok(());
        }
        let now = Snapshot::load(txn, self, At::Latest, Some(of), 0).await?;
        for row in rows.iter() {
            let mut c = Cursor::new(row.clone());
            if now.commented(c.id()?, c.id()?, c.id()?, c.int()?).is_none() {
                txn.write(&COMMENTS.key(self.id(), &row)?, None)?;
            }
        }
        Ok(())
    }

    /// Whether a column of `table` has a comment.
    pub(crate) async fn has_column_comments(&self, txn: &Txn, table: u32) -> Result<bool, Error> {
        let rows = COMMENTS.all(txn, self.id(), At::Latest, Some(table));
        let rows = rows.await?;
        Ok(rows.iter().any(|r| r[3] != Datum::Int4(0)))
    }

    /// The comments on index or constraint `old` of `table`, and on the constraint that made such an
    /// index, are on `new` now.
    pub(crate) async fn hand_comments(
        &self,
        txn: &Txn,
        table: u32,
        (old, new): (u32, u32),
    ) -> Result<(), Error> {
        let rows = COMMENTS
            .all(txn, self.id(), At::Latest, Some(table))
            .await?;
        for mut row in rows.iter().filter(|r| r[2] == id_datum(old)) {
            txn.write(&COMMENTS.key(self.id(), &row)?, None)?;
            row[2] = id_datum(new);
            COMMENTS.put(txn, self.id(), &row)?;
        }
        Ok(())
    }
}

fn is_a(found: &Relation, kind: Commented, name: &TableName) -> Result<(), Error> {
    let what = match (kind, found.kind()) {
        (Commented::Table, Kind::Table)
        | (Commented::View, Kind::View)
        | (Commented::Materialized, Kind::Materialized)
        | (Commented::Index, Kind::Index)
        | (Commented::Sequence, Kind::Sequence) => return Ok(()),
        (Commented::Table, _) => "a table",
        (Commented::View, _) => "a view",
        (Commented::Materialized, _) => "a materialized view",
        (Commented::Index, _) => "an index",
        (Commented::Sequence, _) => "a sequence",
    };
    let e = format!("\"{}\" is not {what}", name.name);
    Err(error(SqlState::WRONG_OBJECT_TYPE, e))
}
