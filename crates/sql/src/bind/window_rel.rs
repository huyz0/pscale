//! The nodes that compute the window functions of a query level: Postgres's `make_window_input_target`,
//! `select_active_windows` and `create_window_paths`.

use super::Binder;
use super::window::{By, Windows};
use crate::ir::{ColId, Expr, Rel, SortKey, WindowCall, WindowFrame};
use crate::types::SqlType;

/// `common_prefix_cmp`.
fn stronger_first(a: &[By], b: &[By]) -> std::cmp::Ordering {
    let differ = a.iter().zip(b).map(|(a, b)| b.cmp(a));
    differ
        .into_iter()
        .find(|o| o.is_ne())
        .unwrap_or(b.len().cmp(&a.len()))
}

impl Binder<'_> {
    /// `rel` with the calls of this level's windows computed for each of its rows; in `exprs`
    /// each call becomes its column.
    pub(super) fn window_rel(&mut self, mut rel: Rel, exprs: &mut [&mut Expr]) -> Rel {
        let mut own = std::mem::take(&mut self.scope().windows);
        let active = |w: &usize| own.calls.iter().any(|(of, _)| of == w);
        let mut windows: Vec<usize> = (0..own.bound.len()).filter(active).collect();
        windows.sort_by(|&a, &b| stronger_first(&own.bound[a].sorted(), &own.bound[b].sorted()));
        let used = |k: usize| {
            let mut all = windows.iter().flat_map(|&w| own.bound[w].sorted());
            all.any(|by| by.0 == k)
        };
        let used: Vec<bool> = (0..own.keys.len()).map(used).collect();
        rel = self.window_keys(rel, &mut own, &used, exprs);

        let key = |by: &By| SortKey {
            expr: own.keys[by.0].clone(),
            descending: by.1,
            nulls_first: by.2,
        };
        let mut columns: Vec<Option<Expr>> = vec![None; own.calls.len()];
        let mut sorted: Vec<By> = Vec::new();
        for (at, &w) in windows.iter().enumerate() {
            let win = &own.bound[w];
            // A window's functions are computed with an earlier one's if only the frame differs
            // and they do not read it.
            let as_earlier = |c: &WindowCall, of: usize| {
                let (other, frame) = (&own.bound[of], &own.bound[of].frame);
                // A distance that is null or negative is an error, read or not.
                let unread =
                    c.sees_no_frame() || !c.reads_frame() && frame.exprs().next().is_none();
                other.partition == win.partition
                    && other.order == win.order
                    && (unread || *frame == win.frame)
            };
            let mut calls = Vec::new();
            for (i, (of, c)) in own.calls.iter().enumerate() {
                let here = *of == w || windows[at..].contains(of) && as_earlier(c, *of);
                if here && columns[i].is_none() {
                    let id = self.new_col("", c.name);
                    columns[i] = Some(Expr::Col { id, ty: c.ty });
                    calls.push((id, c.clone()));
                }
            }
            if calls.is_empty() {
                continue;
            }
            let by = win.sorted();
            if !sorted.starts_with(&by) {
                rel = Rel::Sort {
                    input: Box::new(rel),
                    keys: by.iter().map(key).collect(),
                };
                sorted = by;
            }
            let frame = match calls.iter().all(|(_, c)| c.sees_no_frame()) {
                true => WindowFrame::default(),
                false => win.frame.clone(),
            };
            rel = Rel::Window {
                input: Box::new(rel),
                partition: win
                    .partition
                    .iter()
                    .map(|k| own.keys[k.0].clone())
                    .collect(),
                order: win.order.iter().map(key).collect(),
                frame: Box::new(frame),
                calls,
            };
        }
        for e in exprs {
            replace(e, &mut |e| match e {
                Expr::Window { index, .. } => columns[*index].clone(),
                _ => None,
            });
        }
        rel
    }

    /// `rel` with those keys of `own` that are `used` as columns, in the calls and `exprs` too.
    fn window_keys(
        &mut self,
        mut rel: Rel,
        own: &mut Windows,
        used: &[bool],
        exprs: &mut [&mut Expr],
    ) -> Rel {
        let columns: Vec<(ColId, SqlType)> = rel.output();
        let made =
            |e: &Expr| !matches!(e, Expr::Col { id, .. } if columns.iter().any(|c| c.0 == *id));
        let keys = own.keys.iter_mut().zip(used);
        let mut keys: Vec<&mut Expr> = keys.filter(|(k, u)| **u && made(k)).map(|k| k.0).collect();
        if keys.is_empty() {
            return rel;
        }
        let written: Vec<Expr> = keys.iter().map(|k| (**k).clone()).collect();
        rel = self.expand_sets(rel, &mut keys);
        let mut all: Vec<(ColId, Expr)> = (rel.output().into_iter())
            .map(|(id, ty)| (id, Expr::Col { id, ty }))
            .collect();
        for k in &mut keys {
            let (id, ty) = (self.new_col("", "?column?"), k.ty());
            all.push((id, std::mem::replace(*k, Expr::Col { id, ty })));
        }
        let mut found = |e: &Expr| {
            if matches!(
                e,
                Expr::Col { .. } | Expr::Const { .. } | Expr::Param { .. }
            ) {
                return None;
            }
            let at = written.iter().position(|w| self.same(w, e))?;
            Some((*keys[at]).clone())
        };
        for e in exprs {
            replace(e, &mut found);
        }
        let calls = own.calls.iter_mut();
        for e in calls.flat_map(|(_, c)| c.exprs_mut()) {
            replace(e, &mut found);
        }
        Rel::Project {
            input: Box::new(rel),
            exprs: all,
        }
    }
}

/// Puts what `by` gives for a part of `e` in its place.
fn replace(e: &mut Expr, by: &mut impl FnMut(&Expr) -> Option<Expr>) {
    if let Some(other) = by(e) {
        *e = other;
        return;
    }
    for c in e.children_mut() {
        replace(c, by);
    }
}
