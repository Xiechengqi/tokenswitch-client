//! Account hours are disposable. Older clients count every checkpoint with
//! the same shareId as a *day*, so use a separate, ordered meta namespace.
//! A verified window remembers recent states, including absent hours. Always
//! read the actual amounts from the caller's SQLite snapshot.
use super::*;
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;

const HOUR: i64 = 3_600_000;
type Hours = BTreeMap<i64, Hour>;
type Missing = (String, u64);

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Hour {
    total: Checkpoint,
    // Exact model counts support removal on re-pricing. The Router gets the first 20.
    unpriced: BTreeMap<String, (u64, u64)>,
}

impl Hour {
    fn empty() -> Self {
        Self {
            total: Checkpoint::empty(),
            unpriced: BTreeMap::new(),
        }
    }
    fn change_price(&mut self, old: Option<&Missing>, new: Option<&Missing>) -> anyhow::Result<()> {
        if let Some((name, tokens)) = old {
            let counts = self
                .unpriced
                .get_mut(name)
                .context("missing unpriced model")?;
            counts.0 = counts.0.checked_sub(1).context("invalid unpriced count")?;
            counts.1 = counts
                .1
                .checked_sub(*tokens)
                .context("invalid unpriced tokens")?;
            if counts.0 == 0 {
                self.unpriced.remove(name);
            }
        }
        if let Some((name, tokens)) = new {
            let counts = self.unpriced.entry(name.clone()).or_default();
            counts.0 = counts.0.checked_add(1).context("unpriced count overflow")?;
            counts.1 = counts
                .1
                .checked_add(*tokens)
                .context("unpriced token overflow")?;
        }
        Ok(())
    }
}

fn missing(row: &rusqlite::Row<'_>, col: usize) -> rusqlite::Result<Option<Missing>> {
    row.get::<_, Option<String>>(col)?
        .map(|name| Ok((name, row.get(col + 1)?)))
        .transpose()
}

type FileId = (u64, u64, PathBuf);
type HourDigest = [u8; 32];
type Digests = BTreeMap<i64, HourDigest>;
type State = Option<HourDigest>;

// An unmentioned hour was absent at verification. Keep that state explicitly
// when its first row appears, so that a rollback or an older reader still hits.
struct Accepted(BTreeMap<i64, Vec<State>>);

impl Accepted {
    fn new(hashes: Digests) -> Self {
        Self(
            hashes
                .into_iter()
                .map(|(at, hash)| (at, vec![Some(hash)]))
                .collect(),
        )
    }

    // Reject unknown states. For a match, identify only hours that reverted
    // to an earlier absence, which also looks like a deleted summary row.
    fn match_snapshot(&self, hashes: &Digests) -> Option<Vec<i64>> {
        let mut present = 0;
        let mut reverted = Vec::new();
        for (at, states) in &self.0 {
            let state = hashes.get(at).copied();
            if !states.contains(&state) {
                return None;
            }
            if state.is_some() {
                present += 1;
            } else if states[0].is_some() {
                reverted.push(*at);
            }
        }
        // Also reject extra rows in hours that were never mentioned. Ranges
        // may be open-ended, so only visit the union of the two sparse sets.
        (present == hashes.len()).then_some(reverted)
    }

    fn advance(&mut self, at: i64, before: State, after: State) -> bool {
        let states = self.0.entry(at).or_insert_with(|| vec![None]);
        let Some(index) = states.iter().position(|s| *s == before) else {
            return false;
        };
        // The writer may have rolled back several newer versions.
        states[..=index].rotate_right(1);
        states.retain(|s| *s != after);
        states.insert(0, after);
        states.truncate(1 + 8);
        true
    }

    fn expects_row(&self, at: i64) -> bool {
        self.0.get(&at).is_some_and(|states| states[0].is_some())
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Range {
    file: FileId,
    prefix: String,
    window: String,
    from: i64,
    until: i64,
}

impl Range {
    fn covers(&self, file: &FileId, prefix: &str, at: i64) -> bool {
        self.file == *file && self.prefix == prefix && (self.from..self.until).contains(&at)
    }
}

static CHECKED: Mutex<BTreeMap<Range, Accepted>> = Mutex::new(BTreeMap::new());

fn missing_row(file: &FileId, prefix: &str, at: i64) -> bool {
    CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|(range, accepted)| range.covers(file, prefix, at) && accepted.expects_row(at))
}

// A reader can hold a pre-failure snapshot with perfectly matching old
// hashes. After a failed derived write only a writer may certify new ranges
// for this file. Readers can still consume any ranges that writer verified.
static WRITER_ONLY: Mutex<BTreeSet<FileId>> = Mutex::new(BTreeSet::new());

fn failed_write(db: &Connection) {
    touch(db);
    if let Some(file) = file_id(db) {
        WRITER_ONLY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(file.clone());
        invalidate(file);
    }
}

fn file_id(db: &Connection) -> Option<FileId> {
    let path = db.path()?;
    let file = fs::metadata(path).ok()?;
    Some((file.dev(), file.ino(), path.into()))
}

#[cfg(test)]
pub(super) fn forget(db: &Connection) {
    invalidate(file_id(db).unwrap());
}

fn invalidate(file: FileId) {
    CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|k, _| k.file != file);
}

#[cfg(test)]
static FULL_SCANS: Mutex<BTreeMap<FileId, usize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
pub(super) fn take_full_scans(db: &Connection) -> usize {
    FULL_SCANS
        .lock()
        .unwrap()
        .remove(&file_id(db).unwrap())
        .unwrap_or_default()
}

// A Transaction borrows its Connection at a stable address. The pool can move
// it afterwards, so both hooks together may clear this address only once.
static TOUCHED: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

fn touch(db: &Connection) {
    let id = std::ptr::from_ref(db).addr();
    if db.is_autocommit() || !TOUCHED.lock().unwrap_or_else(|e| e.into_inner()).insert(id) {
        return;
    }
    let once = Arc::new(std::sync::Once::new());
    let clear = move || {
        once.call_once(|| {
            TOUCHED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        })
    };
    db.rollback_hook(Some(clear.clone()));
    db.commit_hook(Some(move || {
        clear();
        false
    }));
}

fn prefix(scope: &str, account: Option<&str>) -> anyhow::Result<String> {
    let id = sha256_hex(&serde_json::to_vec(&(scope, account))?);
    Ok(format!("value_hour:v1:{id}:"))
}

fn hour(at: i64) -> i64 {
    at.div_euclid(HOUR) * HOUR
}

fn digest(key: &str, json: &str) -> HourDigest {
    Sha256::new()
        .chain_update(key)
        .chain_update(json)
        .finalize()
        .into()
}

fn encode(key: &str, total: &Hour) -> anyhow::Result<(String, HourDigest)> {
    let json = serde_json::to_string(total)?;
    let hash = digest(key, &json);
    Ok((format!("{}:{json}", hex::encode(hash)), hash))
}

fn decode(key: &str, value: &str) -> anyhow::Result<(Hour, HourDigest)> {
    let (hash, json) = value.split_once(':').context("missing hour digest")?;
    let actual = digest(key, json);
    ensure!(hex::encode(actual) == hash, "invalid hour digest");
    Ok((serde_json::from_str(json)?, actual))
}

fn save(db: &Connection, key: &str, value: &str) -> anyhow::Result<()> {
    let changed = db
        .prepare_cached(
            "INSERT INTO meta(key,value) VALUES(?1,?2)
        ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )?
        .execute(params![key, value])?;
    ensure!(changed == 1, "hour not saved");
    Ok(())
}

fn load(db: &Connection, range: &Range) -> anyhow::Result<(Hours, Digests)> {
    let mut q =
        db.prepare_cached("SELECT key,value FROM meta WHERE key>=?1 AND key<?2 ORDER BY key")?;
    let mut rows = q.query(params![
        format!("{}{:019}", range.prefix, range.from),
        format!("{}{:019}", range.prefix, range.until)
    ])?;
    let mut hours = Hours::new();
    let mut hashes = Digests::new();
    while let Some(row) = rows.next()? {
        let key = row.get_ref(0)?.as_str()?;
        let value = row.get_ref(1)?.as_str()?;
        let at: i64 = key
            .strip_prefix(&range.prefix)
            .context("invalid hour key")?
            .parse()?;
        ensure!(
            hour(at) == at && key == format!("{}{:019}", range.prefix, at),
            "invalid hour"
        );
        let (entry, hash) = decode(key, value)?;
        hours.insert(at, entry);
        hashes.insert(at, hash);
    }
    Ok((hours, hashes))
}

fn scan(
    db: &Connection,
    scope: &str,
    account: Option<&str>,
    from: i64,
    last: i64,
) -> anyhow::Result<Hours> {
    let mut hours = Hours::new();
    if let Some(account) = account {
        let mut q = db.prepare_cached(ACCOUNT_ROWS)?;
        let mut rows = q.query(params![scope, account, from, last])?;
        while let Some(row) = rows.next()? {
            let at = row.get(5)?;
            let bucket = hours.entry(hour(at)).or_insert_with(Hour::empty);
            add_attempt(&mut bucket.total, row)?;
            bucket.change_price(None, missing(row, 6)?.as_ref())?;
        }
    } else {
        let mut q = db.prepare_cached(UNKNOWN_ROWS)?;
        let mut rows = q.query(params![scope, from, last])?;
        while let Some(row) = rows.next()? {
            let entry = hours.entry(hour(row.get(0)?)).or_insert_with(Hour::empty);
            entry.total.change("0", "0", "gap", None, 0, true)?;
        }
    }
    Ok(hours)
}

const UNKNOWN_ROWS: &str = "SELECT a.started_at_ms FROM value_quota_attempts a INDEXED BY value_quota_scope_time_idx
    LEFT JOIN quota_metering_facts f USING(request_id,attempt_id)
    WHERE a.scope=?1 AND a.started_at_ms BETWEEN ?2 AND ?3 AND f.account_key IS NULL
    UNION ALL SELECT started_at_ms FROM value_quota_gaps WHERE scope=?1 AND started_at_ms BETWEEN ?2 AND ?3";

pub(super) const ACCOUNT_ROWS: &str = "SELECT a.usage_picos,a.pending_risk_picos,a.metering_status,a.watermark,a.pricing_revision,f.account_started_at_ms,
    CASE WHEN a.unpriced_reason!='usage_unobserved' THEN a.effective_model END,
    CASE WHEN a.unpriced_reason!='usage_unobserved' THEN f.quota_tokens END
    FROM quota_metering_facts f INDEXED BY quota_facts_account_idx CROSS JOIN value_quota_attempts a USING(request_id,attempt_id)
    WHERE f.scope=?1 AND f.account_key=?2 AND f.account_started_at_ms BETWEEN ?3 AND ?4";

pub(super) fn add_attempt(total: &mut Checkpoint, row: &rusqlite::Row<'_>) -> anyhow::Result<()> {
    total.change(
        row.get_ref(0)?.as_str()?,
        row.get_ref(1)?.as_str()?,
        row.get_ref(2)?.as_str()?,
        Some(row.get_ref(4)?.as_str()?),
        row.get(3)?,
        true,
    )
}

fn rebuild(db: &Connection, range: &Range, expected: &Hours) -> anyhow::Result<()> {
    db.execute(
        "DELETE FROM meta WHERE key>=?1 AND key<?2",
        params![
            format!("{}{:019}", range.prefix, range.from),
            format!("{}{:019}", range.prefix, range.until)
        ],
    )?;
    for (at, total) in expected {
        let key = format!("{}{at:019}", range.prefix);
        save(db, &key, &encode(&key, total)?.0)?;
    }
    let (actual, _) = load(db, range)?;
    ensure!(actual == *expected, "hour repair incomplete");
    Ok(())
}

fn accepted_snapshot(
    db: &Connection,
    scope: &str,
    account: Option<&str>,
    range: &Range,
    hashes: &Digests,
) -> anyhow::Result<bool> {
    let reverted = CHECKED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(range)
        .and_then(|accepted| accepted.match_snapshot(hashes));
    let Some(reverted) = reverted else {
        return Ok(false);
    };
    // Only a return to absence is ambiguous. Probe the matching hour in this
    // snapshot, outside the mutex, stopping at the first piece of evidence.
    for at in reverted {
        let last = at + HOUR - 1;
        let found = if let Some(account) = account {
            db.prepare_cached(ACCOUNT_ROWS)?
                .exists(params![scope, account, at, last])?
        } else {
            db.prepare_cached(UNKNOWN_ROWS)?
                .exists(params![scope, at, last])?
        };
        if found {
            return Ok(false);
        }
    }
    Ok(true)
}

fn verified(
    db: &Connection,
    scope: &str,
    account: Option<&str>,
    range: Range,
) -> anyhow::Result<Hours> {
    let stored = load(db, &range);
    if let Ok((_, hashes)) = &stored {
        if accepted_snapshot(db, scope, account, &range, hashes)? {
            return stored.map(|(hours, _)| hours);
        }
    }
    // The file can have been opened by a version that knows nothing about
    // hours. A valid checksum alone says nothing about those intervening writes.
    #[cfg(test)]
    {
        *FULL_SCANS
            .lock()
            .unwrap()
            .entry(range.file.clone())
            .or_default() += 1;
    }
    let exact = scan(db, scope, account, range.from, range.until - 1)?;
    let writing = db.transaction_state(None)? == rusqlite::TransactionState::Write;
    let hashes = match stored {
        Ok((hours, hashes)) if hours == exact => hashes,
        _ if writing => {
            // A legacy hour can be missing before a repair AND after removing
            // its last gap. Rollback restores the gap along with the omission.
            touch(db);
            rebuild(db, &range, &exact).inspect_err(|_| failed_write(db))?;
            CHECKED
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&range);
            return Ok(exact);
        }
        _ => return Ok(exact),
    };
    // A changed transaction may advance a pre-existing history, but its
    // uncommitted evidence cannot establish a new one.
    if writing
        && TOUCHED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&std::ptr::from_ref(db).addr())
    {
        return Ok(exact);
    }
    let mut checked = CHECKED.lock().unwrap_or_else(|e| e.into_inner());
    if !writing
        && (checked.contains_key(&range)
            || WRITER_ONLY
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&range.file))
    {
        return Ok(exact);
    }
    if checked.len() >= 512 && !checked.contains_key(&range) {
        checked.pop_first();
    }
    checked.insert(range, Accepted::new(hashes));
    Ok(exact)
}

// Collect projection fields in this same pass. Even the partial-hour
// fragments are read only once, including when every receipt lacks a price.
pub(super) fn aggregate(
    db: &Connection,
    scope: &Scope,
    w: &Window,
    summary: Option<&mut UnpricedSummary>,
) -> anyhow::Result<Checkpoint> {
    let start = w.metered_start_ms();
    let from = hour(start.saturating_add(HOUR - 1));
    let last = w.ends_at_ms.map_or(i64::MAX, |end| end - 1);
    let until = hour(w.ends_at_ms.unwrap_or(i64::MAX));
    let read = || -> anyhow::Result<(Checkpoint, UnpricedSummary)> {
        let key = scope.key()?;
        let file = file_id(db).context("unknown database")?;
        let mut total = Checkpoint::empty();
        let mut missing = UnpricedSummary::default();
        let mut models = BTreeSet::new();
        for account in [w.account_key()?.as_deref(), None] {
            let hours = if from < until {
                let range = Range {
                    file: file.clone(),
                    prefix: prefix(&key, account)?,
                    window: w.id.clone(),
                    from,
                    until,
                };
                let mut rows = verified(db, &key, account, range)?;
                for (lo, hi) in [(start, from - 1), (until, last)] {
                    if lo <= hi {
                        rows.extend(scan(db, &key, account, lo, hi)?);
                    }
                }
                rows
            } else {
                scan(db, &key, account, start, last)?
            };
            for row in hours.into_values() {
                total.merge(&row.total)?;
                if summary.is_some() {
                    for (name, (count, tokens)) in row.unpriced {
                        missing.requests = missing
                            .requests
                            .checked_add(count)
                            .context("unpriced count overflow")?;
                        missing.tokens = missing
                            .tokens
                            .checked_add(tokens)
                            .context("unpriced token overflow")?;
                        models.insert(name);
                    }
                }
            }
        }
        missing.models = models.into_iter().take(20).collect();
        i64::try_from(missing.tokens)?;
        Ok((total, missing))
    };
    match read() {
        Ok((total, missing)) => {
            if let Some(out) = summary {
                *out = missing;
            }
            Ok(total)
        }
        Err(_) => {
            if let Some(out) = summary {
                *out = unpriced_summary_in(db, scope, w)?;
            }
            evidence::account_aggregate(db, scope, w)
        }
    }
}

#[derive(PartialEq, Eq)]
struct Bucket {
    scope: String,
    account: Option<String>,
    at: i64,
    missing: Option<Missing>,
}

// Match the two sides of the evidence scan, including an attempt with no
// fact. A calendar admission can have a different clock from its source.
fn bucket(db: &Connection, request: &str, attempt: &str) -> anyhow::Result<Option<Bucket>> {
    Ok(db.prepare_cached("SELECT CASE WHEN f.account_key IS NULL THEN a.scope ELSE f.scope END,
        f.account_key,CASE WHEN f.account_key IS NULL THEN a.started_at_ms ELSE f.account_started_at_ms END,
        CASE WHEN f.account_key IS NOT NULL AND a.unpriced_reason!='usage_unobserved' THEN a.effective_model END,
        CASE WHEN a.unpriced_reason!='usage_unobserved' THEN f.quota_tokens END
        FROM value_quota_attempts a LEFT JOIN quota_metering_facts f USING(request_id,attempt_id)
        WHERE a.request_id=?1 AND a.attempt_id=?2")?.query_row(params![request,attempt],|row| Ok(Bucket {
        scope:row.get(0)?, account:row.get(1)?, at:hour(row.get(2)?), missing:missing(row,3)?
    })).optional()?)
}

const UNKNOWN: Contribution<'static> = Contribution {
    amount: "0",
    risk: "0",
    state: "gap",
    revision: None,
    watermark: 0,
};

impl Bucket {
    fn update(
        &self,
        db: &Connection,
        old: Option<Contribution<'_>>,
        new: Option<Contribution<'_>>,
        prior: Option<&Missing>,
    ) -> anyhow::Result<()> {
        let account = self.account.as_deref();
        if account.is_none() && old.is_some() && new.is_some() {
            return Ok(());
        }
        touch(db);
        let at = self.at;
        let prefix = prefix(&self.scope, account)?;
        let key = format!("{prefix}{at:019}");
        let before: Option<String> = db
            .prepare_cached("SELECT value FROM meta WHERE key=?1")?
            .query_row([&key], |r| r.get(0))
            .optional()?;
        let decoded = before
            .as_deref()
            .map(|value| decode(&key, value))
            .transpose();
        // Invalid input is distinct from a verified absence.
        let previous = decoded
            .as_ref()
            .ok()
            .map(|row| row.as_ref().map(|(_, hash)| *hash));
        let file = file_id(db);
        let updated = || -> anyhow::Result<Hour> {
            // A shadow write may be the first access after a row disappeared.
            // Recompute that hour from the just-written evidence before
            // advancing any history from the earlier absence.
            ensure!(
                before.is_some()
                    || file
                        .as_ref()
                        .is_none_or(|file| !missing_row(file, &prefix, at)),
                "recompute missing hour"
            );
            // Moving out of an attributed hour can remove its maximum watermark.
            ensure!(
                account.is_none() || old.is_none() || new.is_some(),
                "recompute source hour"
            );
            let mut entry = decoded?.map_or_else(Hour::empty, |(entry, _)| entry);
            let item = |c| if account.is_some() { c } else { UNKNOWN };
            entry.total.replace(old.map(item), new.map(item))?;
            entry.change_price(prior, self.missing.as_ref())?;
            Ok(entry)
        };
        let entry = match updated() {
            Ok(entry) => entry,
            Err(_) => scan(db, &self.scope, account, at, at.saturating_add(HOUR - 1))?
                .remove(&at)
                .unwrap_or_else(Hour::empty),
        };
        let digest = if entry.total.count()? == 0 {
            db.execute("DELETE FROM meta WHERE key=?1", [&key])?;
            None
        } else {
            let (value, hash) = encode(&key, &entry)?;
            save(db, &key, &value)?;
            Some(hash)
        };
        let Some(file) = file else {
            return Ok(());
        };
        // A mismatched starting state affects only ranges containing this hour.
        CHECKED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|range, accepted| {
                !range.covers(&file, &prefix, at)
                    || previous.is_some_and(|state| accepted.advance(at, state, digest))
            });
        Ok(())
    }
}

pub(super) struct Change<'a> {
    request: &'a str,
    attempt: &'a str,
    before: anyhow::Result<Option<Bucket>>,
}

pub(super) fn track<'a>(db: &Connection, request: &'a str, attempt: &'a str) -> Change<'a> {
    Change {
        request,
        attempt,
        before: bucket(db, request, attempt),
    }
}

pub(super) fn update(
    db: &Connection,
    scope: &str,
    at: i64,
    change: Option<Change<'_>>,
    old: Option<Contribution<'_>>,
    new: Option<Contribution<'_>>,
) {
    let apply = || -> anyhow::Result<()> {
        if let Some(change) = change {
            let after = bucket(db, change.request, change.attempt)?.context("missing attempt")?;
            after.update(
                db,
                old,
                new,
                change.before?.as_ref().and_then(|b| b.missing.as_ref()),
            )
        } else {
            Bucket {
                scope: scope.into(),
                account: None,
                at: hour(at),
                missing: None,
            }
            .update(db, old, new, None)
        }
    };
    if apply().is_err() {
        failed_write(db);
    }
}

pub(super) fn after_fact(db: &Connection, change: Change<'_>) {
    let apply = || -> anyhow::Result<()> {
        let Change {
            request,
            attempt,
            before,
        } = change;
        let Some(old) = before? else { return Ok(()) };
        let new = bucket(db, request, attempt)?.context("missing attempt")?;
        if old == new {
            return Ok(());
        }
        if old.scope == new.scope && old.account == new.account && old.at == new.at {
            return new.update(db, None, None, old.missing.as_ref());
        }
        old.update(db, Some(UNKNOWN), None, old.missing.as_ref())?;
        let mut lookup = db.prepare_cached(
            "SELECT usage_picos,pending_risk_picos,metering_status,pricing_revision,watermark
             FROM value_quota_attempts WHERE request_id=?1 AND attempt_id=?2",
        )?;
        let mut rows = lookup.query(params![request, attempt])?;
        let row = rows.next()?.context("missing contribution")?;
        new.update(
            db,
            None,
            Some(Contribution {
                amount: row.get_ref(0)?.as_str()?,
                risk: row.get_ref(1)?.as_str()?,
                state: row.get_ref(2)?.as_str()?,
                revision: Some(row.get_ref(3)?.as_str()?),
                watermark: row.get(4)?,
            }),
            None,
        )
    };
    if apply().is_err() {
        failed_write(db);
    }
}
