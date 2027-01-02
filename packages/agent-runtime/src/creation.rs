use serde_json::Value;
use std::{
    io::{self, BufRead},
    sync::{Arc, Mutex, Weak},
};

pub(crate) fn unix_ms_now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp_nanos() as i64 / 1_000_000
}

pub(crate) fn detail(message: impl std::fmt::Display) -> String {
    use std::fmt::Write;
    struct Bounded(String);
    impl std::fmt::Write for Bounded {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            let left = 512usize.saturating_sub(self.0.len());
            let mut end = text.len().min(left);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            self.0.push_str(&text[..end]);
            Ok(())
        }
    }
    let mut output = Bounded(String::new());
    let _ = write!(&mut output, "{message}");
    output.0
}

const DEFAULT_RECORD_BYTES: usize = 128 * 1024 * 1024;
const DEFAULT_RETAINED_BYTES: usize = if usize::BITS >= 64 {
    4_294_967_296u64 as usize
} else {
    usize::MAX - 16 * 1024 * 1024
};
const DEFAULT_RECORDS: usize = 512;
const READER_BASE: usize = 2 * 1024 * 1024 + 128 * 1024;
const RECORD_BASE: usize = 4096;
#[derive(Clone, Copy)]
struct ReadLimits {
    record_bytes: usize,
    retained_bytes: usize,
    records: usize,
}
impl Default for ReadLimits {
    fn default() -> Self {
        Self {
            record_bytes: DEFAULT_RECORD_BYTES,
            retained_bytes: DEFAULT_RETAINED_BYTES,
            records: DEFAULT_RECORDS,
        }
    }
}
struct ReadUsage {
    used: usize,
    records: usize,
    data_used: usize,
    retained_limit: usize,
}

struct ReadLedger(Mutex<ReadUsage>);
pub(crate) struct ReadAccount {
    limits: ReadLimits,
    ledger: Arc<ReadLedger>,
}
impl ReadAccount {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            limits: ReadLimits::default(),
            ledger: Arc::new(ReadLedger(Mutex::new(ReadUsage {
                used: READER_BASE,
                records: 0,
                data_used: 0,
                retained_limit: ReadLimits::default().retained_bytes,
            }))),
        })
    }
    pub(crate) fn lease(self: &Arc<Self>) -> io::Result<ReadLease> {
        let mut usage = self.ledger.0.lock().unwrap();
        if usage.records >= self.limits.records
            || RECORD_BASE > self.limits.retained_bytes.saturating_sub(usage.used)
        {
            return Err(budget_error());
        }
        usage.records += 1;
        usage.used += RECORD_BASE;
        Ok(ReadLease {
            account: Arc::downgrade(self),
            ledger: self.ledger.clone(),
            charge: RECORD_BASE,
            counted: true,
            reading: false,
        })
    }
}
impl Drop for ReadAccount {
    fn drop(&mut self) {
        self.ledger.0.lock().unwrap().used -= READER_BASE;
    }
}
pub(crate) struct ReadLease {
    account: Weak<ReadAccount>,
    ledger: Arc<ReadLedger>,
    charge: usize,
    counted: bool,
    reading: bool,
}
impl ReadLease {
    fn settle_history_page(&mut self, retained: usize) {
        let Some(_account) = self.account.upgrade() else {
            return;
        };
        if self.counted || self.reading || retained >= self.charge {
            return;
        }
        let mut usage = self.ledger.0.lock().unwrap();
        let released = self.charge - retained;
        usage.used -= released;
        usage.data_used -= released;
        self.charge = retained;
    }
    fn clone_data_charge(&self) -> io::Result<Self> {
        let mut usage = self.ledger.0.lock().unwrap();
        let used = usage
            .used
            .checked_add(self.charge)
            .ok_or_else(budget_error)?;
        if used > usage.retained_limit {
            return Err(budget_error());
        }
        usage.used = used;
        usage.data_used += self.charge;
        Ok(Self {
            account: self.account.clone(),
            ledger: self.ledger.clone(),
            charge: self.charge,
            counted: false,
            reading: false,
        })
    }
    fn complete_record(&mut self) {
        self.reading = false;
    }
    pub(crate) fn transfer_to_native(&mut self) {
        if self.counted {
            let mut usage = self.ledger.0.lock().unwrap();
            usage.records -= 1;
            usage.data_used += self.charge;
            self.counted = false;
        }
    }
    pub(crate) fn transfer_to_queue(&mut self) -> io::Result<()> {
        if !self.counted {
            let account = self.account.upgrade().ok_or_else(budget_error)?;
            let mut usage = self.ledger.0.lock().unwrap();
            if usage.records >= account.limits.records {
                return Err(budget_error());
            }
            usage.records += 1;
            usage.data_used -= self.charge;
            self.counted = true;
        }
        Ok(())
    }
    fn grow(&mut self, total: usize, raw_len: usize) -> io::Result<()> {
        let account = self.account.upgrade().ok_or_else(budget_error)?;
        let mut usage = self.ledger.0.lock().unwrap();
        let delta = total.saturating_sub(self.charge);
        if raw_len > account.limits.record_bytes
            || delta > account.limits.retained_bytes.saturating_sub(usage.used)
        {
            return Err(budget_error());
        }
        usage.used += delta;
        if raw_len > 0 {
            self.reading = true;
        }
        self.charge = self.charge.max(total);

        Ok(())
    }
}
impl Drop for ReadLease {
    fn drop(&mut self) {
        let mut usage = self.ledger.0.lock().unwrap();
        usage.used -= self.charge;
        if self.counted {
            usage.records -= 1;
        } else {
            usage.data_used -= self.charge;
        }
    }
}

pub struct Retained<T> {
    historical: bool,
    value: T,
    retention: DataRetention,
}

#[derive(Default)]
pub struct DataRetention(Vec<Arc<ReadLease>>);
impl std::fmt::Debug for DataRetention {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DataRetention")
            .field("source_records", &self.0.len())
            .finish()
    }
}
impl DataRetention {
    #[cfg(feature = "receive-budget-test-support")]
    pub fn test_usage<'a>(owners: impl IntoIterator<Item = &'a Self>) -> (usize, usize) {
        let mut leases = std::collections::HashSet::new();
        let mut bytes = 0;
        for owner in owners {
            for lease in &owner.0 {
                if leases.insert(Arc::as_ptr(lease)) {
                    bytes += lease.charge;
                }
            }
        }
        (bytes, leases.len())
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        let mut leases = Vec::new();
        for source in &self.0 {
            let lease = source.clone_data_charge()?;
            leases
                .try_reserve(1)
                .map_err(|_| io::Error::other("receive clone bookkeeping allocation failed"))?;
            leases.push(Arc::new(lease));
        }
        Ok(Self(leases))
    }
    pub fn split(self) -> (Self, Self) {
        let shared = self.shared();
        (shared, self)
    }
    pub(crate) fn shared(&self) -> Self {
        Self(self.0.clone())
    }
    pub fn merge(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }
    pub(crate) fn into_record(mut self) -> io::Result<ReadLease> {
        if self.0.len() != 1 {
            return Err(budget_error());
        }
        Arc::try_unwrap(self.0.pop().unwrap()).map_err(|_| budget_error())
    }
}
impl<T: std::fmt::Debug> std::fmt::Debug for Retained<T> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.value.fmt(formatter)
    }
}
impl<T: Clone> Retained<T> {
    pub fn try_clone(&self) -> io::Result<Self> {
        let retention = self.retention.try_clone()?;
        Ok(Self {
            historical: self.historical,
            value: self.value.clone(),
            retention,
        })
    }
}
impl<T> std::ops::Deref for Retained<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
impl<T> AsRef<T> for Retained<T> {
    fn as_ref(&self) -> &T {
        &self.value
    }
}
impl<T> Retained<T> {
    #[cfg(feature = "receive-budget-test-support")]
    pub fn test_retention(&self) -> &DataRetention {
        &self.retention
    }

    pub fn map<U>(self, map: impl FnOnce(T) -> U) -> Retained<U> {
        let Self {
            historical,
            value,
            retention,
        } = self;
        Retained {
            historical,
            value: map(value),
            retention,
        }
    }
    pub fn try_map<U, E>(self, map: impl FnOnce(T) -> Result<U, E>) -> Result<Retained<U>, E> {
        let Self {
            historical,
            value,
            retention,
        } = self;
        Ok(Retained {
            historical,
            value: map(value)?,
            retention,
        })
    }
    pub fn split_map<U, V>(self, map: impl FnOnce(T) -> (U, V)) -> (Retained<U>, Retained<V>) {
        let (left, right) = map(self.value);
        let shared = DataRetention(self.retention.0.clone());
        (
            Retained {
                historical: self.historical,
                value: left,
                retention: shared,
            },
            Retained {
                historical: self.historical,
                value: right,
                retention: self.retention,
            },
        )
    }
    pub fn zip<U>(self, other: Retained<U>) -> Retained<(T, U)> {
        Retained {
            historical: self.historical && other.historical,
            value: (self.value, other.value),
            retention: self.retention.merge(other.retention),
        }
    }
    pub(crate) fn from_record(value: T, mut retention: ReadLease) -> Self {
        retention.transfer_to_native();
        Self {
            historical: false,
            value,
            retention: DataRetention(vec![Arc::new(retention)]),
        }
    }
    pub fn from_parts(value: T, retention: DataRetention) -> Self {
        Self {
            historical: false,
            value,
            retention,
        }
    }
    pub fn into_parts(self) -> (T, DataRetention) {
        (self.value, self.retention)
    }
}

impl Retained<velune_conversation::NativeReadState> {
    /// Share the charge for an already admitted receipt when publishing it to another projection.
    pub fn share_read_state(&self) -> Self {
        Self {
            historical: self.historical,
            value: self.value.clone(),
            retention: self.retention.shared(),
        }
    }
}

impl Retained<Value> {
    pub(crate) fn mark_historical(&mut self) {
        self.historical = true;
    }

    pub(crate) fn is_historical(&self) -> bool {
        self.historical
    }

    pub(crate) fn settle_history_page(&mut self) {
        let [lease] = self.retention.0.as_mut_slice() else {
            return;
        };
        if let Some(lease) = Arc::get_mut(lease) {
            lease.settle_history_page(
                RECORD_BASE.saturating_add(history_projection_cost(&self.value)),
            );
        }
    }
}

fn history_projection_cost(value: &Value) -> usize {
    match value {
        Value::String(text) => 256usize.saturating_add(text.capacity().saturating_mul(8)),
        Value::Array(values) => values.iter().map(history_projection_cost).fold(
            1024usize.saturating_add(values.capacity().saturating_mul(256)),
            usize::saturating_add,
        ),
        Value::Object(values) => values.iter().fold(1024usize, |n, (key, value)| {
            n.saturating_add(1024)
                .saturating_add(key.capacity().saturating_mul(2))
                .saturating_add(history_projection_cost(value))
        }),
        _ => 64,
    }
}

pub(crate) struct ReadRecord {
    pub(crate) value: Value,
    pub(crate) lease: ReadLease,
}
fn budget_error() -> io::Error {
    io::Error::other("runtime receive resource budget exhausted; record not truncated or replayed")
}

#[derive(Clone, Copy, Default)]
struct Scan {
    quoted: bool,
    escaped: bool,
    atom: bool,
    bytes: usize,
    nodes: usize,
}
impl Scan {
    fn append(mut self, bytes: &[u8]) -> io::Result<Self> {
        self.bytes = self
            .bytes
            .checked_add(bytes.len())
            .ok_or_else(budget_error)?;
        for &byte in bytes {
            if self.quoted {
                if self.escaped {
                    self.escaped = false;
                } else if byte == b'\\' {
                    self.escaped = true;
                } else if byte == b'"' {
                    self.quoted = false;
                }
                continue;
            }
            let node = match byte {
                b'"' => {
                    self.quoted = true;
                    self.atom = false;
                    8192
                }
                b'{' | b'[' => {
                    self.atom = false;
                    16384
                }
                b'}' | b']' | b',' | b':' | b' ' | b'\n' | b'\r' | b'\t' => {
                    self.atom = false;
                    0
                }
                _ if !self.atom => {
                    self.atom = true;
                    2048
                }
                _ => 0,
            };
            self.nodes = self.nodes.checked_add(node).ok_or_else(budget_error)?;
        }
        Ok(self)
    }
    fn cost(self) -> io::Result<usize> {
        self.bytes
            .checked_mul(32)
            .and_then(|n| n.checked_add(self.nodes))
            .and_then(|n| n.checked_add(RECORD_BASE))
            .ok_or_else(budget_error)
    }
}
fn sample(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(&bytes[..bytes.len().min(120)]);
    text.trim().chars().filter(|c| !c.is_control()).collect()
}

pub(crate) fn read_record(
    reader: &mut impl BufRead,
    account: &Arc<ReadAccount>,
) -> io::Result<Option<ReadRecord>> {
    let mut lease = account.lease()?;
    let mut scan = Scan::default();
    let mut bytes = Vec::new();
    loop {
        let input = reader.fill_buf()?;
        if input.is_empty() {
            if bytes.is_empty() {
                return Ok(None);
            }
            break;
        }
        let take = input
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(input.len(), |n| n + 1);
        let next = scan.append(&input[..take])?;
        lease.grow(next.cost()?, next.bytes)?;
        bytes.try_reserve_exact(take).map_err(|_| budget_error())?;
        bytes.extend_from_slice(&input[..take]);
        let terminal = input[take - 1] == b'\n';
        reader.consume(take);
        scan = next;
        if terminal {
            break;
        }
    }
    // Not JSON is the stream's problem, not the budget's: InvalidData lets the
    // caller skip the line while a budget error (ErrorKind::Other) stays fatal.
    let value = serde_json::from_slice(&bytes).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("non-JSON line ({error}): {}", sample(&bytes)),
        )
    })?;
    lease.complete_record();
    Ok(Some(ReadRecord { value, lease }))
}

#[cfg(all(test, unix))]
#[path = "creation_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
#[path = "creation/cold_history_tests.rs"]
mod cold_history_tests;
