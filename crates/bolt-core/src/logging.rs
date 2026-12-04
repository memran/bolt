use crate::config::{LogFormat, LoggingSection};
use crate::filesystem::AppFilesystem;
use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::{Map, Number, Value as JsonValue};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context as LayerContext, SubscriberExt};
use tracing_subscriber::{EnvFilter, Layer, Registry};

static INIT: OnceLock<Result<(), String>> = OnceLock::new();

pub fn init(root: impl AsRef<Path>, config: Option<&LoggingSection>) -> Result<()> {
    let root = root.as_ref().to_path_buf();
    let config = config.cloned().unwrap_or_default();
    let result = INIT.get_or_init(|| init_impl(&root, config).map_err(|err| err.to_string()));
    result
        .as_ref()
        .map_err(|err| anyhow::anyhow!(err.clone()))
        .map(|_| ())
}

fn init_impl(root: &Path, config: LoggingSection) -> Result<()> {
    let fs = AppFilesystem::new(root);
    fs.ensure_dir("storage/logs")
        .context("create log directory")?;

    let file_writer = RotatingFileWriter::new(fs, &config.file, config.rotate_max_bytes)
        .context("open rotating log file")?;

    let filter = EnvFilter::try_new(&config.filter)
        .with_context(|| format!("parse logging filter {}", config.filter))?;

    let subscriber = Registry::default().with(filter).with(BoltLoggerLayer::new(
        config.format,
        config.redact,
        file_writer,
    ));

    if tracing::subscriber::set_global_default(subscriber).is_err() {
        return Ok(());
    }

    Ok(())
}

struct BoltLoggerLayer {
    format: LogFormat,
    redact: Vec<String>,
    file: Mutex<RotatingFileWriter>,
    console: Mutex<()>,
}

impl BoltLoggerLayer {
    fn new(format: LogFormat, redact: Vec<String>, file_writer: RotatingFileWriter) -> Self {
        Self {
            format,
            redact,
            file: Mutex::new(file_writer),
            console: Mutex::new(()),
        }
    }
}

impl<S> Layer<S> for BoltLoggerLayer
where
    S: Subscriber,
{
    fn on_event(&self, event: &Event<'_>, _ctx: LayerContext<'_, S>) {
        let record = LogRecord::from_event(event, &self.redact);
        let line = format_record(&record, &self.format);
        let _ = self.write_console(&line);
        let _ = self.write_file(&line);
    }
}

impl BoltLoggerLayer {
    fn write_console(&self, line: &str) -> io::Result<()> {
        let _guard = self.console.lock().ok();
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{line}")
    }

    fn write_file(&self, line: &str) -> io::Result<()> {
        let mut writer = self.file.lock().expect("log file lock");
        writeln!(&mut *writer, "{line}")
    }
}

#[derive(Debug, Clone)]
struct LogRecord {
    timestamp: String,
    level: String,
    target: String,
    message: String,
    context: Option<JsonValue>,
    fields: BTreeMap<String, JsonValue>,
}

impl LogRecord {
    fn from_event(event: &Event<'_>, redact: &[String]) -> Self {
        let metadata = event.metadata();
        let mut visitor = EventVisitor::default();
        event.record(&mut visitor);

        let mut fields = visitor.fields;
        let message = fields
            .remove("message")
            .map(|value| render_value(&value))
            .unwrap_or_default();
        let context = fields
            .remove("context")
            .and_then(|value| parse_context(value));

        let mut record = Self {
            timestamp: Utc::now().to_rfc3339(),
            level: metadata.level().as_str().to_uppercase(),
            target: metadata.target().to_string(),
            message,
            context,
            fields,
        };
        redact_record(&mut record, redact);
        record
    }
}

#[derive(Default)]
struct EventVisitor {
    fields: BTreeMap<String, JsonValue>,
}

impl tracing::field::Visit for EventVisitor {
    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.fields
            .insert(field.name().to_string(), JsonValue::Number(value.into()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.fields
            .insert(field.name().to_string(), JsonValue::Number(value.into()));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.fields
            .insert(field.name().to_string(), JsonValue::Bool(value));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.fields.insert(
            field.name().to_string(),
            JsonValue::String(value.to_string()),
        );
    }

    fn record_f64(&mut self, field: &tracing::field::Field, value: f64) {
        let number = Number::from_f64(value).unwrap_or_else(|| Number::from(0));
        self.fields
            .insert(field.name().to_string(), JsonValue::Number(number));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        let raw = format!("{value:?}");
        self.fields.insert(
            field.name().to_string(),
            JsonValue::String(normalize_debug_text(&raw)),
        );
    }
}

fn normalize_debug_text(raw: &str) -> String {
    if raw.starts_with('"') && raw.ends_with('"') {
        serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.to_string())
    } else {
        raw.to_string()
    }
}

fn parse_context(value: JsonValue) -> Option<JsonValue> {
    match value {
        JsonValue::String(text) => {
            let trimmed = text.trim();
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                serde_json::from_str::<JsonValue>(trimmed).ok()
            } else {
                Some(JsonValue::String(text))
            }
        }
        other => Some(other),
    }
}

fn redact_record(record: &mut LogRecord, redact: &[String]) {
    record.message = redact_message(&record.message, redact);
    if let Some(context) = record.context.as_mut() {
        redact_value(context, redact);
    }

    for (key, value) in &mut record.fields {
        if is_sensitive_key(key, redact) {
            *value = JsonValue::String("***".into());
        } else {
            redact_value(value, redact);
        }
    }
}

fn redact_message(message: &str, redact: &[String]) -> String {
    message
        .split('\n')
        .map(|line| redact_line(line, redact))
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_line(line: &str, redact: &[String]) -> String {
    let mut out = String::new();
    let mut rest = line;
    loop {
        let Some((key_start, separator, value_start)) = sensitive_assignment(rest, redact) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..value_start]);
        let key = &rest[key_start..separator];
        let mask_to_end =
            rest[separator..value_start].contains(':') && is_header_like_secret(key, redact);
        let tail = &rest[value_start..];
        let end = if mask_to_end {
            tail.len()
        } else {
            tail.find(|ch: char| ch.is_whitespace() || matches!(ch, ',' | ';' | '"' | '\''))
                .unwrap_or(tail.len())
        };
        out.push_str("***");
        rest = &tail[end..];
    }
    out
}

fn sensitive_assignment(line: &str, redact: &[String]) -> Option<(usize, usize, usize)> {
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if !(bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'-')) {
            index += 1;
            continue;
        }
        let key_start = index;
        while index < bytes.len()
            && (bytes[index].is_ascii_alphanumeric() || matches!(bytes[index], b'_' | b'-'))
        {
            index += 1;
        }
        let key_end = index;
        let mut separator = index;
        while separator < bytes.len() && bytes[separator].is_ascii_whitespace() {
            separator += 1;
        }
        if separator < bytes.len() && matches!(bytes[separator], b'=' | b':') {
            let key = &line[key_start..key_end];
            if is_sensitive_key(key, redact) {
                let mut value_start = separator + 1;
                while value_start < bytes.len() && bytes[value_start].is_ascii_whitespace() {
                    value_start += 1;
                }
                return Some((key_start, separator, value_start));
            }
        }
    }
    None
}

fn is_header_like_secret(key: &str, redact: &[String]) -> bool {
    let normalized = normalize_key(key);
    redact.iter().any(|candidate| {
        let candidate = normalize_key(candidate);
        candidate == "authorization"
            || candidate == "cookie"
            || candidate == "setcookie"
            || candidate == "session"
            || (candidate.len() >= 4 && normalized.contains(&candidate))
    })
}

fn redact_value(value: &mut JsonValue, redact: &[String]) {
    match value {
        JsonValue::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                if let Some(entry) = map.get_mut(&key) {
                    if is_sensitive_key(&key, redact) {
                        *entry = JsonValue::String("***".into());
                    } else {
                        redact_value(entry, redact);
                    }
                }
            }
        }
        JsonValue::Array(items) => {
            for item in items {
                redact_value(item, redact);
            }
        }
        _ => {}
    }
}

fn is_sensitive_key(key: &str, redact: &[String]) -> bool {
    let normalized = normalize_key(key);
    redact.iter().any(|candidate| {
        let candidate = normalize_key(candidate);
        candidate.len() >= 3 && (normalized == candidate || normalized.contains(&candidate))
    })
}

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|c| *c != '_' && *c != '-' && !c.is_whitespace())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn format_record(record: &LogRecord, format: &LogFormat) -> String {
    match format {
        LogFormat::Plain => format_plain(record),
        LogFormat::Json => format_json(record),
        LogFormat::Csv => format_csv(record),
        LogFormat::KeyValue => format_key_value(record),
        LogFormat::Clf => format_clf(record),
    }
}

fn format_plain(record: &LogRecord) -> String {
    let mut out = format!(
        "{} {} {} {}",
        record.timestamp, record.level, record.target, record.message
    );
    if let Some(context) = &record.context {
        out.push_str(" context=");
        out.push_str(&render_json(context));
    }
    if !record.fields.is_empty() {
        out.push(' ');
        out.push_str(
            &record
                .fields
                .iter()
                .map(|(key, value)| format!("{key}={}", render_value(value)))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    out
}

fn format_json(record: &LogRecord) -> String {
    let mut object = Map::new();
    object.insert(
        "timestamp".into(),
        JsonValue::String(record.timestamp.clone()),
    );
    object.insert("level".into(), JsonValue::String(record.level.clone()));
    object.insert("target".into(), JsonValue::String(record.target.clone()));
    object.insert("message".into(), JsonValue::String(record.message.clone()));
    if let Some(context) = &record.context {
        object.insert("context".into(), context.clone());
    }
    if !record.fields.is_empty() {
        object.insert(
            "fields".into(),
            JsonValue::Object(
                record
                    .fields
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
            ),
        );
    }
    serde_json::to_string(&JsonValue::Object(object)).unwrap_or_else(|_| "{}".into())
}

fn format_csv(record: &LogRecord) -> String {
    let context = record.context.as_ref().map(render_json).unwrap_or_default();
    let fields = if record.fields.is_empty() {
        String::new()
    } else {
        render_json(&JsonValue::Object(
            record
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ))
    };
    [
        csv_escape(&record.timestamp),
        csv_escape(&record.level),
        csv_escape(&record.target),
        csv_escape(&record.message),
        csv_escape(&context),
        csv_escape(&fields),
    ]
    .join(",")
}

fn format_key_value(record: &LogRecord) -> String {
    let mut parts = vec![
        format!("timestamp={}", quote_value(&record.timestamp)),
        format!("level={}", record.level),
        format!("target={}", quote_value(&record.target)),
        format!("message={}", quote_value(&record.message)),
    ];
    if let Some(context) = &record.context {
        parts.push(format!("context={}", quote_value(&render_json(context))));
    }
    for (key, value) in &record.fields {
        parts.push(format!("{key}={}", quote_value(&render_value(value))));
    }
    parts.join(" ")
}

fn format_clf(record: &LogRecord) -> String {
    let timestamp = chrono::Local::now().format("%d/%b/%Y:%H:%M:%S %z");
    let mut out = format!(
        "- - [{}] \"{} {} {}\"",
        timestamp,
        record.level,
        record.target,
        record.message.replace('"', "\\\"")
    );
    if let Some(context) = &record.context {
        out.push(' ');
        out.push_str("context=");
        out.push_str(&quote_value(&render_json(context)));
    }
    if !record.fields.is_empty() {
        out.push(' ');
        out.push_str(
            &record
                .fields
                .iter()
                .map(|(key, value)| format!("{key}={}", quote_value(&render_value(value))))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    out
}

fn render_json(value: &JsonValue) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".into())
}

fn render_value(value: &JsonValue) -> String {
    match value {
        JsonValue::String(s) => s.clone(),
        JsonValue::Number(n) => n.to_string(),
        JsonValue::Bool(b) => b.to_string(),
        JsonValue::Null => String::new(),
        other => render_json(other),
    }
}

fn quote_value(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

fn csv_escape(value: &str) -> String {
    let escaped = value.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

struct RotatingFileWriter {
    fs: AppFilesystem,
    rel_path: String,
    path: PathBuf,
    file: Option<File>,
    max_bytes: u64,
    bytes_written: u64,
    rotation_seq: u64,
}

impl RotatingFileWriter {
    fn new(fs: AppFilesystem, rel_path: &str, max_bytes: u64) -> io::Result<Self> {
        let path = fs.resolve(rel_path).map_err(io::Error::other)?;
        let file = fs.open_append(rel_path).map_err(io::Error::other)?;
        let mut writer = Self {
            fs,
            rel_path: rel_path.to_string(),
            path,
            file: Some(file),
            max_bytes,
            bytes_written: 0,
            rotation_seq: 0,
        };

        writer.bytes_written = writer
            .file
            .as_ref()
            .expect("file handle present")
            .metadata()?
            .len();
        if writer.max_bytes > 0 && writer.bytes_written >= writer.max_bytes {
            writer.rotate()?;
        }

        Ok(writer)
    }

    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
            drop(file);
        }

        if self.path.exists() {
            let archive = self.next_archive_path();
            fs::rename(&self.path, archive)?;
        }

        self.file = Some(
            self.fs
                .open_append(&self.rel_path)
                .map_err(io::Error::other)?,
        );
        self.bytes_written = 0;
        Ok(())
    }

    fn next_archive_path(&mut self) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        loop {
            self.rotation_seq += 1;
            let candidate = self.path.with_file_name(format!(
                "{}-{stamp}-{}.log",
                self.path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("bolt"),
                self.rotation_seq
            ));
            if !candidate.exists() {
                return candidate;
            }
        }
    }
}

impl Write for RotatingFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.max_bytes > 0
            && self.bytes_written > 0
            && self.bytes_written + buf.len() as u64 > self.max_bytes
        {
            self.rotate()?;
        }

        self.file
            .as_mut()
            .expect("log file handle present")
            .write_all(buf)?;
        self.bytes_written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().expect("log file handle present").flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time went backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
    }

    #[test]
    fn rotating_file_writer_rolls_over_when_limit_is_reached() {
        let root = temp_root("bolt-core-logging");
        let fs = AppFilesystem::new(&root);
        fs.ensure_dir("storage/logs").expect("create logs dir");

        let mut writer = RotatingFileWriter::new(fs, "storage/logs/bolt.log", 32)
            .expect("create rotating file writer");

        writer
            .write_all(b"1234567890abcdefghij")
            .expect("write first chunk");
        writer
            .write_all(b"klmnopqrstuvwx")
            .expect("write second chunk");

        let entries = fs::read_dir(root.join("storage/logs"))
            .expect("read logs dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .to_string()
            })
            .collect::<Vec<_>>();

        assert!(entries.iter().any(|name| name == "bolt.log"));
        assert!(entries
            .iter()
            .any(|name| name.starts_with("bolt-") && name.ends_with(".log")));
    }

    #[test]
    fn redact_keys_masks_sensitive_context_values() {
        let mut record = LogRecord {
            timestamp: "2026-05-15T00:00:00Z".into(),
            level: "INFO".into(),
            target: "bolt.lua".into(),
            message: "user signed in".into(),
            context: Some(serde_json::json!({
                "user_id": 42,
                "password": "secret",
                "nested": { "token": "abc123" }
            })),
            fields: BTreeMap::from([
                ("api_key".into(), JsonValue::String("real-key".into())),
                ("source".into(), JsonValue::String("hello-world".into())),
            ]),
        };

        redact_record(&mut record, &default_sensitive_keys());

        assert_eq!(record.context.as_ref().unwrap()["password"], "***");
        assert_eq!(record.context.as_ref().unwrap()["nested"]["token"], "***");
        assert_eq!(record.fields["api_key"], "***");
        assert_eq!(record.fields["source"], "hello-world");
    }

    fn default_sensitive_keys() -> Vec<String> {
        vec![
            "password".into(),
            "secret".into(),
            "token".into(),
            "api_key".into(),
            "apikey".into(),
            "authorization".into(),
            "cookie".into(),
            "set_cookie".into(),
            "session".into(),
            "auth".into(),
        ]
    }

    #[test]
    fn redaction_masks_message_assignments_and_key_variants() {
        let mut record = LogRecord {
            timestamp: "2026-05-15T00:00:00Z".into(),
            level: "INFO".into(),
            target: "bolt.lua".into(),
            message: "login password=hunter2\nAuthorization: Bearer abc123\nok".into(),
            context: None,
            fields: BTreeMap::from([
                ("db_password".into(), JsonValue::String("hunter2".into())),
                ("access_token".into(), JsonValue::String("abc123".into())),
            ]),
        };

        redact_record(&mut record, &default_sensitive_keys());

        assert!(!record.message.contains("hunter2"));
        assert!(!record.message.contains("abc123"));
        assert_eq!(record.fields["db_password"], "***");
        assert_eq!(record.fields["access_token"], "***");
    }

    #[test]
    fn json_and_key_value_formatting_includes_redacted_fields() {
        let record = LogRecord {
            timestamp: "2026-05-15T00:00:00Z".into(),
            level: "INFO".into(),
            target: "bolt.lua".into(),
            message: "user signed in".into(),
            context: Some(serde_json::json!({
                "user_id": 42,
                "password": "***"
            })),
            fields: BTreeMap::from([("source".into(), JsonValue::String("hello-world".into()))]),
        };

        let json = format_record(&record, &LogFormat::Json);
        assert!(json.contains("\"message\":\"user signed in\""));
        assert!(json.contains("\"password\":\"***\""));

        let kv = format_record(&record, &LogFormat::KeyValue);
        assert!(kv.contains("message=\"user signed in\""));
        assert!(kv.contains("source=\"hello-world\""));
    }
}
