//! Statements: `CREATE TABLE`, `INSERT ... VALUES` and `SELECT`.

use super::lex::{Tok, lex};
use super::sql::{P, RESERVED, Select, Stmt, Target, Unsupported};

impl P {
    fn select(&mut self) -> Result<Select, Unsupported> {
        self.expect_word("select")?;
        if self.word("distinct") || self.word("all") {
            return Err("SELECT DISTINCT".into());
        }
        let mut targets = Vec::new();
        loop {
            if self.eat_op("*") {
                targets.push(Target::Star);
            } else if matches!(self.t.get(self.at + 1), Some(Tok::Op(o)) if o == ".")
                && matches!(self.t.get(self.at + 2), Some(Tok::Op(o)) if o == "*")
            {
                self.at += 3;
                targets.push(Target::Star);
            } else {
                targets.push(Target::Expr(self.expr()?));
                // An output name, after AS or bare.
                let bare = matches!(self.peek(), Some(Tok::Word(w)) if !RESERVED.contains(&w.as_str()))
                    || matches!(self.peek(), Some(Tok::Quoted(_)));
                if self.eat_word("as") || bare {
                    self.ident()?;
                }
            }
            if !self.eat_op(",") {
                break;
            }
        }
        let mut from = None;
        if self.eat_word("from") {
            if self.op("(") {
                return Err("FROM (subquery)".into());
            }
            let t = self.ident()?;
            if self.op("(") {
                return Err("FROM function".into());
            }
            self.eat_word("as");
            let alias = match self.peek() {
                Some(Tok::Word(w)) if !RESERVED.contains(&w.as_str()) => Some(self.ident()?),
                _ => None,
            };
            if self.op(",") || self.word("join") || self.word("cross") || self.word("left") {
                return Err("more than one table".into());
            }
            from = Some((t, alias));
        }
        let filter = if self.eat_word("where") {
            Some(self.expr()?)
        } else {
            None
        };
        let mut group_by = Vec::new();
        if self.eat_word("group") {
            self.expect_word("by")?;
            group_by.push(self.expr()?);
            while self.eat_op(",") {
                group_by.push(self.expr()?);
            }
        }
        let having = if self.eat_word("having") {
            Some(self.expr()?)
        } else {
            None
        };
        let mut order = Vec::new();
        if self.eat_word("order") {
            self.expect_word("by")?;
            loop {
                let e = self.expr()?;
                let desc = if self.eat_word("desc") {
                    true
                } else {
                    self.eat_word("asc");
                    false
                };
                if self.word("using") {
                    return Err("ORDER BY USING".into());
                }
                let nulls = if self.eat_word("nulls") {
                    Some(if self.eat_word("first") {
                        true
                    } else {
                        self.expect_word("last")?;
                        false
                    })
                } else {
                    None
                };
                order.push((e, desc, nulls));
                if !self.eat_op(",") {
                    break;
                }
            }
        }
        let limit = if self.eat_word("limit") {
            Some(self.expr()?)
        } else {
            None
        };
        Ok(Select {
            targets,
            from,
            filter,
            group_by,
            having,
            order,
            limit,
        })
    }

    fn stmt(&mut self) -> Result<Stmt, Unsupported> {
        let s = if self.eat_word("create") {
            // A temporary table is a table here: one session.
            if !self.eat_word("temp") {
                self.eat_word("temporary");
            }
            self.expect_word("table")?;
            let name = self.ident()?;
            if self.word("as") {
                return Err("CREATE TABLE AS".into());
            }
            self.expect_op("(")?;
            let mut cols = Vec::new();
            loop {
                let c = self.ident()?;
                cols.push((c, self.type_name()?));
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
            Stmt::Create(name, cols)
        } else if self.eat_word("insert") {
            self.expect_word("into")?;
            let name = self.ident()?;
            let cols = if self.eat_op("(") {
                let mut c = vec![self.ident()?];
                while self.eat_op(",") {
                    c.push(self.ident()?);
                }
                self.expect_op(")")?;
                Some(c)
            } else {
                None
            };
            self.expect_word("values")?;
            let mut rows = Vec::new();
            loop {
                self.expect_op("(")?;
                rows.push(self.list()?);
                self.expect_op(")")?;
                if !self.eat_op(",") {
                    break;
                }
            }
            Stmt::Insert(name, cols, rows)
        } else if self.word("select") {
            Stmt::Select(Box::new(self.select()?))
        } else if self.eat_word("begin") {
            if !self.eat_word("transaction") {
                self.eat_word("work");
            }
            Stmt::Begin
        } else if self.word("start") {
            self.eat_word("start");
            if !self.eat_word("transaction") {
                return Err("START without TRANSACTION".into());
            }
            Stmt::Begin
        } else if self.eat_word("commit") || self.eat_word("end") {
            if !self.eat_word("transaction") {
                self.eat_word("work");
            }
            Stmt::Commit
        } else if self.eat_word("truncate") {
            self.eat_word("table");
            Stmt::DeleteAll(self.ident()?)
        } else if self.eat_word("delete") {
            self.expect_word("from")?;
            let name = self.ident()?;
            if self.word("where") || self.word("using") || self.word("returning") {
                return Err("DELETE with a condition".into());
            }
            Stmt::DeleteAll(name)
        } else {
            return Err(format!("statement {:?}", self.peek()));
        };
        self.eat_op(";");
        if self.at != self.t.len() {
            return Err(format!("trailing {:?}", self.peek()));
        }
        Ok(s)
    }
}

/// Parses one statement.
pub fn parse(s: &str) -> Result<Stmt, Unsupported> {
    let mut p = P { t: lex(s)?, at: 0 };
    p.stmt()
}
