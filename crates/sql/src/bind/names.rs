//! Names for messages: columns' and statements'.

use pg_query::protobuf::node::Node as N;

use crate::ir::ColId;

/// `(relation, column)` names per column id, in one buffer: a statement binds every column of
/// every table it reads, and two strings per column were most of the binder's allocations.
pub struct Names {
    text: String,
    spans: Vec<[u32; 3]>,
    /// The first columns of references to queries of a `WITH`, and what each query is called.
    with: Vec<(ColId, String)>,
}

impl Default for Names {
    /// Room for a few tables' columns, so that binding one rarely grows the buffers.
    fn default() -> Self {
        Names {
            text: String::with_capacity(256),
            spans: Vec::with_capacity(16),
            with: Vec::new(),
        }
    }
}

impl Names {
    /// Names the next column id.
    pub fn push(&mut self, rel: &str, col: &str) {
        let start = u32::try_from(self.text.len()).unwrap_or(u32::MAX);
        self.text.push_str(rel);
        self.text.push_str(col);
        let len = |s: &str| u32::try_from(s.len()).unwrap_or(u32::MAX);
        self.spans.push([start, len(rel), len(col)]);
    }

    /// Gives the next column id the names of column `id`.
    pub fn repeat(&mut self, id: ColId) {
        let new = self.spans.len() as ColId;
        if let Some(name) = self.common(id).map(str::to_string) {
            self.with.push((new, name));
        }
        self.spans.push(self.spans[id as usize]);
    }

    /// Says that `id` is the first column of a reference to the query `name` of a `WITH`.
    pub fn refer(&mut self, id: ColId, name: &str) {
        self.with.push((id, name.to_string()));
    }

    /// The query of a `WITH` of which `id` is the first column of a reference.
    pub fn common(&self, id: ColId) -> Option<&str> {
        let found = self.with.iter().find(|(c, _)| *c == id);
        found.map(|(_, name)| &**name)
    }

    /// Renames column `id`.
    pub fn set(&mut self, id: ColId, rel: &str, col: &str) {
        let at = self.spans.len();
        self.push(rel, col);
        self.spans.swap_remove(id as usize);
        debug_assert!(at > id as usize);
    }

    /// The same, if there is such a column.
    pub fn find(&self, id: ColId) -> Option<(&str, &str)> {
        ((id as usize) < self.spans.len()).then(|| self.get(id))
    }

    /// Column `id`'s relation and column names.
    pub fn get(&self, id: ColId) -> (&str, &str) {
        let [s, r, c] = self.spans[id as usize].map(|v| v as usize);
        (&self.text[s..s + r], &self.text[s + r..s + r + c])
    }
}

/// Postgres's command tag for a statement kind the binder does not take (`cmdtaglist.h`).
pub(super) fn statement(node: &N) -> &'static str {
    match node {
        N::MergeStmt(_) => "MERGE",
        N::CreateStmt(_) => "CREATE TABLE",
        N::CreateTableAsStmt(_) => "CREATE TABLE AS",
        N::IndexStmt(_) => "CREATE INDEX",
        N::ViewStmt(_) => "CREATE VIEW",
        N::DropStmt(_) => "DROP",
        N::AlterTableStmt(_) => "ALTER TABLE",
        N::TruncateStmt(_) => "TRUNCATE TABLE",
        N::TransactionStmt(_) => "transaction control",
        N::VariableSetStmt(_) => "SET",
        N::VariableShowStmt(_) => "SHOW",
        N::ExplainStmt(_) => "EXPLAIN",
        N::CopyStmt(_) => "COPY",
        N::PrepareStmt(_) => "PREPARE",
        N::ExecuteStmt(_) => "EXECUTE",
        N::DeallocateStmt(_) => "DEALLOCATE",
        N::CallStmt(_) => "CALL",
        N::DoStmt(_) => "DO",
        N::LockStmt(_) => "LOCK TABLE",
        N::VacuumStmt(v) if v.is_vacuumcmd => "VACUUM",
        N::VacuumStmt(_) => "ANALYZE",
        _ => "this statement",
    }
}
