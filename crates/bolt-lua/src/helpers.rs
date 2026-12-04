use anyhow::{Context, Result};
use bolt_core::filesystem::resolve_relative_path;
use chrono::{DateTime, Duration, NaiveDate, NaiveDateTime, Utc};
use hmac::{digest::KeyInit, Hmac, Mac};
use mlua::{Lua, LuaSerdeExt, Table, Value};
use regex::Regex;
use serde_json::Value as JsonValue;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

const MAX_HTTP_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_HTTP_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

pub fn register_helpers(lua: &Lua, app_root: &Path) -> Result<()> {
    register_arr(lua)?;
    register_str(lua)?;
    register_collection(lua)?;
    register_security(lua)?;
    register_url(lua)?;
    register_number(lua)?;
    register_date(lua)?;
    register_validation(lua)?;
    register_finder(lua, app_root)?;
    register_http(lua)?;
    Ok(())
}

fn register_arr(lua: &Lua) -> Result<()> {
    let arr = lua.create_table()?;
    arr.set(
        "wrap",
        lua.create_function(|lua, (_tbl, value): (Table, Value)| {
            let items = to_values(value)?;
            plain_sequence_table(lua, items)
        })?,
    )?;
    arr.set(
        "first",
        lua.create_function(|_, (_tbl, arr, default): (Table, Table, Option<Value>)| {
            let items = sequence_values(&arr)?;
            Ok(items.into_iter().next().or(default).unwrap_or(Value::Nil))
        })?,
    )?;
    arr.set(
        "last",
        lua.create_function(|_, (_tbl, arr, default): (Table, Table, Option<Value>)| {
            let items = sequence_values(&arr)?;
            Ok(items.into_iter().last().or(default).unwrap_or(Value::Nil))
        })?,
    )?;
    arr.set(
        "get",
        lua.create_function(
            |_, (_tbl, arr, index, default): (Table, Table, i64, Option<Value>)| {
                let items = sequence_values(&arr)?;
                if index <= 0 {
                    return Ok(default.unwrap_or(Value::Nil));
                }
                Ok(items
                    .get((index - 1) as usize)
                    .cloned()
                    .or(default)
                    .unwrap_or(Value::Nil))
            },
        )?,
    )?;
    arr.set(
        "has",
        lua.create_function(|_, (_tbl, arr, needle): (Table, Table, Value)| {
            Ok(sequence_values(&arr)?.into_iter().any(|v| v == needle))
        })?,
    )?;
    arr.set(
        "pluck",
        lua.create_function(|lua, (_tbl, arr, key): (Table, Table, String)| {
            let mut out = Vec::new();
            for item in sequence_values(&arr)? {
                if let Value::Table(row) = item {
                    if let Ok(value) = row.get::<Value>(key.as_str()) {
                        out.push(value);
                    }
                }
            }
            plain_sequence_table(lua, out)
        })?,
    )?;
    arr.set(
        "flatten",
        lua.create_function(|lua, (_tbl, arr): (Table, Table)| {
            let mut out = Vec::new();
            flatten_values(&arr, &mut out)?;
            plain_sequence_table(lua, out)
        })?,
    )?;
    lua.globals().set("Arr", arr.clone())?;
    lua.globals().set("arr", arr)?;
    Ok(())
}

fn register_str(lua: &Lua) -> Result<()> {
    let str_tbl = lua.create_table()?;
    str_tbl.set(
        "lower",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(value.to_lowercase()))?,
    )?;
    str_tbl.set(
        "upper",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(value.to_uppercase()))?,
    )?;
    str_tbl.set(
        "trim",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(value.trim().to_string()))?,
    )?;
    str_tbl.set(
        "contains",
        lua.create_function(|_, (_tbl, value, needle): (Table, String, String)| {
            Ok(value.contains(&needle))
        })?,
    )?;
    str_tbl.set(
        "starts_with",
        lua.create_function(|_, (_tbl, value, prefix): (Table, String, String)| {
            Ok(value.starts_with(&prefix))
        })?,
    )?;
    str_tbl.set(
        "ends_with",
        lua.create_function(|_, (_tbl, value, suffix): (Table, String, String)| {
            Ok(value.ends_with(&suffix))
        })?,
    )?;
    str_tbl.set(
        "replace",
        lua.create_function(
            |_, (_tbl, value, from, to): (Table, String, String, String)| {
                Ok(value.replace(&from, &to))
            },
        )?,
    )?;
    str_tbl.set(
        "limit",
        lua.create_function(
            |_, (_tbl, value, len, suffix): (Table, String, usize, Option<String>)| {
                Ok(limit_string(
                    &value,
                    len,
                    suffix.as_deref().unwrap_or("..."),
                ))
            },
        )?,
    )?;
    str_tbl.set(
        "snake",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(to_snake(&value)))?,
    )?;
    str_tbl.set(
        "camel",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(to_camel(&value)))?,
    )?;
    str_tbl.set(
        "studly",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(to_studly(&value)))?,
    )?;
    str_tbl.set(
        "kebab",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(to_kebab(&value)))?,
    )?;
    str_tbl.set(
        "slug",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(to_kebab(&value)))?,
    )?;
    lua.globals().set("Str", str_tbl.clone())?;
    lua.globals().set("str", str_tbl)?;
    Ok(())
}

fn register_collection(lua: &Lua) -> Result<()> {
    let collection = lua.create_table()?;
    collection.set(
        "make",
        lua.create_function(|lua, (_tbl, value): (Table, Value)| {
            make_collection(lua, to_values(value)?)
        })?,
    )?;
    collection.set(
        "from",
        lua.create_function(|lua, (_tbl, value): (Table, Value)| {
            make_collection(lua, to_values(value)?)
        })?,
    )?;
    collection.set(
        "empty",
        lua.create_function(|lua, (_tbl,): (Table,)| make_collection(lua, Vec::new()))?,
    )?;
    lua.globals().set("Collection", collection.clone())?;
    lua.globals().set("collection", collection)?;
    Ok(())
}

fn register_security(lua: &Lua) -> Result<()> {
    let security = lua.create_table()?;
    security.set(
        "hash",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(sha256_hex(value.as_bytes())))?,
    )?;
    security.set(
        "verify",
        lua.create_function(|_, (_tbl, value, digest): (Table, String, String)| {
            Ok(constant_time_eq(
                sha256_hex(value.as_bytes()).as_bytes(),
                digest.as_bytes(),
            ))
        })?,
    )?;
    security.set(
        "sign",
        lua.create_function(|_, (_tbl, value, secret): (Table, String, String)| {
            Ok(hmac_sha256_hex(secret.as_bytes(), value.as_bytes()))
        })?,
    )?;
    security.set(
        "verify_signed",
        lua.create_function(
            |_, (_tbl, value, secret, signature): (Table, String, String, String)| {
                Ok(constant_time_eq(
                    hmac_sha256_hex(secret.as_bytes(), value.as_bytes()).as_bytes(),
                    signature.as_bytes(),
                ))
            },
        )?,
    )?;
    security.set(
        "token",
        lua.create_function(|_, (_tbl,): (Table,)| Ok(Uuid::new_v4().simple().to_string()))?,
    )?;
    security.set(
        "uuid",
        lua.create_function(|_, (_tbl,): (Table,)| Ok(Uuid::new_v4().to_string()))?,
    )?;
    lua.globals().set("Security", security.clone())?;
    lua.globals().set("security", security)?;
    Ok(())
}

fn register_url(lua: &Lua) -> Result<()> {
    let url = lua.create_table()?;
    url.set(
        "join",
        lua.create_function(|_, (_tbl, base, path): (Table, String, String)| {
            Ok(join_url(&base, &path))
        })?,
    )?;
    url.set(
        "encode",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(url_encode(&value)))?,
    )?;
    url.set(
        "decode",
        lua.create_function(|_, (_tbl, value): (Table, String)| Ok(url_decode(&value)))?,
    )?;
    url.set(
        "query",
        lua.create_function(|_, (_tbl, params): (Table, Table)| Ok(build_query_string(&params)?))?,
    )?;
    url.set(
        "with_query",
        lua.create_function(|_, (_tbl, base, params): (Table, String, Table)| {
            Ok(with_query(&base, &build_query_string(&params)?))
        })?,
    )?;
    lua.globals().set("Url", url.clone())?;
    lua.globals().set("url", url)?;
    Ok(())
}

fn register_number(lua: &Lua) -> Result<()> {
    let number = lua.create_table()?;
    number.set(
        "clamp",
        lua.create_function(|_, (_tbl, value, min, max): (Table, f64, f64, f64)| {
            Ok(value.max(min).min(max))
        })?,
    )?;
    number.set(
        "round",
        lua.create_function(|_, (_tbl, value, precision): (Table, f64, Option<u32>)| {
            let precision = precision.unwrap_or(0) as usize;
            let factor = 10_f64.powi(precision as i32);
            Ok((value * factor).round() / factor)
        })?,
    )?;
    number.set(
        "format",
        lua.create_function(|_, (_tbl, value, precision): (Table, f64, Option<u32>)| {
            Ok(format_number(value, precision.unwrap_or(0) as usize))
        })?,
    )?;
    number.set(
        "currency",
        lua.create_function(
            |_, (_tbl, value, symbol, precision): (Table, f64, Option<String>, Option<u32>)| {
                let symbol = symbol.unwrap_or_else(|| "$".into());
                Ok(format!(
                    "{symbol}{}",
                    format_number(value, precision.unwrap_or(2) as usize)
                ))
            },
        )?,
    )?;
    number.set(
        "percentage",
        lua.create_function(|_, (_tbl, value, precision): (Table, f64, Option<u32>)| {
            Ok(format!(
                "{}%",
                format_number(value * 100.0, precision.unwrap_or(2) as usize)
            ))
        })?,
    )?;
    number.set(
        "ordinal",
        lua.create_function(|_, (_tbl, value): (Table, i64)| Ok(ordinal(value)))?,
    )?;
    lua.globals().set("Number", number.clone())?;
    lua.globals().set("number", number)?;
    Ok(())
}

fn register_date(lua: &Lua) -> Result<()> {
    let date = lua.create_table()?;
    date.set(
        "now",
        lua.create_function(|_, (_tbl,): (Table,)| Ok(Utc::now().to_rfc3339()))?,
    )?;
    date.set(
        "today",
        lua.create_function(|_, (_tbl,): (Table,)| Ok(Utc::now().date_naive().to_string()))?,
    )?;
    date.set(
        "parse",
        lua.create_function(|_, (_tbl, value): (Table, String)| {
            Ok(parse_datetime(&value)?.to_rfc3339())
        })?,
    )?;
    date.set(
        "format",
        lua.create_function(
            |_, (_tbl, value, pattern): (Table, String, Option<String>)| {
                let dt = parse_datetime(&value)?;
                Ok(dt
                    .format(pattern.as_deref().unwrap_or("%Y-%m-%d %H:%M:%S"))
                    .to_string())
            },
        )?,
    )?;
    date.set(
        "add_days",
        lua.create_function(|_, (_tbl, value, days): (Table, String, i64)| {
            let dt = parse_datetime(&value)?;
            Ok((dt + Duration::days(days)).to_rfc3339())
        })?,
    )?;
    lua.globals().set("Date", date.clone())?;
    lua.globals().set("date", date)?;
    Ok(())
}

fn register_validation(lua: &Lua) -> Result<()> {
    let validation = lua.create_table()?;
    validation.set(
        "validate",
        lua.create_function(|lua, (_tbl, input, rules): (Table, Value, Value)| {
            let input_j: JsonValue = lua.from_value(input)?;
            let rules_j: JsonValue = lua.from_value(rules)?;
            let res = crate::validate::validate_object(&input_j, &rules_j);
            let t = lua.create_table()?;
            t.set("ok", res.ok)?;
            t.set("errors", lua.to_value(&res.errors)?)?;
            Ok(t)
        })?,
    )?;
    lua.globals().set("Validation", validation.clone())?;
    lua.globals().set("validation", validation)?;
    Ok(())
}

fn register_finder(lua: &Lua, app_root: &Path) -> Result<()> {
    let finder = lua.create_table()?;
    finder.set(
        "files",
        lua.create_function({
            let app_root = app_root.to_path_buf();
            move |lua, (_tbl, root, pattern): (Table, String, Option<String>)| {
                let items = find_paths(&app_root, &root, pattern.as_deref(), true)?;
                string_sequence_table(lua, items)
            }
        })?,
    )?;
    finder.set(
        "dirs",
        lua.create_function({
            let app_root = app_root.to_path_buf();
            move |lua, (_tbl, root, pattern): (Table, String, Option<String>)| {
                let items = find_paths(&app_root, &root, pattern.as_deref(), false)?;
                string_sequence_table(lua, items)
            }
        })?,
    )?;
    finder.set(
        "first",
        lua.create_function({
            let app_root = app_root.to_path_buf();
            move |_, (_tbl, root, pattern): (Table, String, Option<String>)| {
                Ok(find_paths(&app_root, &root, pattern.as_deref(), true)?
                    .into_iter()
                    .next()
                    .unwrap_or_default())
            }
        })?,
    )?;
    finder.set(
        "exists",
        lua.create_function({
            let app_root = app_root.to_path_buf();
            move |_, (_tbl, path): (Table, String)| {
                Ok(resolve_relative_path(&app_root, &path)
                    .map_err(mlua::Error::external)?
                    .exists())
            }
        })?,
    )?;
    lua.globals().set("Finder", finder.clone())?;
    lua.globals().set("finder", finder)?;
    Ok(())
}

fn register_http(lua: &Lua) -> Result<()> {
    let http = lua.create_table()?;
    http.set(
        "request",
        lua.create_function(
            |lua, (_tbl, method, url, options): (Table, String, String, Option<Table>)| {
                http_request(lua, &method, &url, options)
            },
        )?,
    )?;
    for method in ["get", "post", "put", "patch", "delete", "head"] {
        let name = method.to_string();
        http.set(
            method,
            lua.create_function(
                move |lua, (_tbl, url, options): (Table, String, Option<Table>)| {
                    http_request(lua, &name, &url, options)
                },
            )?,
        )?;
    }
    lua.globals().set("Http", http.clone())?;
    lua.globals().set("http", http)?;
    Ok(())
}

fn make_collection(lua: &Lua, items: Vec<Value>) -> mlua::Result<Table> {
    let tbl = plain_sequence_table(lua, items)?;
    attach_collection_methods(lua, &tbl)?;
    Ok(tbl)
}

fn attach_collection_methods(lua: &Lua, tbl: &Table) -> mlua::Result<()> {
    tbl.set(
        "all",
        lua.create_function(|lua, (tbl,): (Table,)| {
            plain_sequence_table(lua, sequence_values(&tbl)?)
        })?,
    )?;
    tbl.set(
        "count",
        lua.create_function(|_, (tbl,): (Table,)| Ok(sequence_values(&tbl)?.len() as i64))?,
    )?;
    tbl.set(
        "first",
        lua.create_function(|_, (tbl, default): (Table, Option<Value>)| {
            Ok(sequence_values(&tbl)?
                .into_iter()
                .next()
                .or(default)
                .unwrap_or(Value::Nil))
        })?,
    )?;
    tbl.set(
        "last",
        lua.create_function(|_, (tbl, default): (Table, Option<Value>)| {
            Ok(sequence_values(&tbl)?
                .into_iter()
                .last()
                .or(default)
                .unwrap_or(Value::Nil))
        })?,
    )?;
    tbl.set(
        "push",
        lua.create_function(|_, (tbl, value): (Table, Value)| {
            let len = tbl.raw_len() + 1;
            tbl.raw_set(len, value)?;
            Ok(tbl)
        })?,
    )?;
    tbl.set(
        "prepend",
        lua.create_function(|lua, (tbl, value): (Table, Value)| {
            let mut items = sequence_values(&tbl)?;
            items.insert(0, value);
            make_collection(lua, items)
        })?,
    )?;
    tbl.set(
        "map",
        lua.create_function(|lua, (tbl, func): (Table, Value)| {
            let func = match func {
                Value::Function(f) => f,
                _ => return Err(mlua::Error::RuntimeError("map requires function".into())),
            };
            let mut out = Vec::new();
            for item in sequence_values(&tbl)? {
                out.push(func.call::<Value>(item)?);
            }
            make_collection(lua, out)
        })?,
    )?;
    tbl.set(
        "filter",
        lua.create_function(|lua, (tbl, func): (Table, Value)| {
            let func = match func {
                Value::Function(f) => f,
                _ => return Err(mlua::Error::RuntimeError("filter requires function".into())),
            };
            let mut out = Vec::new();
            for item in sequence_values(&tbl)? {
                let keep: bool = func.call(item.clone())?;
                if keep {
                    out.push(item);
                }
            }
            make_collection(lua, out)
        })?,
    )?;
    tbl.set(
        "contains",
        lua.create_function(|_, (tbl, needle): (Table, Value)| {
            Ok(sequence_values(&tbl)?
                .into_iter()
                .any(|value| value == needle))
        })?,
    )?;
    tbl.set(
        "pluck",
        lua.create_function(|lua, (tbl, key): (Table, String)| {
            let mut out = Vec::new();
            for item in sequence_values(&tbl)? {
                if let Value::Table(row) = item {
                    if let Ok(value) = row.get::<Value>(key.as_str()) {
                        out.push(value);
                    }
                }
            }
            make_collection(lua, out)
        })?,
    )?;
    Ok(())
}

fn http_request(lua: &Lua, method: &str, url: &str, options: Option<Table>) -> mlua::Result<Table> {
    let method = method.to_ascii_uppercase();
    if !is_http_token(&method) {
        return Err(mlua::Error::RuntimeError("invalid HTTP method".into()));
    }
    let (scheme, host, port, path) = parse_http_url(url)?;
    let timeout = options
        .as_ref()
        .and_then(|tbl| tbl.get::<Option<u64>>("timeout").ok().flatten())
        .map(StdDuration::from_millis)
        .unwrap_or_else(|| StdDuration::from_secs(5));
    let allow_private = options
        .as_ref()
        .and_then(|tbl| tbl.get::<Option<bool>>("allow_private").ok().flatten())
        .unwrap_or(false);

    let mut headers = BTreeMap::<String, String>::new();
    let mut body = Vec::new();

    if let Some(tbl) = options.as_ref() {
        if let Ok(header_tbl) = tbl.get::<Table>("headers") {
            for pair in header_tbl.pairs::<String, Value>() {
                let (key, value) = pair?;
                let value = lua_value_to_string(value)?;
                let lower = key.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "host" | "content-length" | "transfer-encoding" | "connection"
                ) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "HTTP header {key} is managed by Bolt"
                    )));
                }
                if !is_http_token(&key) || !is_valid_header_value(&value) {
                    return Err(mlua::Error::RuntimeError(format!(
                        "invalid HTTP header {key}"
                    )));
                }
                headers.insert(key, value);
            }
        }
        if let Ok(json_val) = tbl.get::<Value>("json") {
            let json: JsonValue = lua.from_value(json_val)?;
            body = serde_json::to_vec(&json).map_err(mlua::Error::external)?;
            headers
                .entry("Content-Type".into())
                .or_insert_with(|| "application/json".into());
        } else if let Ok(body_val) = tbl.get::<Value>("body") {
            body = lua_value_to_string(body_val)?.into_bytes();
        }
    }

    if body.len() > MAX_HTTP_REQUEST_BYTES {
        return Err(mlua::Error::RuntimeError(
            "HTTP request body is too large".into(),
        ));
    }

    let host_header = if (scheme == "https" && port == 443) || (scheme == "http" && port == 80) {
        host.clone()
    } else {
        format!("{host}:{port}")
    };
    headers.insert("Host".into(), host_header);
    headers.insert("Connection".into(), "close".into());
    if !body.is_empty() {
        headers.insert("Content-Length".into(), body.len().to_string());
    }

    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    for (key, value) in headers {
        request.push_str(&key);
        request.push_str(": ");
        request.push_str(&value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    let response = if scheme == "https" {
        let stream = connect_tcp(&host, port, timeout, allow_private)?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let mut stream = tls_stream(&host, stream)?;
        send_http_request(&mut stream, &request, &body)?;
        read_http_response(&mut stream, timeout)?
    } else {
        let mut stream = connect_tcp(&host, port, timeout, allow_private)?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        send_http_request(&mut stream, &request, &body)?;
        read_http_response(&mut stream, timeout)?
    };
    parse_http_response(lua, &response)
}

fn connect_tcp(
    host: &str,
    port: u16,
    timeout: StdDuration,
    allow_private: bool,
) -> mlua::Result<TcpStream> {
    let addrs: Vec<SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(mlua::Error::external)?
        .collect();
    if addrs.is_empty() {
        return Err(mlua::Error::RuntimeError(
            "unable to resolve HTTP host".into(),
        ));
    }
    if !allow_private && addrs.iter().any(|addr| is_forbidden_ip(addr.ip())) {
        return Err(mlua::Error::RuntimeError(
            "HTTP target resolves to a private or reserved address; pass allow_private = true to permit it"
                .into(),
        ));
    }

    let mut last_error = None;
    for addr in addrs {
        if !allow_private && is_forbidden_ip(addr.ip()) {
            continue;
        }
        match TcpStream::connect_timeout(&addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(mlua::Error::external(last_error.unwrap_or_else(|| {
        std::io::Error::other("no permitted address for HTTP host")
    })))
}

fn is_forbidden_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || octets[0] == 0
                || (octets[0] == 100 && (64..=127).contains(&octets[1]))
                || (octets[0] == 198 && (18..=19).contains(&octets[1]))
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 0)
                || (octets[0] == 192 && octets[1] == 0 && octets[2] == 2)
                || (octets[0] == 198 && octets[1] == 51 && octets[2] == 100)
                || (octets[0] == 203 && octets[1] == 0 && octets[2] == 113)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_forbidden_ip(IpAddr::V4(v4));
            }
            let segments = v6.segments();
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (segments[0] & 0xfe00) == 0xfc00
                || (segments[0] & 0xffc0) == 0xfe80
                || (segments[0] == 0x2001 && segments[1] == 0x0db8)
        }
    }
}

fn send_http_request(stream: &mut impl Write, request: &str, body: &[u8]) -> mlua::Result<()> {
    stream
        .write_all(request.as_bytes())
        .map_err(mlua::Error::external)?;
    if !body.is_empty() {
        stream.write_all(body).map_err(mlua::Error::external)?;
    }
    Ok(())
}

fn read_http_response(stream: &mut impl Read, timeout: StdDuration) -> mlua::Result<Vec<u8>> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| mlua::Error::RuntimeError("HTTP timeout is too large".into()))?;
    let mut response = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(mlua::Error::RuntimeError("HTTP request timed out".into()));
        }
        let read = match stream.read(&mut buffer) {
            Ok(read) => read,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err(mlua::Error::RuntimeError("HTTP request timed out".into()));
            }
            Err(error) => return Err(mlua::Error::external(error)),
        };
        if read == 0 {
            break;
        }
        if response.len() + read > MAX_HTTP_RESPONSE_BYTES {
            return Err(mlua::Error::RuntimeError(
                "HTTP response body is too large".into(),
            ));
        }
        response.extend_from_slice(&buffer[..read]);
    }
    Ok(response)
}

fn parse_http_response(lua: &Lua, response: &[u8]) -> mlua::Result<Table> {
    let text = String::from_utf8_lossy(response);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| mlua::Error::RuntimeError("invalid HTTP response".into()))?;
    let mut lines = head.lines();
    let status_line = lines
        .next()
        .ok_or_else(|| mlua::Error::RuntimeError("invalid HTTP status".into()))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| mlua::Error::RuntimeError("invalid HTTP status".into()))?
        .parse::<u16>()
        .map_err(|_| mlua::Error::RuntimeError("invalid HTTP status".into()))?;

    let headers = lua.create_table()?;
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            headers.set(key.trim(), value.trim())?;
        }
    }

    let out = lua.create_table()?;
    out.set("ok", (200..400).contains(&status))?;
    out.set("status", status)?;
    out.set("headers", headers)?;
    out.set("body", body.to_string())?;
    Ok(out)
}

fn parse_http_url(url: &str) -> mlua::Result<(String, String, u16, String)> {
    if url
        .bytes()
        .any(|byte| byte == 0 || byte == b'\r' || byte == b'\n')
    {
        return Err(mlua::Error::RuntimeError(
            "HTTP URL contains control characters".into(),
        ));
    }
    let (scheme, rest) = if let Some(rest) = url.trim().strip_prefix("https://") {
        ("https".to_string(), rest)
    } else if let Some(rest) = url.trim().strip_prefix("http://") {
        ("http".to_string(), rest)
    } else {
        return Err(mlua::Error::RuntimeError(
            "only http:// and https:// URLs are supported".into(),
        ));
    };
    let (host_port, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match host_port.split_once(':') {
        Some((host, port)) => (
            host.to_string(),
            port.parse::<u16>()
                .map_err(|_| mlua::Error::RuntimeError("invalid port".into()))?,
        ),
        None => (
            host_port.to_string(),
            if scheme == "https" { 443 } else { 80 },
        ),
    };
    Ok((scheme, host, port, path))
}

fn tls_stream(
    host: &str,
    stream: TcpStream,
) -> mlua::Result<rustls::StreamOwned<rustls::ClientConnection, TcpStream>> {
    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let server_name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|_| mlua::Error::RuntimeError("invalid TLS host".into()))?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(config), server_name)
        .map_err(mlua::Error::external)?;
    Ok(rustls::StreamOwned::new(conn, stream))
}

fn find_paths(
    app_root: &Path,
    root: &str,
    pattern: Option<&str>,
    want_files: bool,
) -> mlua::Result<Vec<String>> {
    let resolved = resolve_relative_path(app_root, root).map_err(mlua::Error::external)?;
    let regex = match pattern {
        Some(p) if !p.is_empty() => Some(Regex::new(p).map_err(mlua::Error::external)?),
        _ => None,
    };
    let mut out = Vec::new();
    walk_paths(app_root, &resolved, regex.as_ref(), want_files, 0, &mut out)
        .map_err(mlua::Error::external)?;
    Ok(out)
}

const MAX_FIND_DEPTH: usize = 64;

fn walk_paths(
    app_root: &Path,
    dir: &Path,
    pattern: Option<&Regex>,
    want_files: bool,
    depth: usize,
    out: &mut Vec<String>,
) -> Result<()> {
    if depth > MAX_FIND_DEPTH || !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let rel = path
            .strip_prefix(app_root)
            .with_context(|| format!("{} is not under {}", path.display(), app_root.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        let matched = pattern.map(|re| re.is_match(&rel)).unwrap_or(true);
        if file_type.is_dir() {
            if !want_files && matched {
                out.push(rel.clone());
            }
            walk_paths(app_root, &path, pattern, want_files, depth + 1, out)?;
        } else if want_files && matched {
            out.push(rel);
        }
    }
    Ok(())
}

fn plain_sequence_table(lua: &Lua, items: Vec<Value>) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    for (idx, item) in items.into_iter().enumerate() {
        tbl.raw_set(idx + 1, item)?;
    }
    Ok(tbl)
}

fn string_sequence_table(lua: &Lua, items: Vec<String>) -> mlua::Result<Table> {
    let tbl = lua.create_table()?;
    for (idx, item) in items.into_iter().enumerate() {
        tbl.raw_set(idx + 1, item)?;
    }
    Ok(tbl)
}

fn sequence_values(table: &Table) -> mlua::Result<Vec<Value>> {
    let mut out = Vec::new();
    for value in table.sequence_values::<Value>() {
        out.push(value?);
    }
    Ok(out)
}

fn to_values(value: Value) -> mlua::Result<Vec<Value>> {
    match value {
        Value::Table(table) => sequence_values(&table),
        Value::Nil => Ok(Vec::new()),
        other => Ok(vec![other]),
    }
}

fn flatten_values(table: &Table, out: &mut Vec<Value>) -> mlua::Result<()> {
    for value in table.sequence_values::<Value>() {
        let value = value?;
        match value {
            Value::Table(tbl) => flatten_values(&tbl, out)?,
            other => out.push(other),
        }
    }
    Ok(())
}

fn is_http_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn is_valid_header_value(value: &str) -> bool {
    !value
        .bytes()
        .any(|byte| byte == 0 || byte == b'\r' || byte == b'\n')
}

fn lua_value_to_string(value: Value) -> mlua::Result<String> {
    match value {
        Value::String(s) => Ok(s.to_str()?.to_string()),
        Value::Integer(i) => Ok(i.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Boolean(b) => Ok(b.to_string()),
        Value::Nil => Ok(String::new()),
        other => Ok(format!("{other:?}")),
    }
}

fn build_query_string(params: &Table) -> mlua::Result<String> {
    let mut parts = Vec::new();
    for pair in params.pairs::<String, Value>() {
        let (key, value) = pair?;
        let value = lua_value_to_string(value)?;
        parts.push(format!("{}={}", url_encode(&key), url_encode(&value)));
    }
    Ok(parts.join("&"))
}

fn with_query(base: &str, query: &str) -> String {
    if query.is_empty() {
        base.to_string()
    } else if base.contains('?') {
        format!("{base}&{query}")
    } else {
        format!("{base}?{query}")
    }
}

fn url_encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                    if let Ok(byte) = u8::from_str_radix(hex, 16) {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn join_url(base: &str, path: &str) -> String {
    let left = base.trim_end_matches('/');
    let right = path.trim_start_matches('/');
    if right.is_empty() {
        left.to_string()
    } else {
        format!("{left}/{right}")
    }
}

fn format_number(value: f64, precision: usize) -> String {
    let raw = format!("{value:.precision$}");
    let (int_part, frac_part) = raw
        .split_once('.')
        .map(|(i, f)| (i.to_string(), Some(f.to_string())))
        .unwrap_or((raw.clone(), None));
    let grouped = group_digits(&int_part);
    match frac_part {
        Some(frac) if precision > 0 => format!("{grouped}.{frac}"),
        _ => grouped,
    }
}

fn group_digits(value: &str) -> String {
    let (sign, digits) = if let Some(rest) = value.strip_prefix('-') {
        ("-", rest)
    } else {
        ("", value)
    };
    let mut out = String::new();
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx != 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{sign}{}", out.chars().rev().collect::<String>())
}

fn ordinal(value: i64) -> String {
    let suffix = match value.abs() % 100 {
        11 | 12 | 13 => "th",
        _ => match value.abs() % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        },
    };
    format!("{value}{suffix}")
}

fn parse_datetime(value: &str) -> mlua::Result<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(value) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        return Ok(date.and_hms_opt(0, 0, 0).unwrap().and_utc());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S") {
        return Ok(dt.and_utc());
    }
    Err(mlua::Error::RuntimeError("invalid date value".into()))
}

fn limit_string(value: &str, len: usize, suffix: &str) -> String {
    let mut out = String::new();
    for (idx, ch) in value.chars().enumerate() {
        if idx >= len {
            out.push_str(suffix);
            return out;
        }
        out.push(ch);
    }
    out
}

fn words(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if ch.is_uppercase() && prev_lower && !current.is_empty() {
                out.push(current.clone());
                current.clear();
            }
            current.push(ch);
            prev_lower = ch.is_lowercase();
        } else {
            if !current.is_empty() {
                out.push(current.clone());
                current.clear();
            }
            prev_lower = false;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn to_snake(value: &str) -> String {
    words(value)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

fn to_kebab(value: &str) -> String {
    words(value)
        .into_iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join("-")
}

fn to_camel(value: &str) -> String {
    let mut words = words(value).into_iter();
    let first = words.next().map(|w| w.to_lowercase()).unwrap_or_default();
    let rest = words.map(|w| capitalize(&w)).collect::<String>();
    format!("{first}{rest}")
}

fn to_studly(value: &str) -> String {
    words(value)
        .into_iter()
        .map(|w| capitalize(&w))
        .collect::<String>()
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str().to_lowercase()),
        None => String::new(),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn hmac_sha256_hex(secret: &[u8], value: &[u8]) -> String {
    let mut mac = HmacSha256::new_from_slice(secret).expect("hmac key");
    mac.update(value);
    hex_encode(&mac.finalize().into_bytes())
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(prefix: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{stamp}-{}", std::process::id()))
    }

    #[test]
    fn finder_discovers_files() {
        let root = temp_root("bolt-finder");
        let app = root.join("app");
        fs::create_dir_all(app.join("nested")).expect("dirs");
        fs::write(app.join("hello.lua"), "return {}").expect("write");
        fs::write(app.join("nested").join("world.lua"), "return {}").expect("write");
        let found = find_paths(&root, "app", Some(r"\.lua$"), true).expect("find");
        assert!(found.contains(&"app/hello.lua".to_string()));
        assert!(found.contains(&"app/nested/world.lua".to_string()));
    }

    #[test]
    fn string_helpers_transform_values() {
        assert_eq!(to_snake("HelloWorld"), "hello_world");
        assert_eq!(to_kebab("Hello World"), "hello-world");
        assert_eq!(to_camel("hello world"), "helloWorld");
        assert_eq!(to_studly("hello world"), "HelloWorld");
        assert_eq!(limit_string("abcdef", 3, "..."), "abc...");
    }

    #[test]
    fn security_hashes_are_stable() {
        assert!(constant_time_eq(
            sha256_hex(b"bolt").as_bytes(),
            sha256_hex(b"bolt").as_bytes()
        ));
    }

    #[test]
    fn http_url_parser_supports_https() {
        let (scheme, host, port, path) =
            parse_http_url("https://example.test:8443/api/ping").expect("parse https");
        assert_eq!(scheme, "https");
        assert_eq!(host, "example.test");
        assert_eq!(port, 8443);
        assert_eq!(path, "/api/ping");

        let (scheme, host, port, path) =
            parse_http_url("https://example.test").expect("parse https default");
        assert_eq!(scheme, "https");
        assert_eq!(host, "example.test");
        assert_eq!(port, 443);
        assert_eq!(path, "/");
    }

    #[test]
    fn http_get_uses_uppercase_method() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().expect("server addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buffer).expect("read request");
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .expect("write response");
            stream.flush().expect("flush response");
            let _ = stream.shutdown(std::net::Shutdown::Write);
            String::from_utf8_lossy(&request).to_string()
        });

        let lua = Lua::new();
        let options = lua.create_table().expect("options");
        options.set("allow_private", true).expect("allow private");
        let url = format!("http://127.0.0.1:{}/probe", addr.port());
        let response = http_request(&lua, "get", &url, Some(options)).expect("http request");
        assert_eq!(
            response.get::<String>("body").expect("body"),
            "ok".to_string()
        );

        let request = server.join().expect("join server");
        assert!(request.starts_with("GET /probe HTTP/1.1"));
        assert!(request.contains(&format!("Host: 127.0.0.1:{}", addr.port())));
    }

    #[test]
    fn http_client_blocks_private_and_reserved_addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(
                is_forbidden_ip(ip.parse().expect("parse ip")),
                "{ip} should be blocked"
            );
        }
        for ip in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700:4700::1111",
        ] {
            assert!(
                !is_forbidden_ip(ip.parse().expect("parse ip")),
                "{ip} should be allowed"
            );
        }
    }

    #[test]
    fn http_helpers_reject_header_and_request_injection() {
        assert!(is_http_token("GET"));
        assert!(is_http_token("M-SEARCH"));
        assert!(!is_http_token("GET / HTTP/1.1"));
        assert!(is_valid_header_value("application/json"));
        assert!(!is_valid_header_value("value\r\nX-Injected: yes"));
        assert!(parse_http_url("https://example.test/\r\nX-Injected: yes").is_err());
    }
}
