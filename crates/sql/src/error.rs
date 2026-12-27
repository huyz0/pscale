//! Errors in Postgres's shape: a SQLSTATE, the primary message and, where Postgres reports
//! one, the 1-based character position in the statement text.

use std::fmt;

/// A five-character SQLSTATE code.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SqlState(pub [u8; 5]);

macro_rules! states {
    ($($name:ident = $code:literal, $doc:literal;)*) => {
        impl SqlState {
            $(#[doc = $doc] pub const $name: SqlState = SqlState(*$code);)*
        }
    };
}

states! {
    SYNTAX_ERROR = b"42601", "`syntax_error`";
    UNDEFINED_TABLE = b"42P01", "`undefined_table`";
    UNDEFINED_COLUMN = b"42703", "`undefined_column`";
    AMBIGUOUS_COLUMN = b"42702", "`ambiguous_column`";
    UNDEFINED_FUNCTION = b"42883", "`undefined_function`";
    AMBIGUOUS_FUNCTION = b"42725", "`ambiguous_function`";
    DATATYPE_MISMATCH = b"42804", "`datatype_mismatch`";
    CANNOT_COERCE = b"42846", "`cannot_coerce`";
    GROUPING_ERROR = b"42803", "`grouping_error`";
    WINDOWING_ERROR = b"42P20", "`windowing_error`";
    INVALID_FOREIGN_KEY = b"42830", "`invalid_foreign_key`";
    INVALID_COLUMN_REFERENCE = b"42P10", "`invalid_column_reference`";
    INVALID_CURSOR_NAME = b"34000", "`invalid_cursor_name`";
    INVALID_CURSOR_DEFINITION = b"42P11", "`invalid_cursor_definition`";
    INVALID_PSTATEMENT_DEFINITION = b"42P14", "`invalid_prepared_statement_definition`";
    UNDEFINED_PARAMETER = b"42P02", "`undefined_parameter`";
    INDETERMINATE_DATATYPE = b"42P18", "`indeterminate_datatype`";
    DUPLICATE_ALIAS = b"42712", "`duplicate_alias`";
    DUPLICATE_COLUMN = b"42701", "`duplicate_column`";
    UNDEFINED_OBJECT = b"42704", "`undefined_object`";
    INVALID_SCHEMA_NAME = b"3F000", "`invalid_schema_name`";
    WRONG_OBJECT_TYPE = b"42809", "`wrong_object_type`";
    AMBIGUOUS_ALIAS = b"42P09", "`ambiguous_alias`";
    INVALID_TABLE_DEFINITION = b"42P16", "`invalid_table_definition`";
    INVALID_OBJECT_DEFINITION = b"42P17", "`invalid_object_definition`";
    DUPLICATE_TABLE = b"42P07", "`duplicate_table`";
    DEPENDENT_OBJECTS_STILL_EXIST = b"2BP01", "`dependent_objects_still_exist`";
    INVALID_SCHEMA_DEFINITION = b"42P15", "`invalid_schema_definition`";
    DUPLICATE_SCHEMA = b"42P06", "`duplicate_schema`";
    RESERVED_NAME = b"42939", "`reserved_name`";
    DUPLICATE_OBJECT = b"42710", "`duplicate_object`";
    SEQUENCE_GENERATOR_LIMIT_EXCEEDED = b"2200H", "`sequence_generator_limit_exceeded`";
    WITH_CHECK_OPTION_VIOLATION = b"44000", "`with_check_option_violation`";
    OBJECT_NOT_IN_PREREQUISITE_STATE = b"55000", "`object_not_in_prerequisite_state`";
    OBJECT_IN_USE = b"55006", "`object_in_use`";
    CHECK_VIOLATION = b"23514", "`check_violation`";
    DUPLICATE_DATABASE = b"42P04", "`duplicate_database`";
    FOREIGN_KEY_VIOLATION = b"23503", "`foreign_key_violation`";
    UNIQUE_VIOLATION = b"23505", "`unique_violation`";
    INVALID_RECURSION = b"42P19", "`invalid_recursion`";
    GENERATED_ALWAYS = b"428C9", "`generated_always`";
    INSUFFICIENT_PRIVILEGE = b"42501", "`insufficient_privilege`";
    INVALID_TEXT_REPRESENTATION = b"22P02", "`invalid_text_representation`";
    NUMERIC_VALUE_OUT_OF_RANGE = b"22003", "`numeric_value_out_of_range`";
    DIVISION_BY_ZERO = b"22012", "`division_by_zero`";
    INVALID_DATETIME_FORMAT = b"22007", "`invalid_datetime_format`";
    DATETIME_FIELD_OVERFLOW = b"22008", "`datetime_field_overflow`";
    STRING_DATA_RIGHT_TRUNCATION = b"22001", "`string_data_right_truncation`";
    INVALID_PARAMETER_VALUE = b"22023", "`invalid_parameter_value`";
    INVALID_ROW_COUNT_IN_LIMIT = b"2201W", "`invalid_row_count_in_limit_clause`";
    INVALID_ROW_COUNT_IN_OFFSET = b"2201X", "`invalid_row_count_in_result_offset_clause`";
    INVALID_ESCAPE_SEQUENCE = b"22025", "`invalid_escape_sequence`";
    CARDINALITY_VIOLATION = b"21000", "`cardinality_violation`";
    NOT_NULL_VIOLATION = b"23502", "`not_null_violation`";
    FEATURE_NOT_SUPPORTED = b"0A000", "`feature_not_supported`";
    STATEMENT_TOO_COMPLEX = b"54001", "`statement_too_complex`";
    OUT_OF_MEMORY = b"53200", "`out_of_memory`";
    PROGRAM_LIMIT_EXCEEDED = b"54000", "`program_limit_exceeded`";
    TOO_MANY_COLUMNS = b"54011", "`too_many_columns`";
    INTERNAL_ERROR = b"XX000", "`internal_error`";
}

impl SqlState {
    /// The code as text.
    pub fn as_str(&self) -> &str {
        // Every constant above is ASCII; a code built from other bytes reads as `XX000`.
        std::str::from_utf8(&self.0).unwrap_or("XX000")
    }
}

impl fmt::Debug for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error raised while parsing, binding or planning a statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlError {
    /// The SQLSTATE.
    pub code: SqlState,
    /// Postgres's primary message, word for word where the oracle checks it.
    pub message: String,
    /// The 1-based character offset into the statement Postgres would report, if any.
    pub position: Option<u32>,
    /// Postgres's detail line, if any.
    pub detail: Option<String>,
    /// Postgres's hint line, if any.
    pub hint: Option<String>,
    /// Postgres's context line, if any.
    pub context: Option<String>,
}

impl SqlError {
    /// An error with no position.
    pub fn new(code: SqlState, message: impl Into<String>) -> Self {
        SqlError {
            code,
            message: message.into(),
            position: None,
            detail: None,
            hint: None,
            context: None,
        }
    }

    /// An error at a 0-based byte offset into `sql` (a parse-tree `location`), reported as
    /// Postgres does: a 1-based character position. A negative location means none.
    pub fn at(code: SqlState, message: impl Into<String>, sql: &str, location: i32) -> Self {
        let mut e = SqlError::new(code, message);
        e.position = char_position(sql, location);
        e
    }

    /// Postgres's `54001` for a statement nested past what the stack allows.
    pub fn stack_depth() -> Self {
        SqlError::new(
            SqlState::STATEMENT_TOO_COMPLEX,
            "stack depth limit exceeded",
        )
        .with_hint(pscale_exec::error::STACK_HINT)
    }

    /// Adds Postgres's hint line.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Adds a detail line.
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// `XX000`: a broken invariant of the planner itself, never a user's error.
    pub fn internal(what: &str) -> Self {
        SqlError::new(SqlState::INTERNAL_ERROR, format!("internal error: {what}"))
    }

    /// `0A000` naming a feature outside the supported subset.
    pub fn unsupported(feature: &str) -> Self {
        SqlError::new(
            SqlState::FEATURE_NOT_SUPPORTED,
            format!("{feature} is not supported"),
        )
    }
}

impl fmt::Display for SqlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SqlError {}

/// Postgres's position: characters, not bytes, counted from 1.
pub(crate) fn char_position(sql: &str, location: i32) -> Option<u32> {
    let byte = usize::try_from(location).ok()?;
    let prefix = sql.get(..byte.min(sql.len()))?;
    u32::try_from(prefix.chars().count() + 1).ok()
}

/// A result whose error is a [`SqlError`].
pub type SqlResult<T> = Result<T, SqlError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_characters_from_one() {
        assert_eq!(char_position("select x", 7), Some(8));
        assert_eq!(char_position("select 'é', x", 13), Some(13));
        assert_eq!(char_position("select x", -1), None);
        assert_eq!(char_position("select x", 99), Some(9));
    }

    #[test]
    fn states_print_as_codes() {
        assert_eq!(SqlState::UNDEFINED_COLUMN.to_string(), "42703");
        assert_eq!(format!("{:?}", SqlState::SYNTAX_ERROR), "42601");
        assert_eq!(SqlState([0xff; 5]).as_str(), "XX000");
        let e = SqlError::unsupported("WINDOW")
            .with_hint("h")
            .with_detail("d");
        assert_eq!(e.to_string(), "0A000: WINDOW is not supported");
        assert_eq!(
            (e.hint.as_deref(), e.detail.as_deref()),
            (Some("h"), Some("d"))
        );
    }
}
