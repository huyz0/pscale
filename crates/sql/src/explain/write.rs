//! A plan's nodes in the four formats of `EXPLAIN`.

use std::fmt::Write;

use pscale_exec::func::quote_ident;

use super::expr::Out;
use super::node::{Node, Value};
use super::{Format, Options, Ran};

/// A value in a document.
enum Item {
    Text(String),
    /// A number or a boolean.
    Bare(String),
    List(Vec<String>),
    Group(Group),
    Groups(Vec<Group>),
}

/// Named values, in order.
type Group = Vec<(String, Item)>;

fn milliseconds(ns: u64) -> String {
    format!("{:.3}", ns as f64 / 1e6)
}

/// The times and the rows of one loop of `n`: until its first rows, until its end.
fn each_loop(n: &Node) -> (String, String, u64) {
    let loops = n.seen.loops.max(1);
    (
        milliseconds(n.seen.first / loops),
        milliseconds(n.seen.total / loops),
        (n.seen.rows + loops / 2) / loops,
    )
}

/// The rows of `QUERY PLAN`.
pub(super) fn write(root: &Node, options: &Options, ran: &Ran<'_>) -> Vec<String> {
    if options.format == Format::Text {
        return text(root, options, ran);
    }
    let mut all = vec![(
        "Plan".to_string(),
        Item::Group(group(root, options, None, None)),
    )];
    if options.settings && !ran.settings.is_empty() {
        let of = |(k, v): &(String, String)| (k.clone(), Item::Text(v.clone()));
        let settings = ran.settings.iter().map(of).collect();
        all.push(("Settings".into(), Item::Group(settings)));
    }
    let time = |name: &str, ns| (name.to_string(), Item::Bare(milliseconds(ns)));
    if options.summary {
        all.push(time("Planning Time", ran.planning));
    }
    if options.analyze {
        all.push(("Triggers".into(), Item::Groups(Vec::new())));
        if options.summary {
            all.push(time("Execution Time", ran.running));
        }
    }
    let mut out = String::new();
    match options.format {
        Format::Xml => {
            out.push_str("<explain xmlns=\"http://www.postgresql.org/2009/explain\">\n  <Query>\n");
            xml(&all, 2, &mut out);
            out.push_str("  </Query>\n</explain>");
        }
        Format::Yaml => {
            out.push_str("- ");
            yaml(&all, 1, &mut out);
        }
        _ => {
            out.push_str("[\n  ");
            json(&all, 1, &mut out);
            out.push_str("\n]");
        }
    }
    vec![out]
}

/// `escape_json`.
fn escaped(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn line(indent: usize, out: &mut String) {
    out.push('\n');
    out.extend(std::iter::repeat_n("  ", indent));
}

fn json(g: &Group, indent: usize, out: &mut String) {
    out.push('{');
    for (i, (name, item)) in g.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        line(indent + 1, out);
        escaped(name, out);
        out.push_str(": ");
        match item {
            Item::Text(s) => escaped(s, out),
            Item::Bare(s) => out.push_str(s),
            Item::List(all) => {
                out.push('[');
                for (i, s) in all.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    escaped(s, out);
                }
                out.push(']');
            }
            Item::Group(g) => json(g, indent + 1, out),
            Item::Groups(all) => {
                out.push('[');
                for (i, g) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    line(indent + 2, out);
                    json(g, indent + 2, out);
                }
                line(indent + 1, out);
                out.push(']');
            }
        }
    }
    line(indent, out);
    out.push('}');
}

/// `g`, whose first line begins where `out` ends.
fn yaml(g: &Group, indent: usize, out: &mut String) {
    for (i, (name, item)) in g.iter().enumerate() {
        if i > 0 {
            line(indent, out);
        }
        let _ = write!(out, "{name}: ");
        match item {
            Item::Text(s) => escaped(s, out),
            Item::Bare(s) => out.push_str(s),
            Item::List(all) => {
                for s in all {
                    line(indent + 1, out);
                    out.push_str("- ");
                    escaped(s, out);
                }
            }
            Item::Group(g) => {
                line(indent + 1, out);
                yaml(g, indent + 1, out);
            }
            Item::Groups(all) => {
                for g in all {
                    line(indent + 1, out);
                    out.push_str("- ");
                    yaml(g, indent + 2, out);
                }
            }
        }
    }
}

/// `ExplainXMLTag`.
fn tag(name: &str) -> String {
    let one = |c: char| match c {
        c if c.is_ascii_alphanumeric() || "-_.".contains(c) => c,
        _ => '-',
    };
    name.chars().map(one).collect()
}

/// `escape_xml`.
fn plain(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\r', "&#x0d;")
}

fn xml(g: &Group, indent: usize, out: &mut String) {
    let space = "  ".repeat(indent);
    for (name, item) in g {
        let tag = tag(name);
        let one = match item {
            Item::Text(s) => Some(plain(s)),
            Item::Bare(s) => Some(s.clone()),
            _ => None,
        };
        if let Some(s) = one {
            let _ = writeln!(out, "{space}<{tag}>{s}</{tag}>");
            continue;
        }
        let _ = writeln!(out, "{space}<{tag}>");
        match item {
            Item::List(all) => {
                for s in all {
                    let _ = writeln!(out, "{space}  <Item>{}</Item>", plain(s));
                }
            }
            Item::Group(g) => xml(g, indent + 1, out),
            Item::Groups(all) => {
                // Of plans alone.
                for g in all {
                    let _ = writeln!(out, "{space}  <Plan>");
                    xml(g, indent + 2, out);
                    let _ = writeln!(out, "{space}  </Plan>");
                }
            }
            Item::Text(_) | Item::Bare(_) => {}
        }
        let _ = writeln!(out, "{space}</{tag}>");
    }
}

/// A node as a group of a document: `relation` is what it is to the node above, and `name` that of
/// the subquery it plans.
fn group(n: &Node, options: &Options, relation: Option<&str>, name: Option<String>) -> Group {
    let mut g = Group::new();
    let mut put = |name: &str, item| g.push((name.to_string(), item));
    let text = |s: &str| Item::Text(s.to_string());
    put("Node Type", text(n.kind));
    for (k, v) in &n.of {
        put(k, text(v));
    }
    if let Some(r) = relation {
        put("Parent Relationship", text(r));
    }
    if let Some(name) = name {
        put("Subplan Name", Item::Text(name));
    }
    put("Parallel Aware", Item::Bare("false".into()));
    put("Async Capable", Item::Bare("false".into()));
    if let Some(join) = n.join {
        put("Join Type", text(join));
    }
    if let Some((index, backward)) = &n.index {
        let way = if *backward { "Backward" } else { "Forward" };
        put("Scan Direction", text(way));
        put("Index Name", text(&index.join(", ")));
    }
    if let Some(t) = &n.target {
        if !t.name.is_empty() {
            put(t.key, text(&t.name));
        }
        if let Some(schema) = t.schema.as_ref().filter(|_| options.verbose) {
            put("Schema", text(schema));
        }
        put("Alias", text(&t.alias));
    }
    if n.kind == "Append" {
        put("Subplans Removed", Item::Bare("0".into()));
    }
    if options.costs {
        put("Startup Cost", Item::Bare(format!("{:.2}", n.cost.startup)));
        put("Total Cost", Item::Bare(format!("{:.2}", n.cost.total)));
        put("Plan Rows", Item::Bare(format!("{:.0}", n.cost.rows)));
        put("Plan Width", Item::Bare(format!("{:.0}", n.cost.width)));
    }
    if options.analyze {
        let (first, total, rows) = each_loop(n);
        if options.timing {
            put("Actual Startup Time", Item::Bare(first));
            put("Actual Total Time", Item::Bare(total));
        }
        put("Actual Rows", Item::Bare(rows.to_string()));
        put("Actual Loops", Item::Bare(n.seen.loops.to_string()));
    }
    if let Some(all) = output(n, options) {
        put("Output", Item::List(all));
    }
    if n.join.is_some() {
        put("Inner Unique", Item::Bare("false".into()));
    }
    for (k, v) in &n.props {
        let item = match v {
            Value::One(s) => Item::Text(s.clone()),
            Value::Many(all) => Item::List(all.clone()),
            Value::Count(c) => Item::Bare(for_each(*c, n)),
            Value::Is(b) => Item::Bare(b.to_string()),
        };
        put(k, item);
    }
    let first = n.before.iter().map(|(name, n)| {
        // `ExplainSubPlans`: a `WITH` query is one too.
        group(n, options, Some("InitPlan"), Some(name.clone()))
    });
    let side = |i| match (n.kind, i) {
        ("Append", _) => "Member",
        (_, 0) => "Outer",
        _ => "Inner",
    };
    let inputs = (n.inputs.iter().enumerate()).map(|(i, n)| group(n, options, Some(side(i)), None));
    let last = n.after.iter();
    let last = last.map(|(name, n)| group(n, options, Some("SubPlan"), Some(name.clone())));
    let plans: Vec<Group> = first.chain(inputs).chain(last).collect();
    if !plans.is_empty() {
        put("Plans", Item::Groups(plans));
    }
    g
}

/// `count` for each loop of `n`.
fn for_each(count: u64, n: &Node) -> String {
    let mean = count as f64 / n.seen.loops.max(1) as f64;
    format!("{mean:.0}")
}

fn output(n: &Node, options: &Options) -> Option<Vec<String>> {
    // Those of these are their inputs'.
    let made = !matches!(n.kind, "Append" | "Recursive Union");
    let written = n.kind == "ModifyTable";
    let shown = options.verbose && !n.out.is_empty() && made;
    // What a node below has computed stands in parentheses.
    let below = |o: &Out| {
        let mut all = n.inputs.iter().flat_map(|i| &i.out);
        !o.is_column && !written && all.any(|i| i.full == o.full)
    };
    let one = |o: &Out| match below(o) {
        true => format!("({})", o.full),
        false => o.full.clone(),
    };
    shown.then(|| n.out.iter().map(one).collect())
}

fn text(root: &Node, options: &Options, ran: &Ran<'_>) -> Vec<String> {
    let mut lines = Vec::new();
    node(root, options, 0, &mut lines);
    if options.settings && !ran.settings.is_empty() {
        let of = |(k, v): &(String, String)| format!("{k} = '{v}'");
        let all: Vec<String> = ran.settings.iter().map(of).collect();
        lines.push(format!("Settings: {}", all.join(", ")));
    }
    if options.summary {
        lines.push(format!("Planning Time: {} ms", milliseconds(ran.planning)));
        if options.analyze {
            lines.push(format!("Execution Time: {} ms", milliseconds(ran.running)));
        }
    }
    lines
}

/// The first line of a node.
fn head(n: &Node, options: &Options) -> String {
    let mut s = n.title.to_string();
    if let Some(join) = n.join.filter(|j| *j != "Inner") {
        s = format!("{} {join} Join", n.title.trim_end_matches(" Join"));
    }
    if let Some((index, backward)) = &n.index {
        let way = if *backward { " Backward" } else { "" };
        let names: Vec<String> = index.iter().map(|i| quote_ident(i)).collect();
        let _ = write!(s, "{way} using {}", names.join(", "));
    }
    if let Some(t) = &n.target {
        s.push_str(" on");
        if !t.name.is_empty() {
            s.push(' ');
            if let Some(schema) = t.schema.as_ref().filter(|_| options.verbose) {
                let _ = write!(s, "{}.", quote_ident(schema));
            }
            s.push_str(&quote_ident(&t.name));
        }
        if t.alias != t.name {
            let _ = write!(s, " {}", quote_ident(&t.alias));
        }
    }
    if options.costs {
        let c = &n.cost;
        let _ = write!(
            s,
            "  (cost={:.2}..{:.2} rows={:.0} width={:.0})",
            c.startup, c.total, c.rows, c.width
        );
    }
    if options.analyze {
        let (first, total, rows) = each_loop(n);
        let loops = n.seen.loops;
        let _ = match (loops, options.timing) {
            (0, _) => write!(s, " (never executed)"),
            (_, true) => write!(
                s,
                " (actual time={first}..{total} rows={rows} loops={loops})"
            ),
            (_, false) => write!(s, " (actual rows={rows} loops={loops})"),
        };
    }
    s
}

/// A node and those below it. `indent` counts pairs of spaces.
fn node(n: &Node, options: &Options, indent: usize, lines: &mut Vec<String>) {
    let space = |indent: usize| "  ".repeat(indent);
    let below = match indent {
        0 => 1,
        i => i + 3,
    };
    let arrow = if indent > 0 { "->  " } else { "" };
    lines.push(format!("{}{arrow}{}", space(indent), head(n, options)));
    if let Some(all) = output(n, options) {
        lines.push(format!("{}Output: {}", space(below), all.join(", ")));
    }
    for (k, v) in &n.props {
        let v = match v {
            Value::One(s) => s.clone(),
            Value::Many(all) => all.join(", "),
            Value::Count(0) => continue,
            Value::Count(c) => for_each(*c, n),
            Value::Is(b) => b.to_string(),
        };
        lines.push(format!("{}{k}: {v}", space(below)));
    }
    let told = |all: &[(String, Node)], lines: &mut Vec<String>| {
        for (name, n) in all {
            lines.push(format!("{}{name}", space(below)));
            node(n, options, below + 1, lines);
        }
    };
    told(&n.before, lines);
    for n in &n.inputs {
        node(n, options, below, lines);
    }
    told(&n.after, lines);
}
