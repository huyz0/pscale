//! Names for messages: columns' and statements'.

use pg_query::protobuf::node::Node as N;

use crate::ir::ColId;

/// `(relation, column)` names per column id, in one buffer: a statement binds every column of
/// every table it reads, and two strings per column were most of the binder's allocations.
pub struct Names {
    text: String,
    spans: Vec<[u32; 3]>,
}

impl Default for Names {
    /// Room for a few tables' columns, so that binding one rarely grows the buffers.
    fn default() -> Self {
        Names {
            text: String::with_capacity(256),
            spans: Vec::with_capacity(16),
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

    /// Renames column `id`.
    pub fn set(&mut self, id: ColId, rel: &str, col: &str) {
        let at = self.spans.len();
        self.push(rel, col);
        self.spans.swap_remove(id as usize);
        debug_assert!(at > id as usize);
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
