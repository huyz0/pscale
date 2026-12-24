//! Executor errors, each with the SQLSTATE Postgres raises for it.

use std::borrow::Cow;
use std::fmt;

/// A Postgres SQLSTATE the executor raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SqlState {
    /// `0A000`: a feature this executor does not run yet.
    FeatureNotSupported,
    /// `21000`: a scalar subquery returned more than one row.
    CardinalityViolation,
    /// `22003`: a value out of its type's range (integer overflow).
    NumericValueOutOfRange,
    /// `22012`: division or modulo by zero.
    DivisionByZero,
    /// `22P02`: text that does not parse as the target type.
    InvalidTextRepresentation,
    /// `22007`: text that does not parse as a date or time.
    InvalidDatetimeFormat,
    /// `22011`: a negative substring length.
    SubstringError,
    /// `2201F`: the square root of a negative number.
    InvalidArgumentForPowerFunction,
    /// `2201B`: a pattern that is no regular expression.
    InvalidRegularExpression,
    /// `2200C`: a pattern of `SIMILAR TO` in more than three parts.
    InvalidUseOfEscapeCharacter,
    /// `2201E`
    InvalidArgumentForLog,
    /// `2201G`
    InvalidArgumentForWidthBucket,
    /// `22000`
    DataException,
    /// `2202E`
    ArraySubscriptError,
    /// `22004`
    NullValueNotAllowed,
    /// `22030`: a key twice in an object that may have it once.
    DuplicateJsonKey,
    /// `22031`: no time that SQL/JSON reads
    InvalidArgumentForSqlJsonDatetimeFunction,
    /// `22033`
    InvalidSqlJsonSubscript,
    /// `22036`: a method on a value it is not for
    NonNumericSqlJsonItem,
    /// `22038`: not one value where one is asked for
    SingletonSqlJsonItemRequired,
    /// `22039`
    SqlJsonArrayNotFound,
    /// `2203A`
    SqlJsonMemberNotFound,
    /// `2203B`
    SqlJsonNumberNotFound,
    /// `2203C`
    SqlJsonObjectNotFound,
    /// `42704`: a variable that a path has and nobody gave
    UndefinedObject,
    /// `22025`: a `LIKE` pattern ending in its escape character.
    InvalidEscapeSequence,
    /// `22026`: a `bit` of another length than its type's, or than the one it is combined with.
    StringDataLengthMismatch,
    /// `22001`: a string longer than its `varchar(n)` or `char(n)`.
    StringDataRightTruncation,
    /// `22008`: a date or timestamp, or one of its fields, out of range.
    DatetimeFieldOverflow,
    /// `22009`: a numeric time zone offset past 15 hours.
    InvalidTimeZoneDisplacementValue,
    /// `22015`.
    IntervalFieldOverflow,
    /// `XX000`: a value no parser makes, given to an internal function.
    InternalError,
    /// `22023`: a time zone name that is not known.
    InvalidParameterValue,
    /// `22013`: a negative distance in a window's frame.
    InvalidPrecedingOrFollowingSize,
    /// `22014`: `ntile` of no buckets.
    InvalidArgumentForNtile,
    /// `22016`: `nth_value` of no row's number.
    InvalidArgumentForNthValue,
    /// `2201W`: a negative `LIMIT`.
    InvalidRowCountInLimitClause,
    /// `2201X`: a negative `OFFSET`.
    InvalidRowCountInResultOffsetClause,
    /// `42601`: a subquery used as an expression has more than one column.
    SyntaxError,
    /// `42804`: an expression whose type does not fit where it is used.
    DatatypeMismatch,
    /// `42883`: no operator or function for these argument types.
    UndefinedFunction,
    /// `42703`: a column reference past the input's columns.
    UndefinedColumn,
    /// `42P01`: a table that does not exist.
    UndefinedTable,
    /// `42P02`: a `$n` parameter that was not supplied.
    UndefinedParameter,
    /// `53200`: the query's memory budget is spent.
    OutOfMemory,
    /// `54000`: a key longer than the store takes.
    ProgramLimitExceeded,
    /// `54001`: nested past what the stack allows.
    StatementTooComplex,
    /// `22021`: bytes that are not text in their encoding.
    CharacterNotInRepertoire,
    /// `22P05`: a character that text cannot hold.
    UntranslatableCharacter,
    /// `57014`: the user cancelled the query, or `statement_timeout` passed.
    QueryCanceled,
    /// `57P01`: the server ends the session.
    AdminShutdown,
    /// `XX001`: stored bytes that do not decode.
    DataCorrupted,
    /// An error of the [`TableSource`](crate::ops::TableSource), with a code of its own.
    Source(&'static str),
}

impl SqlState {
    /// The five-character code.
    pub fn code(self) -> &'static str {
        match self {
            SqlState::FeatureNotSupported => "0A000",
            SqlState::CardinalityViolation => "21000",
            SqlState::NumericValueOutOfRange => "22003",
            SqlState::DivisionByZero => "22012",
            SqlState::InvalidTextRepresentation => "22P02",
            SqlState::InvalidDatetimeFormat => "22007",
            SqlState::SubstringError => "22011",
            SqlState::InvalidArgumentForPowerFunction => "2201F",
            SqlState::InvalidRegularExpression => "2201B",
            SqlState::InvalidUseOfEscapeCharacter => "2200C",
            SqlState::InvalidArgumentForLog => "2201E",
            SqlState::InvalidArgumentForWidthBucket => "2201G",
            SqlState::DataException => "22000",
            SqlState::ArraySubscriptError => "2202E",
            SqlState::NullValueNotAllowed => "22004",
            SqlState::DuplicateJsonKey => "22030",
            SqlState::InvalidArgumentForSqlJsonDatetimeFunction => "22031",
            SqlState::InvalidSqlJsonSubscript => "22033",
            SqlState::NonNumericSqlJsonItem => "22036",
            SqlState::SingletonSqlJsonItemRequired => "22038",
            SqlState::SqlJsonArrayNotFound => "22039",
            SqlState::SqlJsonMemberNotFound => "2203A",
            SqlState::SqlJsonNumberNotFound => "2203B",
            SqlState::SqlJsonObjectNotFound => "2203C",
            SqlState::UndefinedObject => "42704",
            SqlState::InvalidEscapeSequence => "22025",
            SqlState::StringDataLengthMismatch => "22026",
            SqlState::StringDataRightTruncation => "22001",
            SqlState::DatetimeFieldOverflow => "22008",
            SqlState::InvalidTimeZoneDisplacementValue => "22009",
            SqlState::IntervalFieldOverflow => "22015",
            SqlState::InternalError => "XX000",
            SqlState::InvalidParameterValue => "22023",
            SqlState::InvalidPrecedingOrFollowingSize => "22013",
            SqlState::InvalidArgumentForNtile => "22014",
            SqlState::InvalidArgumentForNthValue => "22016",
            SqlState::InvalidRowCountInLimitClause => "2201W",
            SqlState::InvalidRowCountInResultOffsetClause => "2201X",
            SqlState::SyntaxError => "42601",
            SqlState::DatatypeMismatch => "42804",
            SqlState::UndefinedFunction => "42883",
            SqlState::UndefinedColumn => "42703",
            SqlState::UndefinedTable => "42P01",
            SqlState::UndefinedParameter => "42P02",
            SqlState::OutOfMemory => "53200",
            SqlState::ProgramLimitExceeded => "54000",
            SqlState::StatementTooComplex => "54001",
            SqlState::CharacterNotInRepertoire => "22021",
            SqlState::UntranslatableCharacter => "22P05",
            SqlState::QueryCanceled => "57014",
            SqlState::AdminShutdown => "57P01",
            SqlState::DataCorrupted => "XX001",
            SqlState::Source(code) => code,
        }
    }
}

/// An error with its SQLSTATE and Postgres's message text where there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecError {
    /// The SQLSTATE.
    pub state: SqlState,
    /// The primary message.
    pub message: String,
    /// Postgres's detail line, if any.
    pub detail: Option<Box<str>>,
    /// Postgres's hint line, if any.
    pub hint: Option<Cow<'static, str>>,
    /// Postgres's context line, if any.
    pub context: Option<Box<str>>,
}

/// The hint of `54001`.
pub const STACK_HINT: &str = "Increase the configuration parameter \"max_stack_depth\" (currently 2048kB), after ensuring the platform's stack depth limit is adequate.";

impl ExecError {
    /// An error.
    pub fn new(state: SqlState, message: impl Into<String>) -> ExecError {
        ExecError {
            state,
            message: message.into(),
            detail: None,
            hint: None,
            context: None,
        }
    }

    /// Adds Postgres's detail line.
    pub fn with_detail(mut self, detail: impl Into<Box<str>>) -> ExecError {
        self.detail = Some(detail.into());
        self
    }

    /// Adds Postgres's hint line.
    pub fn with_hint(mut self, hint: impl Into<Cow<'static, str>>) -> ExecError {
        self.hint = Some(hint.into());
        self
    }

    /// Adds Postgres's context line.
    pub fn with_context(mut self, context: impl Into<Box<str>>) -> ExecError {
        self.context = Some(context.into());
        self
    }

    /// `0A000` naming what is not supported.
    pub fn unsupported(what: impl fmt::Display) -> ExecError {
        ExecError::new(
            SqlState::FeatureNotSupported,
            format!("{what} is not supported yet"),
        )
    }
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.state.code(), self.message)
    }
}

impl std::error::Error for ExecError {}

/// The executor's result.
pub type Result<T, E = ExecError> = std::result::Result<T, E>;
