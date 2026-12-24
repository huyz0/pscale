//! What the parser does in each state: `actionTPS_*` of Postgres's `wparser_def.c`, item by item.
//! One test is left out: Postgres has marks of several scripts, which are no letters, go on with a word. Under
//! the collation `C` every character past ASCII is a letter, and that is asked before.

use super::Kind;

/// What is asked of a character. The first item whose answer is yes counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Test {
    /// There is none: the text ends.
    End,
    Is(u8),
    /// An ASCII letter.
    Letter,
    /// A letter: also any character past ASCII, for all of these.
    Alpha,
    Digit,
    Alnum,
    NotAlnum,
    Hex,
    Space,
    UrlChar,
    /// Inside of `<script>` or `<style>`.
    Ignore,
    /// Only a host was asked for.
    StopHost,
    /// A host begins here, which is taken.
    Host,
    /// The path of a URL begins here, which is taken.
    UrlPath,
    Any,
}

/// What is done then.
pub(super) const NEXT: u8 = 0;
/// A token ends here.
pub(super) const BINGO: u8 = 1;
/// Goes back to where the last `PUSH` was, and on with the item after it.
pub(super) const POP: u8 = 2;
/// Tries what follows, to come back here if that fails.
pub(super) const PUSH: u8 = 4;
/// Stays at the character.
pub(super) const RERUN: u8 = 8;
/// What was tried is settled: the last `PUSH` is forgotten, or all.
pub(super) const CLEAR: u8 = 16;
pub(super) const MERGE: u8 = 32;
pub(super) const CLRALL: u8 = 64;

/// What some items do besides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Special {
    None,
    /// Looks whether a tag begins or ends what is to be ignored.
    Tags,
    /// Goes back to the begin of a URL: its host and path come next.
    Url,
    /// Goes back to the begin of a hyphenated word: its parts come next.
    Hyphen,
    /// Goes back to the begin of a version.
    Version,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Item {
    pub(super) test: Test,
    pub(super) does: u8,
    pub(super) then: State,
    pub(super) kind: Option<Kind>,
    pub(super) special: Special,
}

const fn on(test: Test, does: u8, then: State) -> Item {
    Item {
        test,
        does,
        then,
        kind: None,
        special: Special::None,
    }
}

/// With a token of `kind`.
const fn got(test: Test, does: u8, then: State, kind: Kind) -> Item {
    Item {
        kind: Some(kind),
        ..on(test, BINGO | does, then)
    }
}

const fn with(item: Item, special: Special) -> Item {
    Item { special, ..item }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[rustfmt::skip]
pub(super) enum State {
    Base, NumWord, AsciiWord, Word, UnsignedInt, SignedIntFirst, SignedInt, Space, UDecimalFirst, UDecimal,
    DecimalFirst, Decimal, VerVersion, SVerVersion, VersionFirst, Version, MantissaFirst, MantissaSign,
    Mantissa, XMLEntityFirst, XMLEntity, XMLEntityNumFirst, XMLEntityNum, XMLEntityHexNumFirst,
    XMLEntityHexNum, XMLEntityEnd, TagFirst, XMLBegin, TagCloseFirst, TagName, TagBeginEnd, Tag, TagEscapeK,
    TagEscapeKK, TagBackSleshed, TagEnd, CommentFirst, CommentLast, Comment, CloseCommentFirst,
    CloseCommentLast, CommentEnd, HostFirstDomain, HostDomainSecond, HostDomain, PortFirst, Port, HostFirstAN,
    Host, Email, FileFirst, FileTwiddle, PathFirst, PathFirstFirst, PathSecond, File, FileNext, URLPathFirst,
    URLPathStart, URLPath, FromUrl, ProtocolFirst, ProtocolSecond, ProtocolEnd, HyphenAsciiWordFirst,
    HyphenAsciiWord, HyphenWordFirst, HyphenWord, HyphenNumWordFirst, HyphenNumWord, HyphenDigitLookahead,
    ParseHyphen, ParseHyphenHyphen, HyphenWordPart, HyphenAsciiWordPart, HyphenNumWordPart, HyphenUnsignedInt,
    Same,
}

use Kind as K;
use State::*;
use Test::{
    Alnum, Alpha, Any, Digit, End, Hex, Ignore, Is, Letter, NotAlnum, Space as Blank, StopHost,
    UrlChar,
};

/// By [`State`].
#[rustfmt::skip]
pub(super) static ITEMS: [&[Item]; 77] = [
    // Base
    &[
        on(End, NEXT, Same), on(Is(b'<'), PUSH, TagFirst), on(Ignore, NEXT, Space),
        on(Letter, NEXT, AsciiWord), on(Alpha, NEXT, Word), on(Digit, NEXT, UnsignedInt),
        on(Is(b'-'), PUSH, SignedIntFirst), on(Is(b'+'), PUSH, SignedIntFirst),
        on(Is(b'&'), PUSH, XMLEntityFirst), on(Is(b'~'), PUSH, FileTwiddle), on(Is(b'/'), PUSH, FileFirst),
        on(Is(b'.'), PUSH, PathFirstFirst), on(Any, NEXT, Space),
    ],
    // NumWord
    &[
        got(End, NEXT, Base, K::NumWord), on(Alnum, NEXT, NumWord), on(Is(b'@'), PUSH, Email),
        on(Is(b'/'), PUSH, FileFirst), on(Is(b'.'), PUSH, FileNext), on(Is(b'-'), PUSH, HyphenNumWordFirst),
        got(Any, NEXT, Base, K::NumWord),
    ],
    // AsciiWord
    &[
        got(End, NEXT, Base, K::AsciiWord), on(Letter, NEXT, Same), on(Is(b'.'), PUSH, HostFirstDomain),
        on(Is(b'.'), PUSH, FileNext), on(Is(b'-'), PUSH, HostFirstAN),
        on(Is(b'-'), PUSH, HyphenAsciiWordFirst), on(Is(b'_'), PUSH, HostFirstAN), on(Is(b'@'), PUSH, Email),
        on(Is(b':'), PUSH, ProtocolFirst), on(Is(b'/'), PUSH, FileFirst), on(Digit, PUSH, Host),
        on(Digit, NEXT, NumWord), on(Alpha, NEXT, Word), got(Any, NEXT, Base, K::AsciiWord),
    ],
    // Word
    &[
        got(End, NEXT, Base, K::Word), on(Alpha, NEXT, Same), on(Digit, NEXT, NumWord),
        on(Is(b'-'), PUSH, HyphenWordFirst), got(Any, NEXT, Base, K::Word),
    ],
    // UnsignedInt
    &[
        got(End, NEXT, Base, K::Unsigned), on(Digit, NEXT, Same), on(Is(b'.'), PUSH, HostFirstDomain),
        on(Is(b'.'), PUSH, UDecimalFirst), on(Is(b'e'), PUSH, MantissaFirst),
        on(Is(b'E'), PUSH, MantissaFirst), on(Is(b'-'), PUSH, HostFirstAN), on(Is(b'_'), PUSH, HostFirstAN),
        on(Is(b'@'), PUSH, Email), on(Letter, PUSH, Host), on(Alpha, NEXT, NumWord),
        on(Is(b'/'), PUSH, FileFirst), got(Any, NEXT, Base, K::Unsigned),
    ],
    // SignedIntFirst
    &[
        on(End, POP, Same), on(Digit, CLEAR, SignedInt), on(Any, POP, Same),
    ],
    // SignedInt
    &[
        got(End, NEXT, Base, K::Signed), on(Digit, NEXT, Same), on(Is(b'.'), PUSH, DecimalFirst),
        on(Is(b'e'), PUSH, MantissaFirst), on(Is(b'E'), PUSH, MantissaFirst), got(Any, NEXT, Base, K::Signed),
    ],
    // Space
    &[
        got(End, NEXT, Base, K::Blank), got(Is(b'<'), NEXT, Base, K::Blank), on(Ignore, NEXT, Same),
        got(Is(b'-'), NEXT, Base, K::Blank), got(Is(b'+'), NEXT, Base, K::Blank),
        got(Is(b'&'), NEXT, Base, K::Blank), got(Is(b'/'), NEXT, Base, K::Blank), on(NotAlnum, NEXT, Space),
        got(Any, NEXT, Base, K::Blank),
    ],
    // UDecimalFirst
    &[
        on(End, POP, Same), on(Digit, CLEAR, UDecimal), on(Any, POP, Same),
    ],
    // UDecimal
    &[
        got(End, NEXT, Base, K::Decimal), on(Digit, NEXT, UDecimal), on(Is(b'.'), PUSH, VersionFirst),
        on(Is(b'e'), PUSH, MantissaFirst), on(Is(b'E'), PUSH, MantissaFirst), got(Any, NEXT, Base, K::Decimal),
    ],
    // DecimalFirst
    &[
        on(End, POP, Same), on(Digit, CLEAR, Decimal), on(Any, POP, Same),
    ],
    // Decimal
    &[
        got(End, NEXT, Base, K::Decimal), on(Digit, NEXT, Decimal), on(Is(b'.'), PUSH, VerVersion),
        on(Is(b'e'), PUSH, MantissaFirst), on(Is(b'E'), PUSH, MantissaFirst), got(Any, NEXT, Base, K::Decimal),
    ],
    // VerVersion
    &[
        on(End, POP, Same), with(on(Digit, RERUN, SVerVersion), Special::Version), on(Any, POP, Same),
    ],
    // SVerVersion
    &[
        on(End, POP, Same), got(Digit, CLRALL, UnsignedInt, K::Blank), on(Any, NEXT, Same),
    ],
    // VersionFirst
    &[
        on(End, POP, Same), on(Digit, CLEAR, Version), on(Any, POP, Same),
    ],
    // Version
    &[
        got(End, NEXT, Base, K::Version), on(Digit, NEXT, Version), on(Is(b'.'), PUSH, VersionFirst),
        got(Any, NEXT, Base, K::Version),
    ],
    // MantissaFirst
    &[
        on(End, POP, Same), on(Digit, CLEAR, Mantissa), on(Is(b'+'), NEXT, MantissaSign),
        on(Is(b'-'), NEXT, MantissaSign), on(Any, POP, Same),
    ],
    // MantissaSign
    &[
        on(End, POP, Same), on(Digit, CLEAR, Mantissa), on(Any, POP, Same),
    ],
    // Mantissa
    &[
        got(End, NEXT, Base, K::Scientific), on(Digit, NEXT, Mantissa), got(Any, NEXT, Base, K::Scientific),
    ],
    // XMLEntityFirst
    &[
        on(End, POP, Same), on(Is(b'#'), NEXT, XMLEntityNumFirst), on(Letter, NEXT, XMLEntity),
        on(Is(b':'), NEXT, XMLEntity), on(Is(b'_'), NEXT, XMLEntity), on(Any, POP, Same),
    ],
    // XMLEntity
    &[
        on(End, POP, Same), on(Alnum, NEXT, XMLEntity), on(Is(b':'), NEXT, XMLEntity),
        on(Is(b'_'), NEXT, XMLEntity), on(Is(b'.'), NEXT, XMLEntity), on(Is(b'-'), NEXT, XMLEntity),
        on(Is(b';'), NEXT, XMLEntityEnd), on(Any, POP, Same),
    ],
    // XMLEntityNumFirst
    &[
        on(End, POP, Same), on(Is(b'x'), NEXT, XMLEntityHexNumFirst), on(Is(b'X'), NEXT, XMLEntityHexNumFirst),
        on(Digit, NEXT, XMLEntityNum), on(Any, POP, Same),
    ],
    // XMLEntityNum
    &[
        on(End, POP, Same), on(Digit, NEXT, XMLEntityNum), on(Is(b';'), NEXT, XMLEntityEnd),
        on(Any, POP, Same),
    ],
    // XMLEntityHexNumFirst
    &[
        on(End, POP, Same), on(Hex, NEXT, XMLEntityHexNum), on(Any, POP, Same),
    ],
    // XMLEntityHexNum
    &[
        on(End, POP, Same), on(Hex, NEXT, XMLEntityHexNum), on(Is(b';'), NEXT, XMLEntityEnd),
        on(Any, POP, Same),
    ],
    // XMLEntityEnd
    &[
        got(Any, CLEAR, Base, K::Entity),
    ],
    // TagFirst
    &[
        on(End, POP, Same), on(Is(b'/'), PUSH, TagCloseFirst), on(Is(b'!'), PUSH, CommentFirst),
        on(Is(b'?'), PUSH, XMLBegin), on(Letter, PUSH, TagName), on(Is(b':'), PUSH, TagName),
        on(Is(b'_'), PUSH, TagName), on(Any, POP, Same),
    ],
    // XMLBegin
    &[
        on(End, POP, Same), on(Is(b'x'), NEXT, Tag), on(Any, POP, Same),
    ],
    // TagCloseFirst
    &[
        on(End, POP, Same), on(Letter, NEXT, TagName), on(Any, POP, Same),
    ],
    // TagName
    &[
        on(End, POP, Same), on(Is(b'/'), NEXT, TagBeginEnd), with(on(Is(b'>'), NEXT, TagEnd), Special::Tags),
        with(on(Blank, NEXT, Tag), Special::Tags), on(Alnum, NEXT, Same), on(Is(b':'), NEXT, Same),
        on(Is(b'_'), NEXT, Same), on(Is(b'.'), NEXT, Same), on(Is(b'-'), NEXT, Same), on(Any, POP, Same),
    ],
    // TagBeginEnd
    &[
        on(End, POP, Same), on(Is(b'>'), NEXT, TagEnd), on(Any, POP, Same),
    ],
    // Tag
    &[
        on(End, POP, Same), with(on(Is(b'>'), NEXT, TagEnd), Special::Tags), on(Is(b'\''), NEXT, TagEscapeK),
        on(Is(b'"'), NEXT, TagEscapeKK), on(Letter, NEXT, Same), on(Digit, NEXT, Same),
        on(Is(b'='), NEXT, Same), on(Is(b'-'), NEXT, Same), on(Is(b'_'), NEXT, Same), on(Is(b'#'), NEXT, Same),
        on(Is(b'/'), NEXT, Same), on(Is(b':'), NEXT, Same), on(Is(b'.'), NEXT, Same), on(Is(b'&'), NEXT, Same),
        on(Is(b'?'), NEXT, Same), on(Is(b'%'), NEXT, Same), on(Is(b'~'), NEXT, Same),
        with(on(Blank, NEXT, Same), Special::Tags), on(Any, POP, Same),
    ],
    // TagEscapeK
    &[
        on(End, POP, Same), on(Is(b'\\'), PUSH, TagBackSleshed), on(Is(b'\''), NEXT, Tag),
        on(Any, NEXT, TagEscapeK),
    ],
    // TagEscapeKK
    &[
        on(End, POP, Same), on(Is(b'\\'), PUSH, TagBackSleshed), on(Is(b'"'), NEXT, Tag),
        on(Any, NEXT, TagEscapeKK),
    ],
    // TagBackSleshed
    &[
        on(End, POP, Same), on(Any, MERGE, Same),
    ],
    // TagEnd
    &[
        got(Any, CLRALL, Base, K::Tag),
    ],
    // CommentFirst
    &[
        on(End, POP, Same), on(Is(b'-'), NEXT, CommentLast), on(Is(b'D'), NEXT, Tag), on(Is(b'd'), NEXT, Tag),
        on(Any, POP, Same),
    ],
    // CommentLast
    &[
        on(End, POP, Same), on(Is(b'-'), NEXT, Comment), on(Any, POP, Same),
    ],
    // Comment
    &[
        on(End, POP, Same), on(Is(b'-'), NEXT, CloseCommentFirst), on(Any, NEXT, Same),
    ],
    // CloseCommentFirst
    &[
        on(End, POP, Same), on(Is(b'-'), NEXT, CloseCommentLast), on(Any, NEXT, Comment),
    ],
    // CloseCommentLast
    &[
        on(End, POP, Same), on(Is(b'-'), NEXT, Same), on(Is(b'>'), NEXT, CommentEnd), on(Any, NEXT, Comment),
    ],
    // CommentEnd
    &[
        got(Any, CLRALL, Base, K::Tag),
    ],
    // HostFirstDomain
    &[
        on(End, POP, Same), on(Letter, NEXT, HostDomainSecond), on(Digit, NEXT, Host), on(Any, POP, Same),
    ],
    // HostDomainSecond
    &[
        on(End, POP, Same), on(Letter, NEXT, HostDomain), on(Digit, PUSH, Host),
        on(Is(b'-'), PUSH, HostFirstAN), on(Is(b'_'), PUSH, HostFirstAN), on(Is(b'.'), PUSH, HostFirstDomain),
        on(Is(b'@'), PUSH, Email), on(Any, POP, Same),
    ],
    // HostDomain
    &[
        got(End, CLRALL, Base, K::Host), on(Letter, NEXT, HostDomain), on(Digit, PUSH, Host),
        on(Is(b':'), PUSH, PortFirst), on(Is(b'-'), PUSH, HostFirstAN), on(Is(b'_'), PUSH, HostFirstAN),
        on(Is(b'.'), PUSH, HostFirstDomain), on(Is(b'@'), PUSH, Email), on(Digit, POP, Same),
        got(StopHost, CLRALL, URLPathStart, K::Host), on(Is(b'/'), PUSH, FromUrl),
        got(Any, CLRALL, Base, K::Host),
    ],
    // PortFirst
    &[
        on(End, POP, Same), on(Digit, NEXT, Port), on(Any, POP, Same),
    ],
    // Port
    &[
        got(End, CLRALL, Base, K::Host), on(Digit, NEXT, Port), got(StopHost, CLRALL, URLPathStart, K::Host),
        on(Is(b'/'), PUSH, FromUrl), got(Any, CLRALL, Base, K::Host),
    ],
    // HostFirstAN
    &[
        on(End, POP, Same), on(Digit, NEXT, Host), on(Letter, NEXT, Host), on(Any, POP, Same),
    ],
    // Host
    &[
        on(End, POP, Same), on(Digit, NEXT, Host), on(Letter, NEXT, Host), on(Is(b'@'), PUSH, Email),
        on(Is(b'.'), PUSH, HostFirstDomain), on(Is(b'-'), PUSH, HostFirstAN), on(Is(b'_'), PUSH, HostFirstAN),
        on(Any, POP, Same),
    ],
    // Email
    &[
        on(StopHost, POP, Same), got(Test::Host, CLRALL, Base, K::Email), on(Any, POP, Same),
    ],
    // FileFirst
    &[
        on(End, POP, Same), on(Letter, NEXT, File), on(Digit, NEXT, File), on(Is(b'.'), NEXT, PathFirst),
        on(Is(b'_'), NEXT, File), on(Is(b'~'), PUSH, FileTwiddle), on(Any, POP, Same),
    ],
    // FileTwiddle
    &[
        on(End, POP, Same), on(Letter, NEXT, File), on(Digit, NEXT, File), on(Is(b'_'), NEXT, File),
        on(Is(b'/'), NEXT, FileFirst), on(Any, POP, Same),
    ],
    // PathFirst
    &[
        on(End, POP, Same), on(Letter, NEXT, File), on(Digit, NEXT, File), on(Is(b'_'), NEXT, File),
        on(Is(b'.'), NEXT, PathSecond), on(Is(b'/'), NEXT, FileFirst), on(Any, POP, Same),
    ],
    // PathFirstFirst
    &[
        on(End, POP, Same), on(Is(b'.'), NEXT, PathSecond), on(Is(b'/'), NEXT, FileFirst), on(Any, POP, Same),
    ],
    // PathSecond
    &[
        got(End, CLEAR, Base, K::File), on(Is(b'/'), PUSH, FileFirst), got(Is(b'/'), CLEAR, Base, K::File),
        got(Blank, CLEAR, Base, K::File), on(Any, POP, Same),
    ],
    // File
    &[
        got(End, NEXT, Base, K::File), on(Letter, NEXT, File), on(Digit, NEXT, File),
        on(Is(b'.'), PUSH, FileNext), on(Is(b'_'), NEXT, File), on(Is(b'-'), NEXT, File),
        on(Is(b'/'), PUSH, FileFirst), got(Any, NEXT, Base, K::File),
    ],
    // FileNext
    &[
        on(End, POP, Same), on(Letter, CLEAR, File), on(Digit, CLEAR, File), on(Is(b'_'), CLEAR, File),
        on(Any, POP, Same),
    ],
    // URLPathFirst
    &[
        on(End, POP, Same), on(UrlChar, NEXT, URLPath), on(Any, POP, Same),
    ],
    // URLPathStart
    &[
        on(Any, NEXT, URLPath),
    ],
    // URLPath
    &[
        got(End, NEXT, Base, K::UrlPath), on(UrlChar, NEXT, URLPath), got(Any, NEXT, Base, K::UrlPath),
    ],
    // FromUrl
    &[
        on(End, POP, Same), with(got(Test::UrlPath, CLRALL, Base, K::Url), Special::Url), on(Any, POP, Same),
    ],
    // ProtocolFirst
    &[
        on(End, POP, Same), on(Is(b'/'), NEXT, ProtocolSecond), on(Any, POP, Same),
    ],
    // ProtocolSecond
    &[
        on(End, POP, Same), on(Is(b'/'), NEXT, ProtocolEnd), on(Any, POP, Same),
    ],
    // ProtocolEnd
    &[
        got(Any, CLRALL, Base, K::Protocol),
    ],
    // HyphenAsciiWordFirst
    &[
        on(End, POP, Same), on(Letter, NEXT, HyphenAsciiWord), on(Alpha, NEXT, HyphenWord),
        on(Digit, NEXT, HyphenDigitLookahead), on(Any, POP, Same),
    ],
    // HyphenAsciiWord
    &[
        with(got(End, CLRALL, ParseHyphen, K::AsciiHyphened), Special::Hyphen),
        on(Letter, NEXT, HyphenAsciiWord), on(Alpha, NEXT, HyphenWord), on(Digit, NEXT, HyphenNumWord),
        on(Is(b'-'), PUSH, HyphenAsciiWordFirst),
        with(got(Any, CLRALL, ParseHyphen, K::AsciiHyphened), Special::Hyphen),
    ],
    // HyphenWordFirst
    &[
        on(End, POP, Same), on(Alpha, NEXT, HyphenWord), on(Digit, NEXT, HyphenDigitLookahead),
        on(Any, POP, Same),
    ],
    // HyphenWord
    &[
        with(got(End, CLRALL, ParseHyphen, K::Hyphened), Special::Hyphen), on(Alpha, NEXT, HyphenWord),
        on(Digit, NEXT, HyphenNumWord), on(Is(b'-'), PUSH, HyphenWordFirst),
        with(got(Any, CLRALL, ParseHyphen, K::Hyphened), Special::Hyphen),
    ],
    // HyphenNumWordFirst
    &[
        on(End, POP, Same), on(Alpha, NEXT, HyphenNumWord), on(Digit, NEXT, HyphenDigitLookahead),
        on(Any, POP, Same),
    ],
    // HyphenNumWord
    &[
        with(got(End, CLRALL, ParseHyphen, K::NumHyphened), Special::Hyphen), on(Alnum, NEXT, HyphenNumWord),
        on(Is(b'-'), PUSH, HyphenNumWordFirst),
        with(got(Any, CLRALL, ParseHyphen, K::NumHyphened), Special::Hyphen),
    ],
    // HyphenDigitLookahead
    &[
        on(End, POP, Same), on(Digit, NEXT, HyphenDigitLookahead), on(Alpha, NEXT, HyphenNumWord),
        on(Any, POP, Same),
    ],
    // ParseHyphen
    &[
        on(End, RERUN, Base), on(Letter, NEXT, HyphenAsciiWordPart), on(Alpha, NEXT, HyphenWordPart),
        on(Digit, PUSH, HyphenUnsignedInt), on(Is(b'-'), PUSH, ParseHyphenHyphen), on(Any, RERUN, Base),
    ],
    // ParseHyphenHyphen
    &[
        on(End, POP, Same), got(Alnum, CLEAR, ParseHyphen, K::Blank), on(Any, POP, Same),
    ],
    // HyphenWordPart
    &[
        got(End, NEXT, Base, K::Part), on(Alpha, NEXT, HyphenWordPart), on(Digit, NEXT, HyphenNumWordPart),
        got(Any, NEXT, ParseHyphen, K::Part),
    ],
    // HyphenAsciiWordPart
    &[
        got(End, NEXT, Base, K::AsciiPart), on(Letter, NEXT, HyphenAsciiWordPart),
        on(Alpha, NEXT, HyphenWordPart), on(Digit, NEXT, HyphenNumWordPart),
        got(Any, NEXT, ParseHyphen, K::AsciiPart),
    ],
    // HyphenNumWordPart
    &[
        got(End, NEXT, Base, K::NumPart), on(Alnum, NEXT, HyphenNumWordPart),
        got(Any, NEXT, ParseHyphen, K::NumPart),
    ],
    // HyphenUnsignedInt
    &[
        on(End, POP, Same), on(Digit, NEXT, Same), on(Alpha, CLEAR, HyphenNumWordPart), on(Any, POP, Same),
    ],
];
