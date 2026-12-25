//! What `ALTER VIEW` changes: options, and the defaults of columns.

use pscale_sql::utility::Action;
use pscale_sql::{SqlError, SqlState, TableDef, ViewOptions, not_updatable};

use super::identity::identity;
use super::{Change, column};
use crate::Error;
use crate::snapshot::Snapshot;
use crate::stored::corrupt;

impl Change<'_> {
    /// `ATExecSetRelOptions` of a view.
    pub(super) async fn set_options(&self, new: ViewOptions, reset: bool) -> Result<(), Error> {
        fn next<T>(old: Option<T>, new: Option<T>, reset: bool) -> Option<T> {
            match reset {
                true => old.filter(|_| new.is_none()),
                false => new.or(old),
            }
        }
        let mut v = (*self.db.view(self.txn, self.id).await?).clone();
        v.options = ViewOptions {
            barrier: next(v.options.barrier, new.barrier, reset),
            invoker: next(v.options.invoker, new.invoker, reset),
            check: next(v.options.check, new.check, reset),
        };
        if v.options.check.is_some() {
            let known = Box::pin(Snapshot::newest(self.txn, self.db)).await?;
            if let Some(why) = not_updatable(&known, &v)? {
                return Err(SqlError::no_check_option(why).into());
            }
        }
        self.db.put_view(self.txn, &v)
    }

    /// `SET DEFAULT` or `DROP DEFAULT` of a view's column.
    pub(super) async fn view_default(&self, step: &Action) -> Result<(), Error> {
        let def = self.db.view(self.txn, self.id).await?.as_table();
        match step {
            Action::DropDefault(name) => self.set_default(&def, column(&def, name)?, None).await,
            Action::SetDefault(..) => self.new_default(&def, step).await,
            _ => Err(corrupt()),
        }
    }

    /// `ALTER COLUMN SET DEFAULT`.
    pub(super) async fn new_default(&self, def: &TableDef, step: &Action) -> Result<(), Error> {
        let Action::SetDefault(name, e) = step else {
            return Err(corrupt());
        };
        let at = column(def, name)?;
        let c = &def.columns[at];
        if c.identity.is_some() {
            let is = "is an identity column";
            return Err(identity(SqlState::SYNTAX_ERROR, name, def, is).into());
        }
        let text = self.of.default_text(e, c, (self.by.style, self.by.now))?;
        self.set_default(def, at, text).await
    }
}
