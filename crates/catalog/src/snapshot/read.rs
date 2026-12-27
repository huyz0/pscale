//! Reading the parts of a catalog that are in tables of their own.

use super::*;

/// The divided tables with the columns that tell the partition, and the partitions: of table `only` the first
/// just if it is one, and all partitions.
pub(super) async fn read_divisions(
    txn: &Txn,
    db: u64,
    at: At,
    only: Option<u32>,
) -> Result<(BTreeMap<u32, Vec<usize>>, BTreeMap<u32, Part>), Error> {
    let mut divided = BTreeMap::new();
    for row in DIVIDED.all(txn, db, at, only).await?.iter() {
        let mut c = Cursor::new(row);
        let (id, strategy) = (c.id()?, c.text()?);
        if strategy != "h" {
            return Err(corrupt());
        }
        divided.insert(id, c.ordinals(usize::MAX)?);
    }
    let parts = PARTS.all(txn, db, at, None).await?;
    let parts = parts.iter().map(Part::read).collect::<Result<_, _>>()?;
    Ok((divided, parts))
}

/// The `CHECK`s, by table.
pub(super) async fn read_checks(
    txn: &Txn,
    db: u64,
    at: At,
    only: Option<u32>,
) -> Result<BTreeMap<u32, Vec<CheckDef>>, Error> {
    let mut checks: BTreeMap<u32, Vec<CheckDef>> = BTreeMap::new();
    for row in CHECKS.all(txn, db, at, only).await?.iter() {
        let mut c = Cursor::new(row);
        checks.entry(c.id()?).or_default().push(CheckDef {
            id: c.id()?,
            name: c.text()?,
            expr: c.text()?,
            valid: c.flag()?,
            no_inherit: c.flag()?,
        });
    }
    Ok(checks)
}

/// The indexes that lack entries, by table.
pub(super) async fn read_unready(
    txn: &Txn,
    db: u64,
    at: At,
    only: Option<u32>,
) -> Result<BTreeMap<u32, BTreeSet<u32>>, Error> {
    let mut unready: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for row in UNREADY.all(txn, db, at, only).await?.iter() {
        let mut c = Cursor::new(row);
        unready.entry(c.id()?).or_default().insert(c.id()?);
    }
    Ok(unready)
}

/// Those of `indexes` of table `id` that have all entries and that every partition, if it has any, has its
/// part of.
pub(super) fn whole_indexes(
    indexes: &[IndexDef],
    unready: &BTreeSet<u32>,
    id: u32,
    parts: &BTreeMap<u32, Part>,
) -> Vec<IndexDef> {
    let is_whole = |i: &&IndexDef| {
        let mut own = parts.values().filter(|p| p.parent == id);
        !unready.contains(&i.id) && own.all(|p| p.index(i.id).is_some())
    };
    indexes.iter().filter(is_whole).cloned().collect()
}

/// The identity columns of a divided table are its partitions' too, and take numbers from one sequence.
pub(super) fn share_identities(tables: &mut [Table]) {
    let of = |t: &Table| t.def.columns.iter().map(|c| c.identity).collect::<Vec<_>>();
    let divided = tables.iter().filter(|t| t.is_divided());
    let mut by_id: BTreeMap<u32, _> = divided.map(|t| (t.def.id, of(t))).collect();
    by_id.retain(|_, all| all.iter().any(Option::is_some));
    if by_id.is_empty() {
        return;
    }
    for t in tables {
        let parent = t.part.as_ref().and_then(|p| by_id.get(&p.parent));
        for (c, of) in
            { Arc::make_mut(&mut t.def).columns.iter_mut() }.zip(parent.into_iter().flatten())
        {
            c.identity = *of;
        }
    }
}

/// A foreign key of a divided table is each partition's too, but whoever takes away a row that is referred to
/// asks and changes the divided table alone.
pub(super) fn leave_to_parents(own: &ByTable, referred: &mut ByTable, parts: &BTreeMap<u32, Part>) {
    if parts.is_empty() {
        return;
    }
    for all in referred.values_mut() {
        all.retain(|k| {
            let parent = parts.get(&k.table).and_then(|p| own.get(&p.parent));
            !parent.is_some_and(|of| of.iter().any(|o| o.name == k.name))
        });
    }
}

/// Foreign keys by one of their tables.
type ByTable = BTreeMap<u32, Vec<Arc<ForeignKey>>>;

/// The foreign keys by the table whose rows refer, and by the one referred to: of table `only` just those
/// that it has.
pub(super) async fn read_foreign(
    txn: &Txn,
    db: u64,
    at: At,
    only: Option<u32>,
) -> Result<(ByTable, ByTable), Error> {
    let (mut own, mut referred) = (ByTable::new(), ByTable::new());
    for row in FOREIGN.all(txn, db, at, only).await?.iter() {
        let mut c = Cursor::new(row);
        let action = |s: String| RefAction::of_letter(&s).ok_or_else(corrupt);
        let k = Arc::new(ForeignKey {
            table: c.id()?,
            id: c.id()?,
            name: c.text()?,
            columns: c.ordinals(usize::MAX)?,
            of: c.id()?,
            keys: c.ordinals(usize::MAX)?,
            index: c.id()?,
            full: c.flag()?,
            on_update: action(c.text()?)?,
            on_delete: action(c.text()?)?,
            set: c.ordinals(usize::MAX)?,
            deferrable: c.flag()?,
            deferred: c.flag()?,
            valid: c.flag()?,
        });
        referred.entry(k.of).or_default().push(Arc::clone(&k));
        own.entry(k.table).or_default().push(k);
    }
    // They are looked after by age, whatever tables they are of.
    referred.values_mut().for_each(|v| v.sort_by_key(|k| k.id));
    Ok((own, referred))
}
