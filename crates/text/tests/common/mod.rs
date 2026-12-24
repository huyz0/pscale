//! Reads recorded cases.

/// Compares each case's last column with what `ours` gives for the others.
pub fn compare(name: &str, recorded: &str, ours: impl Fn(&[String]) -> Option<String>) {
    let longer = std::env::var("PSCALE_TEXT_CASES")
        .map(|dir| std::fs::read_to_string(format!("{dir}/{name}.tsv")).unwrap_or_default());
    let mut wrong = Vec::new();
    let mut cases = 0;
    for line in recorded
        .lines()
        .chain(longer.iter().flat_map(|l| l.lines()))
    {
        let mut case: Vec<_> = line.split('\t').map(text).collect();
        let wanted = case.pop().unwrap();
        if let Some(ours) = ours(&case) {
            cases += 1;
            if ours != wanted {
                wrong.push(format!("{case:?}\n  ours   {ours}\n  wanted {wanted}\n"));
            }
        }
    }
    assert!(cases > 500);
    let shown = wrong[..wrong.len().min(10)].concat();
    assert!(
        wrong.is_empty(),
        "{} of {cases} differ:\n{shown}",
        wrong.len()
    );
}

/// A column as COPY wrote it.
fn text(column: &str) -> String {
    let mut out = String::new();
    let mut rest = column.chars();
    while let Some(c) = rest.next() {
        out.push(match c {
            '\\' => match rest.next().unwrap() {
                't' => '\t',
                'n' => '\n',
                'r' => '\r',
                'b' => '\x08',
                'f' => '\x0c',
                'v' => '\x0b',
                '\\' => '\\',
                other => panic!("\\{other}"),
            },
            c => c,
        });
    }
    out
}
