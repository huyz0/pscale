//! `jsonpath_out`: a path as Postgres writes it.

use super::{Id, Node, Op, Path, symbol};
use crate::error::Result;
use crate::expr::BinaryOp;
use crate::func::kernel::Out;
use crate::scalar::json::print_string;
use crate::types::jsonb::number::Number;

/// How tightly it binds (`operationPriority`).
pub(super) fn priority(op: Op) -> u8 {
    match op {
        Op::Or(..) => 0,
        Op::And(..) => 1,
        Op::Compare(..) | Op::StartsWith(..) => 2,
        Op::Arith(BinaryOp::Add | BinaryOp::Sub, ..) => 3,
        Op::Arith(..) => 4,
        Op::Plus(_) | Op::Minus(_) => 5,
        _ => 6,
    }
}

/// Appends a path.
pub(super) fn print(path: &Path, out: &mut Out<'_>) -> Result<()> {
    if !path.lax {
        out.put(b"strict ")?;
    }
    chain(path, path.first, true, out)
}

/// Appends a part and the accessors behind it.
fn chain(path: &Path, first: Id, brackets: bool, out: &mut Out<'_>) -> Result<()> {
    let node = path.node(first);
    part(path, node, false, brackets, out)?;
    let mut next = node.next;
    while let Some(id) = next {
        let node = path.node(id);
        part(path, node, true, true, out)?;
        next = node.next;
    }
    Ok(())
}

/// Appends a level of `**`.
fn level(n: u32, out: &mut Out<'_>) -> Result<()> {
    match n {
        Op::DEEPEST => out.put(b"last"),
        n => out.put(n.to_string().as_bytes()),
    }
}

fn part(path: &Path, node: Node, key: bool, brackets: bool, out: &mut Out<'_>) -> Result<()> {
    let op = node.op;
    // One that binds no tighter than what is around it is in parentheses.
    let operand = |id: Id, out: &mut Out<'_>| {
        chain(path, id, priority(path.node(id).op) <= priority(op), out)
    };
    let inside = |id: Id, out: &mut Out<'_>| chain(path, id, false, out);
    let open = |out: &mut Out<'_>| if brackets { out.byte(b'(') } else { Ok(()) };
    let close = |out: &mut Out<'_>| if brackets { out.byte(b')') } else { Ok(()) };
    let infix = |a, sign: &str, b, out: &mut Out<'_>| {
        open(out)?;
        operand(a, out)?;
        out.put(b" ")?;
        out.put(sign.as_bytes())?;
        out.put(b" ")?;
        operand(b, out)?;
        close(out)
    };
    if key && matches!(op, Op::AnyKey | Op::Any(..) | Op::Key(_)) {
        out.byte(b'.')?;
    }
    match op {
        Op::Null => out.put(b"null"),
        Op::Bool(true) => out.put(b"true"),
        Op::Bool(false) => out.put(b"false"),
        Op::String(s) | Op::Key(s) => print_string(path.bytes(s), out),
        Op::Number(tag, s) => {
            let n = Number::unpack(tag, path.bytes(s));
            let around = node.next.is_some();
            if around {
                out.byte(b'(')?;
            }
            n.print(out.spare(n.printed())?);
            if around {
                out.byte(b')')?;
            }
            Ok(())
        }
        Op::Variable(s) => {
            out.byte(b'$')?;
            print_string(path.bytes(s), out)
        }
        Op::Root => out.byte(b'$'),
        Op::Current => out.byte(b'@'),
        Op::Last => out.put(b"last"),
        Op::And(a, b) => infix(a, "&&", b, out),
        Op::Or(a, b) => infix(a, "||", b, out),
        Op::Compare(op, a, b) | Op::Arith(op, a, b) => infix(a, symbol(op), b, out),
        Op::StartsWith(a, b) => infix(a, "starts with", b, out),
        Op::Not(a) => {
            out.put(b"!(")?;
            inside(a, out)?;
            out.byte(b')')
        }
        Op::IsUnknown(a) => {
            out.byte(b'(')?;
            inside(a, out)?;
            out.put(b") is unknown")
        }
        Op::Exists(a) => {
            out.put(b"exists (")?;
            inside(a, out)?;
            out.byte(b')')
        }
        Op::Filter(a) => {
            out.put(b"?(")?;
            inside(a, out)?;
            out.byte(b')')
        }
        Op::LikeRegex(a, pattern, flags) => {
            open(out)?;
            operand(a, out)?;
            out.put(b" like_regex ")?;
            print_string(path.bytes(pattern), out)?;
            if flags != 0 {
                out.put(b" flag \"")?;
                for (i, letter) in super::REGEX_FLAGS.iter().enumerate() {
                    if flags & 1 << i != 0 {
                        out.byte(*letter)?;
                    }
                }
                out.byte(b'"')?;
            }
            close(out)
        }
        Op::Plus(a) | Op::Minus(a) => {
            open(out)?;
            out.byte(if matches!(op, Op::Plus(_)) {
                b'+'
            } else {
                b'-'
            })?;
            operand(a, out)?;
            close(out)
        }
        Op::AnyArray => out.put(b"[*]"),
        Op::AnyKey => out.byte(b'*'),
        Op::Any(from, to) => {
            out.put(b"**")?;
            if (from, to) == (0, Op::DEEPEST) {
                return Ok(());
            }
            out.byte(b'{')?;
            level(from, out)?;
            if from != to {
                out.put(b" to ")?;
                level(to, out)?;
            }
            out.byte(b'}')
        }
        Op::Index(from, to) => {
            out.byte(b'[')?;
            for (i, (from, to)) in path.ranges(from, to).iter().enumerate() {
                if i > 0 {
                    out.byte(b',')?;
                }
                inside(*from, out)?;
                if let Some(to) = to {
                    out.put(b" to ")?;
                    inside(*to, out)?;
                }
            }
            out.byte(b']')
        }
        Op::Method(m) => call(m.name(), &[], path, out),
        Op::Decimal(p, s) => call("decimal", &[p, s], path, out),
        Op::Time(m, arg) => call(m.name(), &[arg], path, out),
    }
}

fn call(name: &str, args: &[Option<Id>], path: &Path, out: &mut Out<'_>) -> Result<()> {
    out.byte(b'.')?;
    out.put(name.as_bytes())?;
    out.byte(b'(')?;
    for (i, arg) in args.iter().flatten().enumerate() {
        if i > 0 {
            out.byte(b',')?;
        }
        chain(path, *arg, false, out)?;
    }
    out.byte(b')')
}
