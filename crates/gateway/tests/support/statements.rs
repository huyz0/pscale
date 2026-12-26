//! Statements at random over two tables of the columns `id`, `a`, `b` and `c`, which stand in them as `T` and `S`.

use pscale_sim::Entropy;

/// More rows in a part than are merged at once.
pub const ROWS: u64 = 6_000;

fn condition(r: &mut Entropy) -> String {
    let (x, y) = (r.below(211), r.below(ROWS));
    match r.below(9) {
        0 => "true".into(),
        1 => format!("x.a = {x}"),
        2 => format!("x.a between {x} and {}", x + r.below(40)),
        3 => format!("x.id = {y}"),
        4 => format!("x.id > {y} and x.a <> {x}"),
        5 => format!("x.b = 'b{}'", r.below(40)),
        6 => format!("x.a in ({x}, {}, {})", r.below(211), r.below(211)),
        7 => "x.b is null".into(),
        _ => format!("x.a = {x} and x.id between {y} and {}", y + 900),
    }
}

/// A statement over `T` and `S`.
pub fn read(r: &mut Entropy) -> String {
    let on = condition(r);
    let down = if r.below(2) == 0 { "" } else { " desc" };
    let limit = match r.below(3) {
        0 => format!(" limit {} offset {}", 1 + r.below(700), r.below(20)),
        _ => String::new(),
    };
    match r.below(9) {
        0 => format!("select * from T x where {on} order by a{down}, id{down}{limit}"),
        1 => format!(
            "select id, a, c from T x where {on} order by b{down}, c{down}, a{down}, id{down}{limit}"
        ),
        2 => format!("select a from T x where {on} order by id{down}, a{down}{limit}"),
        3 => format!(
            "select a, count(*), sum(c), max(id), min(b) from T x where {on} group by a order by a{down}{limit}"
        ),
        4 => {
            format!("select min(a), max(a), min(b), max(b), max(id), count(*) from T x where {on}")
        }
        5 => format!(
            "select x.id, y.id, y.b from T x join S y on y.a = x.a and y.id = x.id + {} where {on} order by 1{down}, 2",
            r.below(3)
        ),
        6 => format!("select count(*), sum(y.id) from T x left join S y on y.id = x.a where {on}"),
        7 => format!(
            "select count(*), count(x.id), sum(y.id), sum(x.a) from (select * from T x where {on}) x full join S y on y.id = x.id and y.a = x.a"
        ),
        _ => format!("select distinct on (a) a, id from T x where {on} order by a, id{down}"),
    }
}

/// A write to `T`, now and then one that repeats a key.
pub fn write(r: &mut Entropy) -> String {
    let (on, by) = (condition(r), 1 + r.below(5));
    match r.below(8) {
        0 => format!("update T x set c = c + {by} where {on}"),
        1 => format!("update T x set a = a + {} where {on}", 1000 * by),
        2 => format!("update T x set a = a + 1 where {on} and id % 97 = {by}"),
        3 => format!("delete from T x where {on} and id % 11 = {by}"),
        4 => format!(
            "insert into T select id + 10000, a, b, c from T x where {on} on conflict do nothing"
        ),
        5 => format!(
            "merge into T x using S y on x.a = y.a and x.id = y.id and {on} when matched and y.id % 3 = 0 then delete when matched then update set a = x.a + {by}, c = y.c when not matched and y.id % 50 = {by} then insert values (y.id + {}, y.a, 'new', 1)",
            20_000 * r.below(2)
        ),
        6 => format!(
            "merge into T x using (select * from S y where id % 4 = {by}) y on x.a = y.a and x.id = y.id when matched then update set b = y.b || '!' when not matched by source and {on} then update set a = x.a + 1000 when not matched by source and x.id % 100 = 1 then delete"
        ),
        _ => format!(
            "insert into T select id, a, 'again', 0 from T x where {on} on conflict (a, id) do update set c = T.c + 1, b = excluded.b"
        ),
    }
}
