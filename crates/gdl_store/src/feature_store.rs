//! SQLite-backed library, history, scheduler and account storage.
//!
//! The schema and migration statements intentionally mirror
//! `gallery_dl_app/feature_store.py`; keep them compatible with existing files.

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::time::{SystemTime, UNIX_EPOCH};

pub const FEATURE_DB: &str = "library.sqlite3";
const SQLITE_MAX_INTEGER: i64 = i64::MAX;

/// A temporary reservation of a due schedule, identified by the timestamps
/// stored in its `next_run_at` and `updated_at` columns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduleClaim {
    pub claimed_at: f64,
    pub retry_at: f64,
}

#[derive(Clone, Copy, Debug)]
pub struct ScheduledRun {
    pub schedule_id: i64,
    pub due_at: f64,
    pub claim: ScheduleClaim,
    pub next_run_at: f64,
}

pub fn _finite_timestamp(value: &Value, field: &str) -> Result<f64, String> {
    let number = value.as_f64().or_else(|| value.as_str()?.parse().ok());
    match number.filter(|v| v.is_finite()) {
        Some(v) => Ok(v),
        None => Err(format!("{field} must be a finite timestamp")),
    }
}

pub fn _nullable_return_code(value: &Value) -> Option<i64> {
    match value {
        Value::Null => None,
        Value::Bool(value) => Some(i64::from(*value)),
        Value::Number(value) => Some(normalize_return_code(
            value
                .as_i64()
                .map(i128::from)
                .or_else(|| value.as_u64().map(i128::from))
                .or_else(|| value.as_f64().map(|v| v as i128))
                .unwrap_or(-1),
        )),
        Value::String(value) => {
            if value.is_empty() {
                None
            } else {
                Some(normalize_return_code(
                    value.trim().parse::<i128>().unwrap_or(-1),
                ))
            }
        }
        _ => Some(-1),
    }
}

fn json_python_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Null => None,
        Value::Bool(flag) => Some(*flag),
        Value::Number(number) => number.as_f64().map(|number| number != 0.0),
        Value::String(text) => Some(gdl_core::safe_bool(Some(text), true)),
        _ => None,
    }
}

fn json_python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(flag) => Some(i64::from(*flag)),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|n| n as i64)),
        Value::String(text) => Some(gdl_core::safe_int(Some(text), i64::MIN, None, None))
            .filter(|number| number != &i64::MIN || text.trim() == i64::MIN.to_string()),
        _ => None,
    }
}

/// `bool(value)` for JSON-shaped Python values.
fn json_python_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|float| float != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => !items.is_empty(),
    }
}

fn json_python_float_text(float: f64) -> String {
    if float.is_nan() {
        return "nan".to_owned();
    }
    if float.is_infinite() {
        return if float > 0.0 { "inf" } else { "-inf" }.to_owned();
    }
    if float != 0.0 && (float.abs() >= 1e16 || float.abs() < 1e-4) {
        let rendered = format!("{float:e}");
        return match rendered.split_once('e') {
            Some((mantissa, exponent)) => {
                let exponent: i32 = exponent.parse().unwrap_or(0);
                format!(
                    "{mantissa}e{}{magnitude:02}",
                    if exponent >= 0 { "+" } else { "-" },
                    magnitude = exponent.abs()
                )
            }
            None => rendered,
        };
    }
    if float.fract() == 0.0 {
        format!("{float:.1}")
    } else {
        float.to_string()
    }
}

fn json_python_repr_string(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(quote);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => {
                let code = c as u32;
                if code <= 0xff {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// Python `repr(value)` for JSON-shaped values.
fn json_python_repr(value: &Value) -> String {
    match value {
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(json_python_repr)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, item)| format!(
                    "{}: {}",
                    json_python_repr_string(key),
                    json_python_repr(item)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(text) => json_python_repr_string(text),
        Value::Null => "None".to_owned(),
        Value::Bool(flag) => if *flag { "True" } else { "False" }.to_owned(),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                integer.to_string()
            } else if let Some(unsigned) = number.as_u64() {
                unsigned.to_string()
            } else {
                json_python_float_text(number.as_f64().unwrap_or(0.0))
            }
        }
    }
}

/// Python `str(value)` for JSON-shaped values.
fn json_python_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => json_python_repr(value),
        other => json_python_repr(other),
    }
}

/// Python `str(value or fallback)` for an optional JSON-shaped value.
fn json_python_text_or(value: Option<&Value>, fallback: &str) -> String {
    match value.filter(|candidate| json_python_truthy(candidate)) {
        Some(candidate) => json_python_text(candidate),
        None => fallback.to_owned(),
    }
}

/// `safe_int(value, 0, 0, SQLITE_MAX_INTEGER)` for history counts.
fn json_history_count(value: Option<&Value>) -> i64 {
    let parsed = value.and_then(|candidate| {
        if let Value::Number(number) = candidate
            && number.is_f64()
            && number.as_f64().is_some_and(|float| !float.is_finite())
        {
            return None;
        }
        json_python_int(candidate)
    });
    parsed.unwrap_or(0).clamp(0, SQLITE_MAX_INTEGER)
}

fn normalize_return_code(value: i128) -> i64 {
    const I32_MIN: i128 = i32::MIN as i128;
    const I32_MAX: i128 = i32::MAX as i128;
    if value > I32_MAX {
        // Modular arithmetic: wrapping is exactly what rem_euclid expects,
        // and a plain `+` would panic on i128::MAX in debug builds.
        (((value.wrapping_add(0x8000_0000)).rem_euclid(0x1_0000_0000)) - 0x8000_0000) as i64
    } else {
        value.max(I32_MIN) as i64
    }
}

pub fn _literal_like_contains(value: &str) -> String {
    format!(
        "%{}%",
        value
            .trim()
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_")
    )
}

pub fn _read_fragment(file: &mut std::fs::File, remaining: &mut usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    if *remaining == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::with_capacity((*remaining).min(4096));
    let mut byte = [0; 1];
    while bytes.len() < (*remaining).min(4097) {
        if file.read(&mut byte)? == 0 {
            break;
        }
        bytes.push(byte[0]);
        if byte[0] == b'\n' {
            break;
        }
    }
    *remaining -= bytes.len();
    Ok(bytes)
}

pub fn _recent_bounded_jsonl_lines(
    path: &Path,
    max_bytes: usize,
    max_chars: usize,
) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let size = file.metadata()?.len() as usize;
    let start = size.saturating_sub(max_bytes);
    let mut remaining = max_bytes;
    if start > 0 {
        file.seek(SeekFrom::Start((start - 1) as u64))?;
        let mut b = [0];
        let boundary = file.read(&mut b)? == 1 && b[0] == b'\n';
        file.seek(SeekFrom::Start(start as u64))?;
        if !boundary {
            while remaining > 0 {
                let fragment = _read_fragment(&mut file, &mut remaining)?;
                if fragment.is_empty() || fragment.ends_with(b"\n") || fragment.ends_with(b"\r") {
                    break;
                }
            }
        }
    }
    let mut lines = Vec::new();
    while remaining > 0 {
        let mut bytes = _read_fragment(&mut file, &mut remaining)?;
        if bytes.is_empty() {
            break;
        }
        if bytes.len() > max_chars {
            while !bytes.is_empty() && !bytes.ends_with(b"\n") && !bytes.ends_with(b"\r") {
                bytes = _read_fragment(&mut file, &mut remaining)?;
            }
            continue;
        }
        lines.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    Ok(lines)
}

#[cfg(test)]
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn json_rows(mut rows: rusqlite::Rows<'_>) -> rusqlite::Result<Vec<Value>> {
    let mut values = Vec::new();
    while let Some(row) = rows.next()? {
        values.push(row_to_json(row)?);
    }
    Ok(values)
}

fn row_to_json(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut out = Map::new();
    for (index, column) in row.as_ref().column_names().enumerate() {
        let value = match row.get_ref(index)? {
            rusqlite::types::ValueRef::Null => Value::Null,
            rusqlite::types::ValueRef::Integer(v) => Value::from(v),
            rusqlite::types::ValueRef::Real(v) => serde_json::Number::from_f64(v)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            rusqlite::types::ValueRef::Text(v) => {
                Value::String(String::from_utf8_lossy(v).into_owned())
            }
            rusqlite::types::ValueRef::Blob(v) => {
                Value::String(String::from_utf8_lossy(v).into_owned())
            }
        };
        out.insert((*column).to_owned(), value);
    }
    Ok(Value::Object(out))
}

/// Connection-per-operation repository. No connection is shared between threads.
pub struct FeatureStore {
    path: PathBuf,
    pub recovered_corrupt_path: Option<PathBuf>,
}

impl FeatureStore {
    pub fn new(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        }
        let mut store = Self {
            path,
            recovered_corrupt_path: None,
        };
        if let Err(error) = store.initialize() {
            let corrupt = matches!(
                error.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
            );
            if !corrupt {
                return Err(error);
            }
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let mut quarantined = store.path.clone();
            let extension = format!("corrupt_{stamp}");
            let mut filename = store.path.file_name().unwrap_or_default().to_os_string();
            filename.push(format!(".{extension}"));
            quarantined.set_file_name(filename);
            std::fs::rename(&store.path, &quarantined)
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
            for suffix in ["-wal", "-shm"] {
                let mut sidecar = store.path.as_os_str().to_os_string();
                sidecar.push(suffix);
                let sidecar = PathBuf::from(sidecar);
                if sidecar.exists() {
                    let mut destination = quarantined.as_os_str().to_os_string();
                    destination.push(suffix);
                    std::fs::rename(sidecar, PathBuf::from(destination))
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                }
            }
            store.recovered_corrupt_path = Some(quarantined);
            store.initialize()?;
        }
        Ok(store)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn connect(&self) -> rusqlite::Result<Connection> {
        let db = Connection::open(&self.path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=10000;")?;
        Ok(db)
    }

    fn initialize(&self) -> rusqlite::Result<()> {
        let mut db = self.connect()?;
        let wal_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0)) {
                Ok(_) => break,
                Err(error)
                    if matches!(
                        error.sqlite_error_code(),
                        Some(
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                    ) && std::time::Instant::now() < wal_deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => return Err(error),
            }
        }
        db.execute_batch("PRAGMA synchronous=NORMAL;")?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch("
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS history (
          id INTEGER PRIMARY KEY AUTOINCREMENT, occurred_at TEXT NOT NULL, status TEXT NOT NULL,
          service TEXT NOT NULL DEFAULT '-', item_id TEXT NOT NULL DEFAULT '-', url TEXT NOT NULL,
          return_code INTEGER, error_type TEXT NOT NULL DEFAULT 'unknown', downloaded INTEGER NOT NULL DEFAULT 0,
          skipped INTEGER NOT NULL DEFAULT 0, message TEXT NOT NULL DEFAULT '');
        CREATE INDEX IF NOT EXISTS idx_history_time ON history(id DESC);
        CREATE INDEX IF NOT EXISTS idx_history_url ON history(url);
        CREATE TABLE IF NOT EXISTS library_entries (
          id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL DEFAULT '', url TEXT NOT NULL UNIQUE,
          command TEXT NOT NULL DEFAULT '', service TEXT NOT NULL DEFAULT '-', tag TEXT NOT NULL DEFAULT '',
          notes TEXT NOT NULL DEFAULT '', output_dir TEXT NOT NULL DEFAULT '', account_profile_id INTEGER,
          enabled INTEGER NOT NULL DEFAULT 1, created_at REAL NOT NULL, updated_at REAL NOT NULL,
          last_run_at REAL, last_status TEXT NOT NULL DEFAULT 'never', last_downloaded INTEGER NOT NULL DEFAULT 0);
        CREATE INDEX IF NOT EXISTS idx_library_service ON library_entries(service);
        CREATE TABLE IF NOT EXISTS runs (
          id INTEGER PRIMARY KEY AUTOINCREMENT, started_at REAL NOT NULL, finished_at REAL, status TEXT NOT NULL,
          source TEXT NOT NULL DEFAULT 'manual', owner_pid INTEGER);
        CREATE INDEX IF NOT EXISTS idx_runs_status ON runs(status);
        CREATE TABLE IF NOT EXISTS run_items (
          run_id INTEGER NOT NULL REFERENCES runs(id) ON DELETE CASCADE, job_index INTEGER NOT NULL,
          command TEXT NOT NULL, url TEXT NOT NULL, tag TEXT NOT NULL DEFAULT '', notes TEXT NOT NULL DEFAULT '',
          status TEXT NOT NULL DEFAULT 'queued', downloaded INTEGER NOT NULL DEFAULT 0, skipped INTEGER NOT NULL DEFAULT 0,
          return_code INTEGER, message TEXT NOT NULL DEFAULT '', updated_at REAL NOT NULL, PRIMARY KEY(run_id, job_index));
        CREATE TABLE IF NOT EXISTS schedules (
          id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, command_text TEXT NOT NULL,
          frequency TEXT NOT NULL DEFAULT 'daily', interval_minutes INTEGER NOT NULL DEFAULT 1440,
          time_of_day TEXT NOT NULL DEFAULT '02:00', weekdays TEXT NOT NULL DEFAULT '0,1,2,3,4,5,6',
          enabled INTEGER NOT NULL DEFAULT 1, account_profile_id INTEGER, next_run_at REAL NOT NULL,
          last_run_at REAL, created_at REAL NOT NULL, updated_at REAL NOT NULL);
        CREATE INDEX IF NOT EXISTS idx_schedule_due ON schedules(enabled, next_run_at);
        CREATE TABLE IF NOT EXISTS account_profiles (
          id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, site TEXT NOT NULL,
          auth_kind TEXT NOT NULL, username TEXT NOT NULL DEFAULT '', cookie_source TEXT NOT NULL DEFAULT '',
          secret_key TEXT NOT NULL DEFAULT 'password', secret_ref TEXT NOT NULL DEFAULT '',
          oauth_instance TEXT NOT NULL DEFAULT '', cache_file TEXT NOT NULL DEFAULT '',
          created_at REAL NOT NULL, updated_at REAL NOT NULL);")?;
        Self::migrate_column(
            &tx,
            "library_entries",
            "command",
            "command TEXT NOT NULL DEFAULT ''",
        )?;
        Self::migrate_column(
            &tx,
            "library_entries",
            "account_profile_id",
            "account_profile_id INTEGER",
        )?;
        Self::migrate_column(
            &tx,
            "library_entries",
            "notes",
            "notes TEXT NOT NULL DEFAULT ''",
        )?;
        Self::migrate_column(&tx, "run_items", "tag", "tag TEXT NOT NULL DEFAULT ''")?;
        Self::migrate_column(&tx, "run_items", "notes", "notes TEXT NOT NULL DEFAULT ''")?;
        Self::migrate_column(&tx, "runs", "owner_pid", "owner_pid INTEGER")?;
        Self::migrate_column(&tx, "runs", "schedule_id", "schedule_id INTEGER")?;
        Self::migrate_column(&tx, "runs", "schedule_due_at", "schedule_due_at REAL")?;
        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_runs_schedule_occurrence
            ON runs(schedule_id, schedule_due_at) WHERE schedule_id IS NOT NULL;",
        )?;
        Self::migrate_column(
            &tx,
            "schedules",
            "account_profile_id",
            "account_profile_id INTEGER",
        )?;
        Self::migrate_column(
            &tx,
            "account_profiles",
            "oauth_instance",
            "oauth_instance TEXT NOT NULL DEFAULT ''",
        )?;
        Self::migrate_column(
            &tx,
            "account_profiles",
            "cache_file",
            "cache_file TEXT NOT NULL DEFAULT ''",
        )?;
        tx.commit()
    }

    fn migrate_column(
        db: &Transaction<'_>,
        table: &str,
        column: &str,
        declaration: &str,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.prepare(&format!("PRAGMA table_info({table})"))?;
        let columns = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for name in columns {
            if name? == column {
                return Ok(());
            }
        }
        db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {declaration}"))
    }

    pub fn list_history(&self, limit: i64, search: &str) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        let limit = limit.clamp(1, 5000);
        let mut stmt = if search.trim().is_empty() {
            db.prepare("SELECT * FROM history ORDER BY id DESC LIMIT ?")?
        } else {
            db.prepare("SELECT * FROM history WHERE url LIKE ? ESCAPE '!' OR service LIKE ? ESCAPE '!' OR status LIKE ? ESCAPE '!' ORDER BY id DESC LIMIT ?")?
        };
        let mut out = if search.trim().is_empty() {
            json_rows(stmt.query([limit])?)?
        } else {
            let escaped = search
                .trim()
                .replace('!', "!!")
                .replace('%', "!%")
                .replace('_', "!_");
            let needle = format!("%{escaped}%");
            json_rows(stmt.query(params![needle, needle, needle, limit])?)?
        };
        out.reverse();
        Ok(out)
    }

    pub fn record_history(&self, record: &Value) -> rusqlite::Result<()> {
        let db = self.connect()?;
        Self::insert_history(&db, record)
    }

    fn insert_history(db: &Connection, record: &Value) -> rusqlite::Result<()> {
        // Mirrors Python: str(record.get(k) or fallback), with a local-time
        // stamp when `time` is missing/falsy (time.strftime local time).
        let occurred_at = match record.get("time").filter(|v| json_python_truthy(v)) {
            Some(value) => json_python_text(value),
            None => gdl_core::local_timestamp_string(),
        };
        let return_code = match record.get("rc") {
            Some(value) => _nullable_return_code(value),
            None => None,
        };
        db.execute("INSERT INTO history(occurred_at,status,service,item_id,url,return_code,error_type,downloaded,skipped,message) VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![occurred_at, json_python_text_or(record.get("status"), "unknown"), json_python_text_or(record.get("service"), "-"), json_python_text_or(record.get("id"), "-"),
            gdl_core::redact_sensitive_text(&json_python_text_or(record.get("url"), "")), return_code,
            json_python_text_or(record.get("error_type"), "unknown"), json_history_count(record.get("downloaded")),
            json_history_count(record.get("skipped")),
            gdl_core::redact_sensitive_text(&json_python_text_or(record.get("message"), ""))])?;
        Ok(())
    }

    pub fn clear_history(&self) -> rusqlite::Result<()> {
        self.connect()?.execute("DELETE FROM history", [])?;
        Ok(())
    }

    pub fn meta(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.connect()?
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.connect()?.execute("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key,value])?;
        Ok(())
    }

    pub fn add_library_entry(&self, values: &Value) -> rusqlite::Result<i64> {
        let mut ids = self.add_library_entries(std::slice::from_ref(values))?;
        Ok(ids.remove(0))
    }

    pub fn _add_library_entry(&self, values: &Value) -> rusqlite::Result<i64> {
        self.add_library_entry(values)
    }

    pub fn add_library_entries(&self, entries: &[Value]) -> rusqlite::Result<Vec<i64>> {
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        let mut ids = Vec::new();
        for entry in entries {
            let url = entry["url"].as_str().unwrap_or("").trim();
            let title = gdl_core::redact_sensitive_text(entry["title"].as_str().unwrap_or(""));
            let command = gdl_core::redact_sensitive_text(entry["command"].as_str().unwrap_or(""));
            let tag = gdl_core::redact_sensitive_text(entry["tag"].as_str().unwrap_or(""));
            let notes = gdl_core::redact_sensitive_text(entry["notes"].as_str().unwrap_or(""));
            let output_dir =
                gdl_core::redact_sensitive_text(entry["output_dir"].as_str().unwrap_or(""));
            let url = gdl_core::redact_sensitive_text(url);
            let service = entry["service"].as_str().unwrap_or("-");
            let service = if service.is_empty() { "-" } else { service };
            tx.execute("INSERT INTO library_entries(title,url,command,service,tag,notes,output_dir,account_profile_id,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,unixepoch('subsec'),unixepoch('subsec')) ON CONFLICT(url) DO UPDATE SET title=CASE WHEN excluded.title='' THEN title ELSE excluded.title END, command=CASE WHEN excluded.command='' THEN command ELSE excluded.command END, service=excluded.service, tag=CASE WHEN excluded.tag='' THEN tag ELSE excluded.tag END, notes=CASE WHEN excluded.notes='' THEN notes ELSE excluded.notes END, output_dir=CASE WHEN excluded.output_dir='' THEN output_dir ELSE excluded.output_dir END, account_profile_id=COALESCE(excluded.account_profile_id,account_profile_id),updated_at=unixepoch('subsec')", params![title,url,command,service,tag,notes,output_dir,entry["account_profile_id"].as_i64()])?;
            ids.push(
                tx.query_row("SELECT id FROM library_entries WHERE url=?1", [url], |r| {
                    r.get(0)
                })?,
            );
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn delete_library_entries(&self, ids: &[i64]) -> rusqlite::Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM library_entries WHERE id=?1", [id])?;
        }
        tx.commit()
    }

    pub fn update_library_result(
        &self,
        url: &str,
        status: &str,
        downloaded: i64,
    ) -> rusqlite::Result<()> {
        Self::set_library_result(&self.connect()?, url, status, downloaded)
    }

    fn set_library_result(
        db: &Connection,
        url: &str,
        status: &str,
        downloaded: i64,
    ) -> rusqlite::Result<()> {
        db.execute("UPDATE library_entries SET last_run_at=unixepoch('subsec'),last_status=?1,last_downloaded=?2,updated_at=unixepoch('subsec') WHERE url=?3",params![status,downloaded.max(0),gdl_core::redact_sensitive_text(url)])?;
        Ok(())
    }

    pub fn list_library(&self, search: &str) -> rusqlite::Result<Vec<Value>> {
        self.list_library_search(search)
    }

    pub fn migrate_jsonl_history(&self, source: impl AsRef<Path>) -> rusqlite::Result<usize> {
        let path = source.as_ref();
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => return Ok(0),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(rusqlite::Error::ToSqlConversionFailure(Box::new(error))),
        };
        if self.meta("jsonl_history_migrated")?.as_deref() == Some("1") {
            return Ok(0);
        }
        let lines = _recent_bounded_jsonl_lines(path, 5 * 1024 * 1024, 64 * 1024)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let migrated: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key='jsonl_history_migrated'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if migrated.as_deref() == Some("1") {
            return Ok(0);
        }
        let mut imported = 0;
        for line in lines {
            let Ok(record) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if !record.is_object() || record["url"].is_null() || record["url"].as_str() == Some("")
            {
                continue;
            }
            let text = |key: &str, fallback: &str| {
                record[key]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(fallback)
                    .to_owned()
            };
            let count = |key: &str| {
                record[key]
                    .as_i64()
                    .unwrap_or(0)
                    .clamp(0, SQLITE_MAX_INTEGER)
            };
            let rc = _nullable_return_code(&record["rc"]);
            tx.execute("INSERT INTO history(occurred_at,status,service,item_id,url,return_code,error_type,downloaded,skipped,message) VALUES(?,?,?,?,?,?,?,?,?,?)",
                params![text("time", ""), text("status", "unknown"), text("service", "-"), text("id", "-"),
                gdl_core::redact_sensitive_text(record["url"].as_str().unwrap_or("")), rc,
                text("error_type", "unknown"), count("downloaded"), count("skipped"),
                gdl_core::redact_sensitive_text(&text("message", ""))])?;
            imported += 1;
        }
        tx.execute(
            "INSERT INTO meta(key,value) VALUES('jsonl_history_migrated','1') ON CONFLICT(key) DO UPDATE SET value='1'",
            [],
        )?;
        tx.commit()?;
        Ok(imported)
    }

    pub fn list_library_search(&self, search: &str) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        let mut stmt = if search.trim().is_empty() {
            db.prepare("SELECT * FROM library_entries ORDER BY updated_at DESC, id DESC")?
        } else {
            db.prepare("SELECT * FROM library_entries WHERE title LIKE ? ESCAPE '!' OR url LIKE ? ESCAPE '!' OR service LIKE ? ESCAPE '!' OR tag LIKE ? ESCAPE '!' ORDER BY updated_at DESC, id DESC")?
        };
        if search.trim().is_empty() {
            json_rows(stmt.query([])?)
        } else {
            let needle = _literal_like_contains(search);
            json_rows(stmt.query(params![needle, needle, needle, needle])?)
        }
    }

    pub fn begin_run(
        &self,
        jobs: &[Value],
        indices: &[usize],
        source: &str,
    ) -> rusqlite::Result<i64> {
        self.begin_run_inner(jobs, indices, source, None)
    }

    /// Commit the run record and advancement of its reserved occurrence
    /// together, before callers can launch a download process.
    pub fn begin_scheduled_run(
        &self,
        jobs: &[Value],
        indices: &[usize],
        scheduled: ScheduledRun,
    ) -> rusqlite::Result<i64> {
        self.begin_run_inner(
            jobs,
            indices,
            &format!("schedule:{}", scheduled.schedule_id),
            Some(scheduled),
        )
    }

    fn begin_run_inner(
        &self,
        jobs: &[Value],
        indices: &[usize],
        source: &str,
        scheduled: Option<ScheduledRun>,
    ) -> rusqlite::Result<i64> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = epoch_seconds();
        if let Some(run) = scheduled {
            let changed = tx.execute(
                "UPDATE schedules SET next_run_at=?1,last_run_at=?2,updated_at=?2
                 WHERE id=?3 AND enabled=1 AND next_run_at=?4 AND updated_at=?5
                 AND ?2 < ?4 AND ?1 > ?2",
                params![
                    run.next_run_at,
                    now,
                    run.schedule_id,
                    run.claim.retry_at,
                    run.claim.claimed_at
                ],
            )?;
            if changed == 0 {
                return Err(rusqlite::Error::InvalidParameterName(
                    "Schedule reservation expired or the schedule changed".into(),
                ));
            }
        }
        tx.execute(
            "INSERT INTO runs(started_at,status,source,owner_pid,schedule_id,schedule_due_at)
             VALUES(?,'running',?,?,?,?)",
            params![
                now,
                source,
                std::process::id() as i64,
                scheduled.map(|run| run.schedule_id),
                scheduled.map(|run| run.due_at)
            ],
        )?;
        let id = tx.last_insert_rowid();
        for &index in indices {
            let job = jobs.get(index).ok_or_else(|| {
                rusqlite::Error::InvalidParameterName(format!("job index {index} is out of range"))
            })?;
            let text = |key: &str| job[key].as_str().unwrap_or("");
            tx.execute("INSERT INTO run_items(run_id,job_index,command,url,tag,notes,status,updated_at) VALUES(?,?,?,?,?,?,'queued',?)",
                params![id,index as i64,gdl_core::redact_sensitive_text(text("raw")),gdl_core::redact_sensitive_text(text("url")),gdl_core::redact_sensitive_text(text("tag")),gdl_core::redact_sensitive_text(text("notes")),now])?;
        }
        tx.commit()?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mark_run_item(
        &self,
        run_id: Option<i64>,
        job_index: i64,
        status: &str,
        downloaded: i64,
        skipped: i64,
        return_code: Option<i64>,
        message: &str,
    ) -> rusqlite::Result<()> {
        if let Some(id) = run_id.filter(|id| *id != 0) {
            Self::set_run_item(
                &self.connect()?,
                id,
                job_index,
                status,
                downloaded,
                skipped,
                return_code,
                message,
            )?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn set_run_item(
        db: &Connection,
        id: i64,
        job_index: i64,
        status: &str,
        downloaded: i64,
        skipped: i64,
        return_code: Option<i64>,
        message: &str,
    ) -> rusqlite::Result<()> {
        let updated = db.execute("UPDATE run_items SET status=?,downloaded=?,skipped=?,return_code=?,message=?,updated_at=? WHERE run_id=? AND job_index=?",
            params![status,downloaded.max(0),skipped.max(0),return_code,gdl_core::redact_sensitive_text(message),epoch_seconds(),id,job_index])?;
        if updated != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    pub fn write_job_outcome(
        &self,
        run_id: Option<i64>,
        url: Option<&str>,
        result: &gdl_core::JobResult,
        history: Option<&Value>,
    ) -> rusqlite::Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = run_id.filter(|id| *id != 0) {
            Self::set_run_item(
                &tx,
                id,
                result.idx as i64,
                &result.status,
                result.downloaded as i64,
                result.skipped as i64,
                result.rc.map(i64::from),
                &result.message,
            )?;
        }
        if let Some(history) = history {
            Self::insert_history(&tx, history)?;
        }
        if let Some(url) = url {
            Self::set_library_result(&tx, url, &result.status, result.downloaded as i64)?;
        }
        tx.commit()
    }

    pub fn finish_run(&self, run_id: Option<i64>, status: &str) -> rusqlite::Result<()> {
        if let Some(id) = run_id.filter(|id| *id != 0) {
            Self::set_run_finished(&self.connect()?, id, status)?;
        }
        Ok(())
    }

    fn set_run_finished(db: &Connection, id: i64, status: &str) -> rusqlite::Result<()> {
        let updated = db.execute(
            "UPDATE runs SET status=?1,finished_at=?2 WHERE id=?3 AND status='running'
             AND (?1='start_cancelled' OR NOT EXISTS(
               SELECT 1 FROM run_items WHERE run_id=?3 AND status IN ('queued','running')
             ))",
            params![status, epoch_seconds(), id],
        )?;
        if updated == 0 {
            return Err(rusqlite::Error::InvalidParameterName(
                "Run could not be finalized; its queued items remain available for recovery".into(),
            ));
        }
        Ok(())
    }

    /// Retry a scheduled start that rolled back before workers could take
    /// jobs, provided its schedule is still at the committed revision.
    pub fn fail_run_start(&self, run_id: Option<i64>, retry_at: f64) -> rusqlite::Result<()> {
        let Some(id) = run_id.filter(|id| *id != 0) else {
            return Ok(());
        };
        let retry_at = _finite_timestamp(&Value::from(retry_at), "retry_at")
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::set_run_finished(&tx, id, "start_failed")?;
        tx.execute(
            "UPDATE schedules SET next_run_at=?1,updated_at=?2
             WHERE enabled=1 AND EXISTS (
                SELECT 1 FROM runs WHERE id=?3 AND schedule_id=schedules.id
                AND started_at=schedules.updated_at AND started_at=schedules.last_run_at
             )",
            params![retry_at, epoch_seconds(), id],
        )?;
        tx.commit()
    }

    pub fn interrupted_runs(&self) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        json_rows(db.prepare("SELECT r.id AS run_id,r.started_at,r.owner_pid,i.job_index,i.command,i.url,i.tag,i.notes,i.status FROM runs r JOIN run_items i ON i.run_id=r.id WHERE r.status='running' AND i.status NOT IN ('done','cancelled') ORDER BY r.id,i.job_index")?.query([])?)
    }

    pub fn resolve_interrupted_runs(&self, ids: &[i64]) -> rusqlite::Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        for id in ids
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>()
        {
            tx.execute("UPDATE runs SET status='interrupted',finished_at=? WHERE id=? AND status='running'", params![epoch_seconds(),id])?;
        }
        tx.commit()
    }

    pub fn save_schedule(&self, values: &Value, schedule_id: Option<i64>) -> Result<i64, String> {
        let now = epoch_seconds();
        let text = |key: &str, default: &str| {
            values[key]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .to_owned()
        };
        let command = gdl_core::redact_sensitive_database_text(&text("command_text", ""));
        let next = if values["next_run_at"].is_null() || values["next_run_at"].as_str() == Some("")
        {
            now
        } else {
            _finite_timestamp(&values["next_run_at"], "next_run_at")?
        };
        let enabled = json_python_bool(&values["enabled"]).unwrap_or(true)
            && !command.contains(gdl_core::REDACTED);
        let interval = json_python_int(&values["interval_minutes"])
            .unwrap_or(1440)
            .clamp(1, 10080);
        let account = json_python_int(&values["account_profile_id"]).filter(|id| *id != 0);
        let db = self.connect().map_err(|e| e.to_string())?;
        if let Some(id) = schedule_id.filter(|id| *id != 0) {
            let changed=db.execute("UPDATE schedules SET name=?,command_text=?,frequency=?,interval_minutes=?,time_of_day=?,weekdays=?,enabled=?,account_profile_id=?,next_run_at=?,updated_at=? WHERE id=?", params![text("name","Scheduled download"),command,text("frequency","daily"),interval,text("time_of_day","02:00"),text("weekdays","0,1,2,3,4,5,6"),enabled as i64,account,next,now,id]).map_err(|e|e.to_string())?;
            if changed == 0 {
                return Err("Schedule no longer exists; reload the schedule list".into());
            }
            Ok(id)
        } else {
            db.execute("INSERT INTO schedules(name,command_text,frequency,interval_minutes,time_of_day,weekdays,enabled,account_profile_id,next_run_at,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)", params![text("name","Scheduled download"),command,text("frequency","daily"),interval,text("time_of_day","02:00"),text("weekdays","0,1,2,3,4,5,6"),enabled as i64,account,next,now,now]).map_err(|e|e.to_string())?;
            Ok(db.last_insert_rowid())
        }
    }

    pub fn list_schedules(&self) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        json_rows(
            db.prepare("SELECT * FROM schedules ORDER BY enabled DESC,next_run_at,id")?
                .query([])?,
        )
    }
    pub fn due_schedules(&self, now: Option<f64>) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        json_rows(db.prepare("SELECT * FROM schedules WHERE enabled=1 AND next_run_at<=? ORDER BY next_run_at,id")?.query([now.unwrap_or_else(epoch_seconds)])?)
    }

    pub fn next_due_schedule(&self, now: f64) -> rusqlite::Result<Option<Value>> {
        let db = self.connect()?;
        let mut statement = db.prepare(
            "SELECT * FROM schedules WHERE enabled=1 AND next_run_at<=?
             ORDER BY next_run_at,id LIMIT 1",
        )?;
        let mut rows = statement.query([now])?;
        rows.next()?.map(row_to_json).transpose()
    }
    /// Reserve this exact revision before starting workers. If the process
    /// crashes before starting, the reserved schedule becomes due again.
    pub fn claim_due_schedule(
        &self,
        id: i64,
        expected_due: f64,
        expected_updated: f64,
        claim: ScheduleClaim,
    ) -> rusqlite::Result<bool> {
        let changed = self.connect()?.execute(
            "UPDATE schedules SET next_run_at=?1,updated_at=?2
             WHERE id=?3 AND enabled=1 AND next_run_at=?4 AND updated_at=?5
               AND next_run_at<=?2 AND ?1>?2",
            params![
                claim.retry_at,
                claim.claimed_at,
                id,
                expected_due,
                expected_updated
            ],
        )?;
        Ok(changed == 1)
    }

    /// Complete only the reservation we own. Edits and toggles made by a
    /// different instance after the reservation take precedence.
    pub fn finish_schedule_claim(
        &self,
        id: i64,
        claim: ScheduleClaim,
        next_run_at: f64,
        ran_at: Option<f64>,
        enabled: bool,
    ) -> rusqlite::Result<bool> {
        let next_run_at = _finite_timestamp(&Value::from(next_run_at), "next_run_at")
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
        let changed = self.connect()?.execute(
            "UPDATE schedules
             SET next_run_at=?1,last_run_at=COALESCE(?2,last_run_at),enabled=?3,updated_at=?4
             WHERE id=?5 AND enabled=1 AND next_run_at=?6 AND updated_at=?7",
            params![
                next_run_at,
                ran_at,
                enabled,
                epoch_seconds(),
                id,
                claim.retry_at,
                claim.claimed_at
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn advance_schedule(&self, id: i64, next: f64, ran: Option<f64>) -> rusqlite::Result<()> {
        let n = _finite_timestamp(&Value::from(next), "next_run_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        let r = _finite_timestamp(&Value::from(ran.unwrap_or_else(epoch_seconds)), "ran_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        self.connect()?.execute(
            "UPDATE schedules SET next_run_at=?,last_run_at=?,updated_at=? WHERE id=?",
            params![n, r, epoch_seconds(), id],
        )?;
        Ok(())
    }
    pub fn defer_schedule(&self, id: i64, next: f64) -> rusqlite::Result<()> {
        let n = _finite_timestamp(&Value::from(next), "next_run_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
        let changed = self.connect()?.execute(
            "UPDATE schedules SET next_run_at=?,updated_at=? WHERE id=?",
            params![n, epoch_seconds(), id],
        )?;
        if changed == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }
    pub fn set_schedule_enabled(&self, id: i64, enabled: bool) -> rusqlite::Result<()> {
        let updated = self.connect()?.execute(
            "UPDATE schedules SET enabled=?1,updated_at=?2
             WHERE id=?3 AND (?1=0 OR instr(command_text,?4)=0)",
            params![enabled, epoch_seconds(), id, gdl_core::REDACTED],
        )?;
        if updated == 0 {
            let message = if enabled {
                "Could not enable the schedule. Reload the list and remove any redacted credentials."
            } else {
                "Schedule no longer exists; reload the schedule list."
            };
            return Err(rusqlite::Error::ToSqlConversionFailure(message.into()));
        }
        Ok(())
    }
    pub fn delete_schedules(&self, ids: &[i64]) -> rusqlite::Result<()> {
        let mut db = self.connect()?;
        let tx = db.transaction()?;
        for id in ids {
            tx.execute("DELETE FROM schedules WHERE id=?", [id])?;
        }
        tx.commit()
    }
    pub fn save_account(&self, values: &Value, id: Option<i64>) -> Result<i64, String> {
        let trim = |k: &str, default: &str| {
            values[k]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .trim()
                .to_owned()
        };
        let name = trim("name", "");
        let site = trim("site", "").to_lowercase();
        if name.is_empty() || site.is_empty() {
            return Err("Account name and site are required".into());
        }
        let now = epoch_seconds();
        let auth = trim("auth_kind", "browser");
        let username = values["username"].as_str().unwrap_or("");
        let cookie = values["cookie_source"].as_str().unwrap_or("");
        let sk = trim("secret_key", "password");
        let sr = values["secret_ref"].as_str().unwrap_or("");
        let oauth = trim("oauth_instance", "");
        let cache = trim("cache_file", "");
        let db = self.connect().map_err(|e| e.to_string())?;
        if let Some(id) = id.filter(|v| *v != 0) {
            if db.execute("UPDATE account_profiles SET name=?,site=?,auth_kind=?,username=?,cookie_source=?,secret_key=?,secret_ref=?,oauth_instance=?,cache_file=?,updated_at=? WHERE id=?",params![name,site,auth,username,cookie,sk,sr,oauth,cache,now,id]).map_err(|e|e.to_string())?!=1 {return Err("Account profile no longer exists; reload the account list".into())}
            Ok(id)
        } else {
            db.execute("INSERT INTO account_profiles(name,site,auth_kind,username,cookie_source,secret_key,secret_ref,oauth_instance,cache_file,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?)",params![name,site,auth,username,cookie,sk,sr,oauth,cache,now,now]).map_err(|e|e.to_string())?;
            Ok(db.last_insert_rowid())
        }
    }
    pub fn list_accounts(&self) -> rusqlite::Result<Vec<Value>> {
        let db = self.connect()?;
        json_rows(
            db.prepare("SELECT * FROM account_profiles ORDER BY name COLLATE NOCASE")?
                .query([])?,
        )
    }
    pub fn account(&self, id: Option<i64>) -> rusqlite::Result<Option<Value>> {
        let Some(id) = id.filter(|v| *v != 0) else {
            return Ok(None);
        };
        let db = self.connect()?;
        let mut stmt = db.prepare("SELECT * FROM account_profiles WHERE id=?")?;
        let mut rows = stmt.query([id])?;
        rows.next()?.map(row_to_json).transpose()
    }
    pub fn delete_accounts(&self, ids: &[i64]) -> rusqlite::Result<Vec<String>> {
        let mut unique = ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let marks = std::iter::repeat_n("?", unique.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut db = self.connect()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let refs = {
            let mut st = tx.prepare(&format!(
                "SELECT DISTINCT secret_ref FROM account_profiles
                 WHERE id IN ({marks}) AND secret_ref <> ''"
            ))?;
            st.query_map(rusqlite::params_from_iter(unique.iter()), |r| {
                r.get::<_, String>(0)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let now = epoch_seconds();
        let mut update_params = vec![rusqlite::types::Value::Real(now)];
        update_params.extend(unique.iter().copied().map(rusqlite::types::Value::Integer));
        tx.execute(&format!("UPDATE library_entries SET account_profile_id=NULL,updated_at=? WHERE account_profile_id IN ({marks})"),rusqlite::params_from_iter(update_params.iter()))?;
        let mut update_params = vec![rusqlite::types::Value::Real(now)];
        update_params.extend(unique.iter().copied().map(rusqlite::types::Value::Integer));
        tx.execute(&format!("UPDATE schedules SET account_profile_id=NULL,enabled=0,updated_at=? WHERE account_profile_id IN ({marks})"),rusqlite::params_from_iter(update_params.iter()))?;
        tx.execute(
            &format!("DELETE FROM account_profiles WHERE id IN ({marks})"),
            rusqlite::params_from_iter(unique.iter()),
        )?;
        let mut unused_refs = Vec::new();
        {
            let mut remaining =
                tx.prepare("SELECT EXISTS(SELECT 1 FROM account_profiles WHERE secret_ref=?1)")?;
            for reference in refs {
                if !remaining.query_row([&reference], |row| row.get::<_, bool>(0))? {
                    unused_refs.push(reference);
                }
            }
        }
        tx.commit()?;
        Ok(unused_refs)
    }
}

fn epoch_seconds() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_and_recoverable_run_commit_as_one_occurrence() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("store");
        let now = epoch_seconds();
        let due_at = now - 5.0;
        let id = store
            .save_schedule(
                &serde_json::json!({
                    "command_text": "https://example.com/a", "next_run_at": due_at
                }),
                None,
            )
            .expect("schedule");
        let snapshot = store
            .next_due_schedule(now)
            .expect("check")
            .expect("due schedule");
        let revision = snapshot["updated_at"].as_f64().expect("revision");
        let claim = ScheduleClaim {
            claimed_at: now,
            retry_at: now + 300.0,
        };
        assert!(
            store
                .claim_due_schedule(id, due_at, revision, claim)
                .expect("claim")
        );
        let scheduled = ScheduledRun {
            schedule_id: id,
            due_at,
            claim,
            next_run_at: now + 600.0,
        };
        assert!(store.begin_scheduled_run(&[], &[0], scheduled).is_err());
        let after_failure = store.list_schedules().expect("schedules");
        assert_eq!(after_failure[0]["next_run_at"], claim.retry_at);
        assert!(
            store
                .interrupted_runs()
                .expect("recovery records")
                .is_empty()
        );
        let jobs =
            [serde_json::json!({"raw": "https://example.com/a", "url": "https://example.com/a"})];
        let run_id = store
            .begin_scheduled_run(&jobs, &[0], scheduled)
            .expect("atomic start");
        let reopened = FeatureStore::new(&path).expect("reopen after start");
        assert!(
            reopened
                .begin_scheduled_run(&jobs, &[0], scheduled)
                .is_err()
        );
        assert!(
            reopened
                .next_due_schedule(now + 350.0)
                .expect("poll")
                .is_none()
        );
        let rows = reopened.interrupted_runs().expect("recovery records");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["run_id"], run_id);
        assert!(reopened.finish_run(Some(run_id), "finished").is_err());
        reopened
            .mark_run_item(Some(run_id), 0, "failed", 0, 0, Some(-1), "")
            .expect("settle");
        reopened
            .fail_run_start(Some(run_id), claim.retry_at)
            .expect("retry unlaunched run");
        assert!(
            reopened
                .next_due_schedule(now + 350.0)
                .expect("retry poll")
                .is_some()
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn job_outcome_rolls_back_history_if_run_item_cannot_be_written() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("store");
        let jobs = [serde_json::json!({"url": "https://example.com/a"})];
        let id = store.begin_run(&jobs, &[0], "manual").expect("run");
        let record = serde_json::json!({"url":"https://example.com/a","status":"done"});
        let absent = gdl_core::JobResult::new(1, "done");
        assert!(
            store
                .write_job_outcome(
                    Some(id),
                    Some("https://example.com/a"),
                    &absent,
                    Some(&record)
                )
                .is_err()
        );
        assert!(store.list_history(10, "").expect("history").is_empty());
        let result = gdl_core::JobResult::new(0, "done");
        store
            .write_job_outcome(Some(id), None, &result, Some(&record))
            .expect("complete item");
        store.finish_run(Some(id), "finished").expect("finalize");
        assert_eq!(store.list_history(10, "").expect("history").len(), 1);
        assert!(store.interrupted_runs().expect("recovery").is_empty());
        let _ = std::fs::remove_file(path);
    }

    fn temp_db() -> PathBuf {
        // The timestamp alone can repeat within one clock tick, which made
        // parallel tests share (and corrupt) the same database file.
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "gdl-feature-{}-{}-{}.sqlite3",
            std::process::id(),
            now(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn creates_python_compatible_schema() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let rows = store.list_history(5, "").expect("query");
        assert!(rows.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn feature_db_is_a_filename_under_python_app_data_directory() {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .expect("home");
        let expected = home
            .join(".gallery_dl_gui_dashboard")
            .join("library.sqlite3");
        assert_eq!(
            gdl_core::app_data_dir().expect("app data").join(FEATURE_DB),
            expected
        );
    }

    #[test]
    fn corrupt_database_is_quarantined_with_sidecars_and_reinitialized() {
        let path = temp_db();
        std::fs::write(&path, b"not a sqlite database").expect("corrupt fixture");
        let mut wal = path.as_os_str().to_os_string();
        wal.push("-wal");
        std::fs::write(PathBuf::from(wal), b"wal").expect("wal fixture");
        let store = FeatureStore::new(&path).expect("recovery");
        let recovered = store
            .recovered_corrupt_path
            .as_ref()
            .expect("recovered path");
        assert!(recovered.exists());
        assert!(
            store
                .list_history(1, "")
                .expect("fresh database")
                .is_empty()
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(recovered);
        let mut quarantined_wal = recovered.as_os_str().to_os_string();
        quarantined_wal.push("-wal");
        let _ = std::fs::remove_file(PathBuf::from(quarantined_wal));
    }

    #[test]
    fn library_redacts_each_text_field_and_begin_run_rejects_missing_index() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let secret = "gallery-dl --password secret https://example.com/a";
        store.add_library_entry(&serde_json::json!({"url":"https://example.com/a", "title":secret, "command":secret, "tag":secret, "notes":secret, "output_dir":secret})).expect("insert");
        let rows = store.list_library("").expect("list");
        for field in ["title", "command", "tag", "notes", "output_dir"] {
            assert!(
                !rows[0][field].as_str().unwrap_or("").contains("secret"),
                "{field}"
            );
        }
        assert!(store.begin_run(&[], &[0], "manual").is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn nullable_return_codes_match_python_coercion() {
        assert_eq!(_nullable_return_code(&serde_json::json!("5")), Some(5));
        assert_eq!(_nullable_return_code(&serde_json::json!(true)), Some(1));
        assert_eq!(_nullable_return_code(&serde_json::json!("")), None);
        assert_eq!(
            _nullable_return_code(&serde_json::json!({"invalid":true})),
            Some(-1)
        );
        assert_eq!(
            _nullable_return_code(&serde_json::json!(3221225786_i64)),
            Some(-1073741510)
        );
    }

    #[test]
    fn redacted_schedule_is_saved_disabled() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        store.save_schedule(&serde_json::json!({"command_text":"gallery-dl --password secret https://x", "enabled":true}), None).expect("save");
        let schedule = &store.list_schedules().expect("list")[0];
        assert_eq!(schedule["enabled"], 0);
        let id = schedule["id"].as_i64().expect("schedule id");
        assert!(store.set_schedule_enabled(id, true).is_err());
        assert!(
            schedule["command_text"]
                .as_str()
                .unwrap_or("")
                .contains(gdl_core::REDACTED)
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn only_one_connection_can_claim_a_due_schedule_revision() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("store");
        let id = store
            .save_schedule(
                &serde_json::json!({"command_text":"https://example.com/a","next_run_at":10}),
                None,
            )
            .expect("schedule");
        let snapshot = &store.due_schedules(Some(20.0)).expect("due")[0];
        let revision = _finite_timestamp(&snapshot["updated_at"], "updated_at").expect("revision");
        let claim = ScheduleClaim {
            claimed_at: 20.0,
            retry_at: 320.0,
        };
        let competing = ScheduleClaim {
            claimed_at: 21.0,
            retry_at: 321.0,
        };
        let other = FeatureStore::new(&path).expect("second store");
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                store
                    .claim_due_schedule(id, 10.0, revision, claim)
                    .expect("first claim")
            });
            let second = scope.spawn(|| {
                other
                    .claim_due_schedule(id, 10.0, revision, competing)
                    .expect("second claim")
            });
            (
                first.join().expect("first thread"),
                second.join().expect("second thread"),
            )
        });
        assert_ne!(first, second);
        let winner = if first { claim } else { competing };
        assert!(
            store
                .due_schedules(Some(winner.retry_at - 1.0))
                .expect("before lease expires")
                .is_empty()
        );
        assert_eq!(
            store
                .due_schedules(Some(winner.retry_at))
                .expect("after lease expires")
                .len(),
            1
        );
        store
            .save_schedule(
                &serde_json::json!({"command_text":"https://example.com/edit","next_run_at":900}),
                Some(id),
            )
            .expect("edit schedule");
        assert!(
            !store
                .finish_schedule_claim(id, winner, 600.0, Some(23.0), true)
                .expect("complete stale claim")
        );
        let edited = &store.list_schedules().expect("saved schedule")[0];
        assert_eq!(edited["command_text"], "https://example.com/edit");
        assert_eq!(edited["next_run_at"].as_f64(), Some(900.0));
        assert!(edited["last_run_at"].is_null());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn save_schedule_matches_python_coercions_and_redacts_each_line() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let id = store.save_schedule(&serde_json::json!({
            "name": "test", "enabled": "false", "interval_minutes": "60",
            "account_profile_id": "5",
            "command_text": "gallery-dl --password \"my super secret passphrase\n# second line"
        }), None).expect("save");
        let row = store
            .list_schedules()
            .expect("list")
            .into_iter()
            .find(|row| row["id"] == id)
            .expect("saved schedule");
        assert_eq!(row["enabled"], 0);
        assert_eq!(row["interval_minutes"], 60);
        assert_eq!(row["account_profile_id"], 5);
        assert!(
            !row["command_text"]
                .as_str()
                .unwrap_or("")
                .contains("super secret")
        );
        store
            .save_schedule(
                &serde_json::json!({
                    "name": "test", "enabled": 0, "interval_minutes": 60.9,
                    "account_profile_id": 0,
                    "command_text": "gallery-dl --password \"another secret value\n# following"
                }),
                Some(id),
            )
            .expect("update");
        let updated = store
            .list_schedules()
            .expect("list updated")
            .into_iter()
            .find(|row| row["id"] == id)
            .expect("updated schedule");
        assert_eq!(updated["enabled"], 0);
        assert_eq!(updated["interval_minutes"], 60);
        assert!(updated["account_profile_id"].is_null());
        assert!(
            !updated["command_text"]
                .as_str()
                .unwrap_or("")
                .contains("another secret")
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn delete_accounts_handles_rowids_above_exact_float_range() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let id = 9_007_199_254_740_993_i64;
        let db = Connection::open(&path).expect("database");
        db.execute("INSERT INTO account_profiles(id,name,site,auth_kind,created_at,updated_at) VALUES(?1,'A','x','browser',0,0)", [id]).expect("account");
        db.execute("INSERT INTO schedules(name,command_text,enabled,account_profile_id,next_run_at,created_at,updated_at) VALUES('s','x',1,?1,0,0,0)", [id]).expect("schedule");
        db.execute(
            "INSERT INTO library_entries(url,account_profile_id,created_at,updated_at) VALUES('https://x',?1,0,0)",
            [id],
        )
        .expect("entry");
        store.delete_accounts(&[id]).expect("delete");
        let schedule: (Option<i64>, i64) = db
            .query_row(
                "SELECT account_profile_id,enabled FROM schedules",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("schedule row");
        let account: Option<i64> = db
            .query_row(
                "SELECT account_profile_id FROM library_entries",
                [],
                |row| row.get(0),
            )
            .expect("entry row");
        assert_eq!(schedule, (None, 0));
        assert_eq!(account, None);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn management_store_round_trips_library_runs_schedules_and_accounts() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let account_id = store
            .save_account(
                &serde_json::json!({"name":"A","site":"PIXIV","auth_kind":"browser"}),
                None,
            )
            .expect("save account");
        assert_eq!(
            store
                .account(Some(account_id))
                .expect("account")
                .expect("present")["site"],
            "pixiv"
        );
        assert_eq!(store.list_accounts().expect("accounts").len(), 1);
        let entry =
            serde_json::json!({"url":"https://example.org/a","title":"Art","tag":"favorite"});
        let entry_id = store.add_library_entry(&entry).expect("library insert");
        assert_eq!(store.list_library("favor").expect("search").len(), 1);
        assert_eq!(store.delete_library_entries(&[entry_id]), Ok(()));
        let job = serde_json::json!({"raw":"https://example.org/a","url":"https://example.org/a","tag":"","notes":""});
        let run = store.begin_run(&[job], &[0], "manual").expect("run");
        store
            .mark_run_item(Some(run), 0, "done", 1, 0, Some(0), "")
            .expect("mark");
        assert!(store.interrupted_runs().expect("recovery").is_empty());
        store.finish_run(Some(run), "finished").expect("finish");
        let schedule = store
            .save_schedule(
                &serde_json::json!({"command_text":"https://example.org/a","enabled":true}),
                None,
            )
            .expect("schedule");
        store
            .set_schedule_enabled(schedule, false)
            .expect("disable");
        store
            .defer_schedule(schedule, epoch_seconds() + 60.0)
            .expect("defer");
        store
            .advance_schedule(schedule, epoch_seconds() + 120.0, None)
            .expect("advance");
        assert!(
            store
                .due_schedules(Some(epoch_seconds()))
                .expect("due")
                .is_empty()
        );
        store
            .delete_schedules(&[schedule])
            .expect("delete schedule");
        assert!(store.list_schedules().expect("schedules").is_empty());
        assert_eq!(
            store
                .delete_accounts(&[account_id])
                .expect("delete account")
                .len(),
            0
        );
        assert!(
            store
                .account(Some(account_id))
                .expect("missing account")
                .is_none()
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn jsonl_history_migration_is_once_and_tolerates_bad_lines() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let source = path.with_extension("jsonl");
        assert_eq!(
            store.migrate_jsonl_history(&source).expect("absent source"),
            0
        );
        assert_eq!(
            store
                .meta("jsonl_history_migrated")
                .expect("migration marker"),
            None
        );
        std::fs::write(&source, "{\"url\":\"https://example.org/a\"}\nnot-json\n").expect("source");
        assert_eq!(store.migrate_jsonl_history(&source).expect("migrate"), 1);
        assert_eq!(store.migrate_jsonl_history(&source).expect("once"), 0);
        assert_eq!(store.list_history(10, "").expect("history").len(), 1);
        let _ = std::fs::remove_file(source);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn deleting_one_account_keeps_references_used_by_other_profiles() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let mut profile = serde_json::json!({
            "name": "first", "site": "pixiv", "secret_ref": "account:shared"
        });
        let first = store.save_account(&profile, None).expect("first profile");
        profile["name"] = serde_json::json!("second");
        let second = store.save_account(&profile, None).expect("second profile");
        assert!(
            store
                .delete_accounts(&[first])
                .expect("delete first")
                .is_empty()
        );
        assert_eq!(
            store.delete_accounts(&[second]).expect("delete last"),
            ["account:shared"]
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn batch_deletion_rolls_back_if_a_later_row_fails() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let db = store.connect().expect("connection");
        db.execute_batch(
            "INSERT INTO library_entries(id,url,created_at,updated_at)
             VALUES(1,'https://example.com/a',1,1),(2,'https://example.com/b',1,1);
             INSERT INTO schedules(id,name,command_text,next_run_at,created_at,updated_at)
             VALUES(1,'first','https://example.com/a',1,1,1),
                   (2,'second','https://example.com/b',1,1,1);
             CREATE TRIGGER reject_library_delete BEFORE DELETE ON library_entries
             WHEN old.id=2 BEGIN SELECT RAISE(ABORT,'blocked'); END;
             CREATE TRIGGER reject_schedule_delete BEFORE DELETE ON schedules
             WHEN old.id=2 BEGIN SELECT RAISE(ABORT,'blocked'); END;",
        )
        .expect("fixture");
        assert!(store.delete_library_entries(&[1, 2]).is_err());
        assert!(store.delete_schedules(&[1, 2]).is_err());
        assert_eq!(store.list_library("").expect("library").len(), 2);
        assert_eq!(store.list_schedules().expect("schedules").len(), 2);
        drop(db);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_legacy_database_initialization_is_serialized() {
        let path = temp_db();
        let conn = Connection::open(&path).expect("legacy database");
        conn.execute_batch("CREATE TABLE library_entries(id INTEGER PRIMARY KEY, url TEXT, service TEXT); CREATE TABLE run_items(run_id INTEGER, job_index INTEGER, command TEXT, url TEXT, status TEXT, downloaded INTEGER, skipped INTEGER, return_code INTEGER, message TEXT, updated_at REAL, PRIMARY KEY(run_id, job_index)); CREATE TABLE runs(id INTEGER PRIMARY KEY, started_at REAL, finished_at REAL, status TEXT, source TEXT); CREATE TABLE schedules(id INTEGER PRIMARY KEY, name TEXT, command_text TEXT, frequency TEXT, interval_minutes INTEGER, time_of_day TEXT, weekdays TEXT, enabled INTEGER, next_run_at REAL, last_run_at REAL, created_at REAL, updated_at REAL); CREATE TABLE account_profiles(id INTEGER PRIMARY KEY, name TEXT, site TEXT, auth_kind TEXT, username TEXT, cookie_source TEXT, secret_key TEXT, secret_ref TEXT, created_at REAL, updated_at REAL);").expect("legacy schema");
        drop(conn);
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    FeatureStore::new(path)
                })
            })
            .collect();
        for thread in threads {
            let result = thread.join().expect("initializer thread");
            if let Err(error) = result {
                panic!("database initialization failed: {error}");
            }
        }
        let store = FeatureStore::new(&path).expect("migrated db");
        let columns: Vec<String> = store
            .connect()
            .expect("connect")
            .prepare("PRAGMA table_info(library_entries)")
            .expect("columns stmt")
            .query_map([], |row| row.get(1))
            .expect("columns query")
            .filter_map(Result::ok)
            .collect();
        assert!(columns.iter().any(|column| column == "command"));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn concurrent_jsonl_history_migration_imports_once() {
        let path = temp_db();
        let store = FeatureStore::new(&path).expect("initialize");
        let source = path.with_extension("jsonl");
        std::fs::write(&source, "{\"url\":\"https://example.org/concurrent\"}\n").expect("source");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                let source = source.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    FeatureStore::new(path).and_then(|store| store.migrate_jsonl_history(source))
                })
            })
            .collect();
        for thread in threads {
            assert!(thread.join().expect("migration thread").is_ok());
        }
        assert_eq!(store.list_history(20, "").expect("history").len(), 1);
        let _ = std::fs::remove_file(source);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reads_database_created_by_original_python_script() {
        let path = temp_db();
        let python = if cfg!(windows) { "python" } else { "python3" };
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap_or_else(|| Path::new("."))
            .join("old");
        // The legacy package initializer imports Qt. Load the actual storage
        // module and its relative imports without initializing the GUI.
        let script = r#"
import sys
from pathlib import Path
from types import ModuleType

package = ModuleType('gallery_dl_app')
package.__path__ = [str(Path(sys.argv[1]) / 'gallery_dl_app')]
sys.modules[package.__name__] = package
from gallery_dl_app.feature_store import FeatureStore

store = FeatureStore(sys.argv[2])
store.record_history({'time': 'now', 'status': 'done', 'url': 'https://example.org/x'})
"#;
        let result = std::process::Command::new(python)
            .args(["-I", "-c", script])
            .arg(root)
            .arg(&path)
            .status();
        if result.is_err() {
            return;
        }
        assert!(result.expect("python status").success());
        let store = FeatureStore::new(&path).expect("open Python db");
        assert_eq!(
            store.list_history(10, "").expect("history")[0]["url"],
            "https://example.org/x"
        );
        let _ = std::fs::remove_file(path);
    }
}
