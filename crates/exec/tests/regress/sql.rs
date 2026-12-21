//! A parser for the subset of SQL the ported regression statements use:
//! `CREATE TABLE`, `INSERT ... VALUES`, and `SELECT` with one table, a
//! `WHERE`, `ORDER BY` and `LIMIT`. Precedence follows Postgres's grammar
//! (`::` above unary minus above `* / %` above `+ -` above other operators
//! above `LIKE`/`IN`/`BETWEEN` above comparisons above `IS` above `NOT`
//! above `AND` above `OR`); a negated number is one constant, as
//! `doNegate` makes it. Anything else is `Unsupported`, and the statement
//! is counted as not ported.

/// Why a statement is not ported.
pub type Unsupported = String;

#[derive(Clone, Debug, PartialEq)]
pub enum Ast {
    /// A number as written, with its sign when negated.
    Num(String),
    Str(String),
    Null,
    Bool(bool),
    Col(Option<String>, String),
    /// `type 'literal'`, `x::type` and `CAST(x AS type)`.
    Cast(Box<Ast>, String),
    Unary(&'static str, Box<Ast>),
    Binary(String, Box<Ast>, Box<Ast>),
    Func(String, Vec<Ast>),
    InList(Box<Ast>, Vec<Ast>, bool),
    Between(Box<Ast>, Box<Ast>, Box<Ast>, bool),
    Case(Option<Box<Ast>>, Vec<(Ast, Ast)>, Option<Box<Ast>>),
    /// An aggregate call: its name, argument (none for `count(*)`) and
    /// `FILTER (WHERE ..)`.
    Agg(String, Option<Box<Ast>>, Option<Box<Ast>>),
}

/// The aggregates the executor runs.
pub const AGGREGATES: [&str; 8] = [
    "count", "sum", "avg", "min", "max", "bool_and", "bool_or", "every",
];

#[derive(Clone, Debug)]
pub enum Target {
    Star,
    Expr(Ast),
}

#[derive(Clone, Debug)]
pub struct Select {
    pub targets: Vec<Target>,
    pub from: Option<(String, Option<String>)>,
    pub filter: Option<Ast>,
    pub group_by: Vec<Ast>,
    pub having: Option<Ast>,
    pub order: Vec<(Ast, bool, Option<bool>)>,
    pub limit: Option<Ast>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Create(String, Vec<(String, String)>),
    Insert(String, Option<Vec<String>>, Vec<Vec<Ast>>),
    Select(Box<Select>),
    /// `BEGIN` or `START TRANSACTION`.
    Begin,
    /// `COMMIT` or `END`.
    Commit,
    /// `DELETE FROM t` with no `WHERE`, or `TRUNCATE t`.
    DeleteAll(String),
}

use super::lex::Tok;

pub(super) struct P {
    pub(super) t: Vec<Tok>,
    pub(super) at: usize,
}

pub(super) const RESERVED: [&str; 27] = [
    "group", "having", "for", "from", "where", "order", "limit", "as", "and", "or", "not", "is",
    "in", "like", "ilike", "between", "then", "else", "end", "when", "by", "asc", "desc", "nulls",
    "values", "select", "offset",
];

impl P {
    pub(super) fn peek(&self) -> Option<&Tok> {
        self.t.get(self.at)
    }
    pub(super) fn word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Word(x)) if x == w)
    }
    pub(super) fn op(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(x)) if x == o)
    }
    pub(super) fn eat_word(&mut self, w: &str) -> bool {
        let y = self.word(w);
        self.at += usize::from(y);
        y
    }
    pub(super) fn eat_op(&mut self, o: &str) -> bool {
        let y = self.op(o);
        self.at += usize::from(y);
        y
    }
    pub(super) fn expect_op(&mut self, o: &str) -> Result<(), Unsupported> {
        if self.eat_op(o) {
            Ok(())
        } else {
            Err(format!("expected {o} at {:?}", self.peek()))
        }
    }
    pub(super) fn expect_word(&mut self, w: &str) -> Result<(), Unsupported> {
        if self.eat_word(w) {
            Ok(())
        } else {
            Err(format!("expected {w} at {:?}", self.peek()))
        }
    }
    pub(super) fn ident(&mut self) -> Result<String, Unsupported> {
        match self.peek().cloned() {
            Some(Tok::Word(w)) => {
                self.at += 1;
                Ok(w)
            }
            Some(Tok::Quoted(w)) => {
                self.at += 1;
                Ok(w)
            }
            t => Err(format!("expected a name at {t:?}")),
        }
    }

    /// A type name: one or two words with an optional typmod.
    pub(super) fn type_name(&mut self) -> Result<String, Unsupported> {
        let mut name = self.ident()?;
        for second in ["precision", "varying"] {
            if self.eat_word(second) {
                name = format!("{name} {second}");
            }
        }
        self.zone_suffix(&mut name)?;
        if self.eat_op("(") {
            let mut mods = Vec::new();
            loop {
                match self.peek().cloned() {
                    Some(Tok::Num(n)) => mods.push(n),
                    t => return Err(format!("typmod {t:?}")),
                }
                self.at += 1;
                if !self.eat_op(",") {
                    break;
                }
            }
            self.expect_op(")")?;
            name = format!("{name}({})", mods.join(","));
            self.zone_suffix(&mut name)?;
        }
        Ok(name)
    }

    /// `timestamp without time zone` is `timestamp`; `with time zone`
    /// names `timestamptz`.
    fn zone_suffix(&mut self, name: &mut String) -> Result<(), Unsupported> {
        let save = self.at;
        let with = if self.eat_word("without") {
            false
        } else if self.eat_word("with") {
            true
        } else {
            return Ok(());
        };
        if !(self.eat_word("time") && self.eat_word("zone")) {
            self.at = save;
            return Ok(());
        }
        if with {
            return Err(format!("type {name} with time zone"));
        }
        Ok(())
    }

    pub(super) fn expr(&mut self) -> Result<Ast, Unsupported> {
        self.or()
    }
    pub(super) fn or(&mut self) -> Result<Ast, Unsupported> {
        let mut l = self.and()?;
        while self.eat_word("or") {
            l = Ast::Binary("or".into(), Box::new(l), Box::new(self.and()?));
        }
        Ok(l)
    }
    pub(super) fn and(&mut self) -> Result<Ast, Unsupported> {
        let mut l = self.not()?;
        while self.eat_word("and") {
            l = Ast::Binary("and".into(), Box::new(l), Box::new(self.not()?));
        }
        Ok(l)
    }
    pub(super) fn not(&mut self) -> Result<Ast, Unsupported> {
        if self.eat_word("not") {
            return Ok(Ast::Unary("not", Box::new(self.not()?)));
        }
        self.is()
    }
    pub(super) fn is(&mut self) -> Result<Ast, Unsupported> {
        let mut l = self.cmp()?;
        while self.eat_word("is") {
            let not = self.eat_word("not");
            let u = if self.eat_word("null") {
                if not { "is not null" } else { "is null" }
            } else if self.eat_word("true") {
                if not { "is not true" } else { "is true" }
            } else if self.eat_word("false") {
                if not { "is not false" } else { "is false" }
            } else if self.eat_word("distinct") {
                self.expect_word("from")?;
                let r = self.cmp()?;
                let op = if not {
                    "is not distinct from"
                } else {
                    "is distinct from"
                };
                l = Ast::Binary(op.into(), Box::new(l), Box::new(r));
                continue;
            } else {
                return Err(format!("IS {:?}", self.peek()));
            };
            l = Ast::Unary(u, Box::new(l));
        }
        Ok(l)
    }
    pub(super) fn cmp(&mut self) -> Result<Ast, Unsupported> {
        let l = self.pattern()?;
        for op in ["<=", ">=", "<>", "!=", "<", ">", "="] {
            if self.eat_op(op) {
                let r = self.pattern()?;
                let op = if op == "!=" { "<>" } else { op };
                return Ok(Ast::Binary(op.into(), Box::new(l), Box::new(r)));
            }
        }
        Ok(l)
    }
    pub(super) fn pattern(&mut self) -> Result<Ast, Unsupported> {
        let l = self.other()?;
        let save = self.at;
        let not = self.eat_word("not");
        for (w, op) in [("like", "like"), ("ilike", "ilike")] {
            if self.eat_word(w) {
                let r = self.other()?;
                if self.word("escape") {
                    return Err("LIKE ... ESCAPE".into());
                }
                let op = if not { format!("not {op}") } else { op.into() };
                return Ok(Ast::Binary(op, Box::new(l), Box::new(r)));
            }
        }
        if self.eat_word("in") {
            self.expect_op("(")?;
            if self.word("select") {
                return Err("IN (subquery)".into());
            }
            let list = self.list()?;
            self.expect_op(")")?;
            return Ok(Ast::InList(Box::new(l), list, not));
        }
        if self.eat_word("between") {
            if self.word("symmetric") {
                return Err("BETWEEN SYMMETRIC".into());
            }
            let lo = self.other()?;
            self.expect_word("and")?;
            let hi = self.other()?;
            return Ok(Ast::Between(Box::new(l), Box::new(lo), Box::new(hi), not));
        }
        self.at = save;
        Ok(l)
    }
    pub(super) fn other(&mut self) -> Result<Ast, Unsupported> {
        // Postgres parses `||` and the `~~` family as one generic operator
        // level, left-associative, above comparison and below `+`.
        let mut l = self.add()?;
        loop {
            let name = [
                ("||", "||"),
                ("~~", "like"),
                ("!~~", "not like"),
                ("~~*", "ilike"),
                ("!~~*", "not ilike"),
            ]
            .into_iter()
            .find(|(op, _)| self.eat_op(op));
            let Some((_, name)) = name else {
                return Ok(l);
            };
            l = Ast::Binary(name.into(), Box::new(l), Box::new(self.add()?));
        }
    }
    pub(super) fn add(&mut self) -> Result<Ast, Unsupported> {
        let mut l = self.mul()?;
        loop {
            let op = if self.eat_op("+") {
                "+"
            } else if self.eat_op("-") {
                "-"
            } else {
                return Ok(l);
            };
            l = Ast::Binary(op.into(), Box::new(l), Box::new(self.mul()?));
        }
    }
    pub(super) fn mul(&mut self) -> Result<Ast, Unsupported> {
        let mut l = self.unary()?;
        loop {
            let op = if self.eat_op("*") {
                "*"
            } else if self.eat_op("/") {
                "/"
            } else if self.eat_op("%") {
                "%"
            } else {
                return Ok(l);
            };
            l = Ast::Binary(op.into(), Box::new(l), Box::new(self.unary()?));
        }
    }
    pub(super) fn unary(&mut self) -> Result<Ast, Unsupported> {
        if self.eat_op("+") {
            return self.unary();
        }
        if self.eat_op("-") {
            let e = self.unary()?;
            return Ok(match e {
                Ast::Num(n) if !n.starts_with('-') => Ast::Num(format!("-{n}")),
                Ast::Num(n) => Ast::Num(n[1..].to_string()),
                e => Ast::Unary("-", Box::new(e)),
            });
        }
        self.cast()
    }
    pub(super) fn cast(&mut self) -> Result<Ast, Unsupported> {
        let mut e = self.primary()?;
        while self.eat_op("::") {
            e = Ast::Cast(Box::new(e), self.type_name()?);
        }
        Ok(e)
    }
    pub(super) fn list(&mut self) -> Result<Vec<Ast>, Unsupported> {
        let mut v = vec![self.expr()?];
        while self.eat_op(",") {
            v.push(self.expr()?);
        }
        Ok(v)
    }
    pub(super) fn primary(&mut self) -> Result<Ast, Unsupported> {
        let t = self.peek().cloned().ok_or("unexpected end")?;
        self.at += 1;
        Ok(match t {
            Tok::Num(n) => Ast::Num(n),
            Tok::Str(s) => Ast::Str(s),
            Tok::Op(o) if o == "(" => {
                if self.word("select") {
                    return Err("subquery".into());
                }
                let e = self.expr()?;
                self.expect_op(")")?;
                e
            }
            Tok::Quoted(q) => self.column(q)?,
            Tok::Word(w) => match w.as_str() {
                "null" => Ast::Null,
                "true" => Ast::Bool(true),
                "false" => Ast::Bool(false),
                "cast" => {
                    self.expect_op("(")?;
                    let e = self.expr()?;
                    self.expect_word("as")?;
                    let t = self.type_name()?;
                    self.expect_op(")")?;
                    Ast::Cast(Box::new(e), t)
                }
                "case" => self.case()?,
                _ if RESERVED.contains(&w.as_str()) => return Err(format!("keyword {w}")),
                _ => {
                    // `type 'literal'`, possibly with a two-word type.
                    let save = self.at;
                    self.at -= 1;
                    if let Ok(t) = self.type_name()
                        && let Some(Tok::Str(s)) = self.peek().cloned()
                    {
                        self.at += 1;
                        return Ok(Ast::Cast(Box::new(Ast::Str(s)), t));
                    }
                    self.at = save;
                    if w == "substring" && self.eat_op("(") {
                        // `SUBSTRING(x FROM a [FOR b])` or the plain call.
                        let x = self.expr()?;
                        let mut args = vec![x];
                        if self.eat_word("from") {
                            args.push(self.expr()?);
                            if self.eat_word("for") {
                                args.push(self.expr()?);
                            }
                        } else if self.eat_word("for") {
                            args.push(Ast::Num("1".into()));
                            args.push(self.expr()?);
                        } else {
                            while self.eat_op(",") {
                                args.push(self.expr()?);
                            }
                        }
                        self.expect_op(")")?;
                        return Ok(Ast::Func("substr".into(), args));
                    }
                    if AGGREGATES.contains(&w.as_str()) && self.eat_op("(") {
                        if self.word("distinct") || self.word("all") {
                            return Err("aggregate DISTINCT or ALL".into());
                        }
                        let arg = if w == "count" && self.eat_op("*") {
                            None
                        } else {
                            Some(Box::new(self.expr()?))
                        };
                        if self.op(",") || self.word("order") {
                            return Err("aggregate arguments".into());
                        }
                        self.expect_op(")")?;
                        let filter = if self.eat_word("filter") {
                            self.expect_op("(")?;
                            self.expect_word("where")?;
                            let f = self.expr()?;
                            self.expect_op(")")?;
                            Some(Box::new(f))
                        } else {
                            None
                        };
                        if self.word("over") || self.word("within") {
                            return Err("window aggregate".into());
                        }
                        return Ok(Ast::Agg(w, arg, filter));
                    }
                    if self.eat_op("(") {
                        let args = if self.eat_op(")") {
                            vec![]
                        } else {
                            if self.word("distinct") || self.op("*") {
                                return Err("aggregate".into());
                            }
                            let a = self.list()?;
                            self.expect_op(")")?;
                            a
                        };
                        if self.word("over") || self.word("filter") {
                            return Err("window or aggregate".into());
                        }
                        Ast::Func(w, args)
                    } else {
                        self.column(w)?
                    }
                }
            },
            t => return Err(format!("token {t:?}")),
        })
    }
    pub(super) fn column(&mut self, first: String) -> Result<Ast, Unsupported> {
        if self.eat_op(".") {
            if self.op("*") {
                return Err("qualified star in an expression".into());
            }
            return Ok(Ast::Col(Some(first), self.ident()?));
        }
        Ok(Ast::Col(None, first))
    }
    pub(super) fn case(&mut self) -> Result<Ast, Unsupported> {
        let operand = if self.word("when") {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        let mut whens = Vec::new();
        while self.eat_word("when") {
            let w = self.expr()?;
            self.expect_word("then")?;
            whens.push((w, self.expr()?));
        }
        let otherwise = if self.eat_word("else") {
            Some(Box::new(self.expr()?))
        } else {
            None
        };
        self.expect_word("end")?;
        Ok(Ast::Case(operand, whens, otherwise))
    }
}
