//! A regression script split into statements, each paired with the
//! output Postgres printed for it, and that output read back.

/// Splits a script into statements: each ends at a `;` outside quotes.
/// Comment-only text is dropped; psql meta-commands are statements of
/// their own. `COPY ... FROM stdin` data, up to `\.`, belongs to its
/// statement. Backslash escapes a quote in `E'...'`, and in any string
/// but `U&'...'` while `standard_conforming_strings` is off.
pub fn split(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    let mut escapes = false;
    let mut conforming = true;
    let mut copy_data = false;
    for line in script.lines() {
        if copy_data {
            cur.push('\n');
            cur.push_str(line);
            if line == "\\." {
                copy_data = false;
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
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
        let mut prev = ' ';
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if quote {
                if escapes && c == '\\' {
                    chars.next();
                } else if c == '\'' {
                    quote = false;
                }
            } else if c == '\'' {
                quote = true;
                // `U&'...'` never takes backslash escapes (scan.l's xus).
                escapes = prev == 'E' || prev == 'e' || (!conforming && prev != '&');
            } else if c == '-' && chars.peek() == Some(&'-') {
                break;
            } else if c == ';' {
                ended = true;
            }
            prev = c;
        }
        if ended && !quote {
            let lower = cur.to_ascii_lowercase();
            if let Some(v) = lower.split("standard_conforming_strings").nth(1)
                && lower.trim_start().starts_with("set")
            {
                conforming = !v.contains("off");
            }
            if lower.trim_start().starts_with("reset")
                && lower.contains("standard_conforming_strings")
            {
                conforming = true;
            }
            if lower.contains("from stdin") {
                copy_data = true;
                continue;
            }
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out
}

/// The statements of a script with the output Postgres printed after
/// each: the text up to the next statement's echo. A statement whose
/// echo is not found has `None`.
pub fn pair<'a>(script: &str, out: &'a str) -> Vec<(String, Option<&'a str>)> {
    let mut at = 0;
    let mut found: Vec<(String, Option<(usize, usize)>)> = Vec::new();
    for s in split(script) {
        // A COPY's data is echoed by psql only as the statement.
        let echo = if s.to_ascii_lowercase().contains("from stdin") {
            s.lines().next().unwrap_or("").to_string()
        } else {
            s.clone()
        };
        match out[at..].find(echo.as_str()) {
            Some(i) => {
                let start = at + i;
                at = start + echo.len();
                found.push((s, Some((start, at))));
            }
            None => found.push((s, None)),
        }
    }
    let starts: Vec<Option<usize>> = found.iter().map(|f| f.1.map(|x| x.0)).collect();
    found
        .iter()
        .enumerate()
        .map(|(k, (s, span))| {
            let chunk = span.map(|(_, end)| {
                let next = starts[k + 1..]
                    .iter()
                    .flatten()
                    .next()
                    .copied()
                    .unwrap_or(out.len());
                &out[end..next.max(end)]
            });
            (s.clone(), chunk)
        })
        .collect()
}

/// What Postgres printed for one statement. Row cells are as psql laid
/// them out, padding included.
#[derive(Clone, Debug, PartialEq)]
pub enum Expected {
    Rows(Vec<Vec<String>>),
    Error(String),
    Nothing,
}

/// Parses psql's aligned output for one statement: the first `ERROR:`
/// line, or the rows between the dashes and the `(n rows)` footer.
pub fn expected(chunk: &str) -> Expected {
    let lines: Vec<&str> = chunk.lines().collect();
    if let Some(e) = lines.iter().find_map(|l| l.strip_prefix("ERROR:  ")) {
        return Expected::Error(e.to_string());
    }
    // The separator under a header; a comment line of dashes has no
    // header above it.
    let Some(dash) = (1..lines.len()).find(|&i| {
        let l = lines[i];
        l.len() > 2 && l.chars().all(|c| c == '-' || c == '+') && lines[i - 1].starts_with(' ')
    }) else {
        return Expected::Nothing;
    };
    let mut rows = Vec::new();
    for l in &lines[dash + 1..] {
        if l.starts_with('(') && l.ends_with(')') && l.contains(" row") {
            break;
        }
        rows.push(l.split('|').map(str::to_string).collect());
    }
    Expected::Rows(rows)
}

/// A psql cell as the value it shows: a right-aligned (numeric) column
/// is trimmed; a left-aligned one loses the one separating space and its
/// right padding, keeping a value's leading spaces.
pub fn cell(raw: &str, right_aligned: bool) -> String {
    if right_aligned {
        raw.trim().to_string()
    } else {
        raw.strip_prefix(' ').unwrap_or(raw).trim_end().to_string()
    }
}
