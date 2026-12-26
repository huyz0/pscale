//! Tables divided by a hash of their key.

/// What makes the table of shape `name` anew, of 64 partitions, or of 256 where what counts is the plan.
pub fn setup(name: &str) -> Vec<String> {
    let parts = match name {
        "whole_new_pk" => 0,
        "divided_new_pk" => 256,
        _ => 64,
    };
    let by = if parts > 0 {
        " partition by hash (id)"
    } else {
        ""
    };
    let columns = "id int primary key, a int, b text";
    let mut all = vec![
        "drop table if exists divided".into(),
        format!("create table divided ({columns}){by}"),
    ];
    all.extend((0..parts).map(|r| {
        format!(
            "create table divided{r} partition of divided \
             for values with (modulus {parts}, remainder {r})"
        )
    }));
    if !name.contains("insert") {
        let rows = "select aid, aid % 1000, 'a text of some length' from accounts";
        all.push(format!("insert into divided {rows}"));
    }
    all
}
