//! `ADD CHECK` and `VALIDATE CONSTRAINT`.

use super::*;

impl Change<'_> {
    /// `ATAddCheckConstraint`.
    pub(super) async fn add_check(&mut self, table: &Table, step: &Action) -> Result<(), Error> {
        let Action::AddCheck {
            name,
            condition,
            not_valid,
            no_inherit,
        } = step
        else {
            return Err(corrupt());
        };
        let (db, txn, def) = (self.db, self.txn, &*table.def);
        let under = (self.by.style, self.by.now);
        let (expr, reads) = self.of.check_text(condition, def, under)?;
        let name = match name {
            Some(n) if table.has_constraint(n) => return Err(constraint_exists(n, def)),
            Some(n) => n.clone(),
            None => {
                let mut reads = reads.iter().map(|c| &*def.columns[*c].name);
                let one = reads.next().filter(|_| reads.next().is_none());
                let known = Box::pin(Snapshot::newest(txn, db)).await?;
                let mut names = (0..).map(|n| candidate(&def.name, one.as_slice(), "check", n));
                let free = |n: &String| !known.has_constraint(&def.schema, n);
                names.find(free).unwrap_or_default()
            }
        };
        let check = CheckDef {
            id: db.take_id(txn)?,
            name,
            expr,
            valid: !not_valid,
            no_inherit: *no_inherit,
        };
        db.put_check(txn, self.id, &check)?;
        self.named.push(check.name.clone());
        if check.valid {
            self.out.checks.push(check.id);
        }
        let mut new = def.clone();
        new.checks.push(check);
        self.uses(def, &new).await
    }

    /// `ATExecValidateConstraint`.
    pub(super) fn validate(&mut self, table: &Table, name: &str) -> Result<(), Error> {
        let def = &*table.def;
        if let Some(c) = def.checks.iter().find(|c| c.name == name) {
            if c.valid {
                return Ok(());
            }
            self.out.checks.push(c.id);
            let valid = CheckDef {
                valid: true,
                ..c.clone()
            };
            return self.db.put_check(self.txn, self.id, &valid);
        }
        if let Some(k) = table.foreign.iter().find(|k| k.name == name) {
            return self.validate_foreign(k);
        }
        if table.has_constraint(name) {
            let e = format!(
                "constraint \"{name}\" of relation \"{}\" is not a foreign key or check constraint",
                def.name
            );
            return Err(error(SqlState::WRONG_OBJECT_TYPE, e));
        }
        let e = no_constraint(name, def);
        Err(error(SqlState::UNDEFINED_OBJECT, e))
    }
}
