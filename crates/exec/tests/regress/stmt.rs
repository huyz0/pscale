//! Statements: `CREATE TABLE`, `INSERT ... VALUES` and `SELECT`; and the
//! split of a script into statements.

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
        if self.word("group") || self.word("having") {
            return Err("GROUP BY".into());
        }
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
            Stmt::Select(self.select()?)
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

/// Splits a script into statements: each ends at a `;` outside quotes.
/// Comment-only text is dropped; psql meta-commands are kept as
/// statements (they are not ported).
pub fn split(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for line in script.lines() {
        let t = line.trim_start();
        if !quote && cur.trim().is_empty() && (t.starts_with("--") || t.is_empty()) {
            continue;
        }
        if !quote && cur.trim().is_empty() && t.starts_with('\\') {
            out.push(line.to_string());
            continue;
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        let mut ended = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if quote {
                quote = c != '\'';
            } else if c == '\'' {
                quote = true;
            } else if c == '-' && chars.peek() == Some(&'-') {
                break;
            } else if c == ';' {
                ended = true;
            }
        }
        if ended && !quote {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}
