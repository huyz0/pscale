//! `COPY FROM STDIN`: what the client sends, cut anywhere, as rows of a table (`copyfrom.c`).

use pscale_exec::row::Writer;
use pscale_exec::scalar::eval::Env;
use pscale_exec::scalar::ops::{assign_cast, input};
use pscale_exec::types::{Datum, TypeKind};
use pscale_sql::utility::{CopyFormat, CopyOptions, Header};
use pscale_store::StoreError;
use pscale_txn::TxnError;
use pscale_wire::{PgError, Severity};

use super::binary::{self, bad};
use super::context::{At, cut};
use super::fields::{Field, Fields};
use super::into::{Destination, Pending, comes_first};
use super::lines::{Line, Lines};
use crate::dml::Target;
use crate::error::{Failure, Result};
use crate::params::{self, Of, utf8};

/// A line or a row as it comes, of more bytes, is refused: sixteen times what a table's row may be, for
/// escapes and spaces. What is made of it, which is not charged, is held to [`Destination::check_width`].
pub(super) const LONGEST: usize = 16 << 20;
/// Room for the beginning of a row is given back beyond this, once it is empty.
const KEPT: usize = 64 << 10;

/// A `COPY FROM` that waits for rows.
pub(crate) struct CopyIn {
    to: Destination,
    from: From,
    /// The beginning of a row whose end has not come yet, charged to the statement.
    rest: Vec<u8>,
    held: pscale_exec::memory::Reservation,
    /// Rows written.
    count: u64,
}

/// How the rows are read.
struct From {
    options: CopyOptions,
    lines: Lines,
    fields: Fields,
    rows: binary::Rows,
    /// The first line is not a row.
    header: Header,
    /// `\.` was read: what follows does not count.
    ended: bool,
    pending: Pending,
    /// Room for one row.
    row: Writer,
    /// The values of its columns that a key or an index has, the others null.
    keys: Vec<Datum>,
    /// Which of its values are the default.
    defaults: Vec<bool>,
    skipped: u64,
}

impl CopyIn {
    pub(super) fn new(to: Destination, options: CopyOptions) -> Self {
        let csv = options.format == CopyFormat::Csv;
        CopyIn {
            held: to.st.budget.reservation(),
            to,
            from: From {
                lines: Lines::new(csv.then_some((options.quote, options.escape))),
                fields: Fields::default(),
                rows: binary::Rows::default(),
                header: options.header,
                ended: false,
                pending: Pending::default(),
                row: Writer::default(),
                keys: Vec::new(),
                defaults: Vec::new(),
                skipped: 0,
                options,
            },
            rest: Vec::new(),
            count: 0,
        }
    }

    /// Whether its rows go through a query, which may read settings.
    pub(super) fn evaluates(&self) -> bool {
        !self.to.is_plain
    }

    /// `e`, which ends it, with where it was.
    pub(crate) fn within(&self, e: Failure) -> Failure {
        self.to.within(e, At::Line(self.from.lines.number))
    }

    /// Takes the next bytes.
    pub(super) async fn feed(&mut self, data: &[u8], notices: &mut Vec<PgError>) -> Result<()> {
        if let Some(reason) = self.to.st.stop.interrupt.get() {
            return Err(self.within(reason.error().into()));
        }
        if self.rest.is_empty() {
            let read = self.read(data, false, notices).await?;
            self.check_size(data.len() - read)?;
            return self.keep(&data[read..]);
        }
        self.keep(data)?;
        let mut rest = std::mem::take(&mut self.rest);
        let read = self.read(&rest, false, notices).await?;
        rest.drain(..read);
        if rest.is_empty() && rest.capacity() > KEPT {
            rest = Vec::new();
        }
        self.held.resize(rest.capacity())?;
        self.rest = rest;
        self.check_size(self.rest.len())
    }

    /// Refuses the row that begins with `len` bytes if they are too many.
    fn check_size(&self, len: usize) -> Result<()> {
        if self.from.ended {
            return Ok(());
        }
        check_size(len).map_err(|e| self.within(e))
    }

    /// Keeps `data` until more comes.
    fn keep(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() || self.from.ended {
            return Ok(());
        }
        let need = self.rest.len() + data.len();
        if need > self.rest.capacity() {
            // Twice as much each time, as the vector takes.
            let room = need.max(2 * self.rest.capacity());
            self.held.resize(room).map_err(|e| self.within(e.into()))?;
            self.rest.reserve_exact(room - self.rest.len());
        }
        self.rest.extend_from_slice(data);
        Ok(())
    }

    /// Writes what is left once all has come; returns how many rows were written.
    pub(super) async fn finish(&mut self, notices: &mut Vec<PgError>) -> Result<u64> {
        let rest = std::mem::take(&mut self.rest);
        self.read(&rest, true, notices).await?;
        let mut target = Target::new(&self.to.st, &self.to.write, &self.to.table).await?;
        self.count += self.from.pending.write(&self.to, &mut target).await?;
        match self.from.skipped {
            0 => {}
            1 => notices.push(notice(
                "1 row was skipped due to data type incompatibility".to_string(),
            )),
            n => notices.push(notice(format!(
                "{n} rows were skipped due to data type incompatibility"
            ))),
        }
        Ok(self.count)
    }

    /// Reads the rows of `input`, of which all has come if `ended`; returns how far they go.
    async fn read(
        &mut self,
        input: &[u8],
        ended: bool,
        notices: &mut Vec<PgError>,
    ) -> Result<usize> {
        let CopyIn { to, from, .. } = self;
        let mut target = Target::new(&to.st, &to.write, &to.table).await?;
        let mut at = 0;
        while !from.ended {
            let step = match from.options.format {
                CopyFormat::Binary => from.binary(to, &target, &input[at..], ended),
                _ => from.line(to, &target, &input[at..], ended, notices),
            };
            match step {
                Ok(Some(read)) => at += read,
                // What follows the mark that ends the rows is not kept.
                Ok(None) => return Ok(if from.ended { input.len() } else { at }),
                Err(e) => {
                    // What the query that the rows before it go through says of them comes first.
                    if !to.is_plain {
                        let before = from.pending.write(to, &mut target).await;
                        before.or_else(|b| if comes_first(&b) { Err(b) } else { Ok(0) })?;
                    }
                    return Err(e);
                }
            }
            if from.pending.is_full() {
                self.count += from.pending.write(to, &mut target).await?;
            }
        }
        Ok(input.len())
    }
}

fn check_size(len: usize) -> Result<()> {
    if len > LONGEST {
        Err(too_big())
    } else {
        Ok(())
    }
}

/// What the store says of a row that it does not take.
pub(super) fn too_big() -> Failure {
    StoreError::from(TxnError::RowTooLarge).into()
}

fn notice(message: String) -> PgError {
    PgError::new(Severity::Notice, *b"00000", message)
}

/// Whether the input function of a `kind` said `e` of what it was given: such a row can be left out.
fn is_of_value(e: &Failure, kind: TypeKind) -> bool {
    match &e.0.code {
        // The parsers of names and types raise it, whoever asks.
        b"42601" | b"22023" => !kind.element().unwrap_or(kind).is_reg(),
        b"3F000" | b"42602" | b"42704" | b"42725" | b"42883" | b"42P01" | b"42P02" | b"54000"
        | b"54023" => true,
        code => code.starts_with(b"22"),
    }
}

impl From {
    /// Reads the first line of `input`: how long it is, or `None` if it is not there.
    fn line(
        &mut self,
        to: &Destination,
        target: &Target<'_>,
        input: &[u8],
        ended: bool,
        notices: &mut Vec<PgError>,
    ) -> Result<Option<usize>> {
        let number = |lines: &Lines| At::Line(lines.number);
        let next = self.lines.next(input, ended);
        let (len, read) = match next.map_err(|e| to.within(e.into(), number(&self.lines)))? {
            Line::Partial => return Ok(None),
            Line::Whole(len, next) => (len, next),
            Line::Last(len) => {
                self.ended = true;
                // Names are looked for even where there is no line.
                if len == 0 && self.header != Header::Match {
                    return Ok(None);
                }
                (len, input.len())
            }
        };
        check_size(len).map_err(|e| to.within(e, number(&self.lines)))?;
        let line = utf8(&input[..len]).map_err(|e| to.within(e, number(&self.lines)))?;
        let text = At::Text(self.lines.number, line);
        let columns = to.columns.len();
        let header = std::mem::take(&mut self.header);
        if header != Header::Names {
            let fields = match columns {
                0 if !line.is_empty() => Err(bad("extra data after last expected column")),
                0 => {
                    self.fields.all.clear();
                    Ok(())
                }
                _ => self.fields.read(line, &self.options, columns),
            };
            fields.map_err(|e| to.within(e, text))?;
        }
        match header {
            Header::None => self.values(to, target, line, notices)?,
            Header::Names => {}
            Header::Match => self.names(to, line).map_err(|e| to.within(e, text))?,
        }
        self.lines.pass();
        Ok(Some(read))
    }

    /// Checks that the values of `line` are the names of the columns.
    fn names(&self, to: &Destination, line: &str) -> Result<()> {
        let (got, expected) = (self.fields.all.len(), to.columns.len());
        if got != expected {
            let e =
                format!("wrong number of fields in header line: got {got}, expected {expected}");
            return Err(bad(e));
        }
        for (i, (field, column)) in self.fields.all.iter().zip(&to.columns).enumerate() {
            let is = match self.fields.text(*field, line)? {
                Some(name) if name == &*column.name => continue,
                Some(name) => format!("\"{name}\""),
                None => format!("null value (\"{}\")", self.options.null),
            };
            return Err(bad(format!(
                "column name mismatch in header line field {}: got {is}, expected \"{}\"",
                i + 1,
                column.name
            )));
        }
        Ok(())
    }

    /// Reads the values of `line` into a row, which waits to be written.
    fn values(
        &mut self,
        to: &Destination,
        target: &Target<'_>,
        line: &str,
        notices: &mut Vec<PgError>,
    ) -> Result<()> {
        let number = self.lines.number;
        let text = At::Text(number, line);
        let expected = to.columns.len();
        // Those are known when the line is taken apart, before its fields are counted.
        if self.options.default.is_some() {
            let mut all = self.fields.all.iter().zip(&to.columns);
            if let Some((_, c)) = all.find(|(f, c)| **f == Field::Default && !c.has_default) {
                let e = PgError::error(*b"22P04", "unexpected default marker in COPY data")
                    .with_detail(format!("Column \"{}\" has no default value.", c.name));
                return Err(to.within(e.into(), text));
            }
        }
        if self.fields.all.len() > expected {
            return Err(to.within(bad("extra data after last expected column"), text));
        }
        let env = env(to);
        self.begin(to)?;
        let csv = self.options.format == CopyFormat::Csv;
        for (i, c) in to.columns.iter().enumerate() {
            self.give_id(to, i)?;
            let Some(field) = self.fields.all.get(i) else {
                let e = format!("missing data for column \"{}\"", c.name);
                return Err(to.within(bad(e), text));
            };
            if *field == Field::Default {
                self.defaults[i] = true;
                continue;
            }
            let value = self.fields.text(*field, line);
            let mut value = value.map_err(|e| to.within(e, text))?;
            if csv {
                let null = &*self.options.null;
                value = match value {
                    None if c.force_not_null => Some(null),
                    Some(v) if c.force_null && v == null => None,
                    value => value,
                };
            }
            let Some(v) = value else { continue };
            let read = match to.keyed(c) {
                true => input(v, c.ty, &env).and_then(|d| {
                    self.row.datum(c.at, &d)?;
                    self.keys[c.at] = d;
                    Ok(())
                }),
                false => self.row.input(to.place(i, c), v, c.ty, &env),
            };
            match read {
                Ok(()) => to
                    .check_width(&self.row)
                    .map_err(|e| to.within(e, At::Line(number)))?,
                Err(e) => {
                    let e = Failure::from(e);
                    if !self.options.skips_errors || !is_of_value(&e, c.ty.kind) {
                        return Err(to.within(e, At::Value(number, &c.name, value)));
                    }
                    self.skipped += 1;
                    if self.options.verbose {
                        let e = format!(
                            "skipping row due to data type incompatibility at line {number} for column \"{}\": \"{}\"",
                            c.name,
                            cut(v)
                        );
                        let context = At::Table.context(&to.table.def.name);
                        notices.push(notice(e).with_context(context));
                    }
                    return Ok(());
                }
            }
        }
        self.add(to, target, (number, Some(line)))
            .map_err(|e| to.within(e, text))
    }

    /// Reads the first row of `input` in binary: how long it is, or `None` if it is not there.
    fn binary(
        &mut self,
        to: &Destination,
        target: &Target<'_>,
        input: &[u8],
        ended: bool,
    ) -> Result<Option<usize>> {
        let number = self.lines.number;
        let in_header = self.rows.is_in_header();
        let next = self.rows.next(input, ended);
        let len = match next {
            Err(e) if in_header => return Err(e),
            Err(e) => return Err(to.within(e, At::Line(number))),
            Ok(binary::Row::Partial) => return Ok(None),
            Ok(binary::Row::None) => {
                self.ended = true;
                return Ok(None);
            }
            Ok(binary::Row::Pass(n)) => return Ok(Some(n)),
            Ok(binary::Row::Whole(n)) => n,
        };
        check_size(len).map_err(|e| to.within(e, At::Line(number)))?;
        let row = &input[..len];
        let counted = binary::check_count(row, to.columns.len());
        counted.map_err(|e| to.within(e, At::Line(number)))?;
        let env = env(to);
        self.begin(to)?;
        let mut at = 2;
        for (i, c) in to.columns.iter().enumerate() {
            self.give_id(to, i)?;
            let (keyed, place) = (to.keyed(c), to.place(i, c));
            let mut read = || -> Result<()> {
                let Some(v) = binary::value(row, &mut at)? else {
                    return Ok(());
                };
                // A string is sent as its text.
                if !keyed && is_string(c.ty.kind) {
                    return Ok(self.row.input(place, utf8(v)?, c.ty, &env)?);
                }
                let mut d = params::binary(v, c.ty.kind, Of::Copied, &env)?;
                if c.ty.typmod >= 0 {
                    d = assign_cast(&d, c.ty, &env)?;
                }
                self.row.datum(place, &d)?;
                if keyed {
                    self.keys[place] = d;
                }
                Ok(())
            };
            read().map_err(|e| to.within(e, At::Column(number, &c.name)))?;
            to.check_width(&self.row)
                .map_err(|e| to.within(e, At::Line(number)))?;
        }
        let added = self.add(to, target, (number, None));
        added.map_err(|e| to.within(e, At::Line(number)))?;
        self.lines.pass();
        Ok(Some(len))
    }

    /// Makes room for a row of nulls.
    fn begin(&mut self, to: &Destination) -> Result<()> {
        if to.is_plain {
            let width = to.table.rows.columns.len();
            self.keys.resize(width, Datum::Null);
            for (key, _) in self.keys.iter_mut().zip(&to.asked.keyed).filter(|k| *k.1) {
                *key = Datum::Null;
            }
            return Ok(self.row.begin(width)?);
        }
        self.defaults.clear();
        self.defaults.resize(to.columns.len(), false);
        Ok(self.row.begin(to.read.columns.len())?)
    }

    /// Gives the row that is read its row id, if that comes after `read` columns: a row is written in
    /// the order of its columns, and those that a table got later follow its row id.
    #[inline]
    fn give_id(&mut self, to: &Destination, read: usize) -> Result<()> {
        if let Some((after, place)) = to.row_id
            && after == read
        {
            let id = Datum::Int8(to.st.tenure.next_row_id());
            self.row.datum(place, &id)?;
            self.keys[place] = id;
        }
        Ok(())
    }

    /// Has the row that was read wait to be written.
    fn add(
        &mut self,
        to: &Destination,
        target: &Target<'_>,
        line: (u64, Option<&str>),
    ) -> Result<()> {
        self.give_id(to, to.columns.len())?;
        // What says that a value is the default follows the values, if anything may.
        for i in to.columns.len()..to.read.columns.len() {
            let is = self.defaults.get(i - to.columns.len()).copied();
            self.row.datum(i, &Datum::Bool(is.unwrap_or(false)))?;
        }
        let row = (&self.row, &self.keys[..]);
        self.pending.add(to, target, row, line)
    }
}

/// Whether a type's values are sent in binary as they are in text.
fn is_string(kind: TypeKind) -> bool {
    matches!(kind, TypeKind::Text | TypeKind::Varchar | TypeKind::Bpchar)
}

/// What reading a value depends on.
fn env(to: &Destination) -> Env<'_> {
    Env {
        style: &to.st.style,
        now: Some(to.st.now),
        session: Some(&to.st.calls),
        ..Env::default()
    }
}
