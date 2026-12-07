//! Scrub legacy connection metadata before constructing any publishable document.

use super::json_order::Order;
use serde_json::Value;

const ORG: &str = concat!("@", "deepseek", "-ai/");
const FRAMEWORK: &str = concat!("cor", "dis");

fn word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}
fn identifier(c: u8) -> bool {
    word(c) || matches!(c, b'.' | b'-')
}
fn url_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '"' | '\'' | '\x60' | '<' | '>')
}

fn token_len(s: &str, boundary: bool) -> usize {
    if s.starts_with(ORG) || s.starts_with("unix://") || s.starts_with(r"\\.\pipe\") {
        return s.find(|c| !url_char(c)).unwrap_or(s.len());
    }
    for scheme in ["https://", "http://", "wss://", "ws://"] {
        if let Some(host) = s.strip_prefix(scheme) {
            for local in ["127.0.0.1", "localhost", "0.0.0.0", "[::1]"] {
                if let Some(mut tail) = host.strip_prefix(local) {
                    let mut len = scheme.len() + local.len();
                    if let Some(port) = tail.strip_prefix(':') {
                        let digits = port.bytes().take_while(u8::is_ascii_digit).count();
                        if digits != 0 {
                            len += digits + 1;
                            tail = &port[digits..];
                        }
                    }
                    if tail.starts_with('/') {
                        len += tail.find(|c| !url_char(c)).unwrap_or(tail.len());
                    }
                    return len;
                }
            }
        }
    }
    if !boundary {
        return 0;
    }
    for prefix in ["dsh_", concat!("cor", "dis_")] {
        if let Some(tail) = s.strip_prefix(prefix) {
            let n = tail.bytes().take_while(|c| identifier(*c)).count();
            if n != 0 {
                return prefix.len() + n;
            }
        }
    }
    if let Some(tail) = s.strip_prefix(FRAMEWORK)
        && !tail.as_bytes().first().is_some_and(|b| word(*b))
    {
        return FRAMEWORK.len();
    }
    if let Some(tail) = s.strip_prefix("bearer") {
        let token = tail.trim_start();
        if token.len() != tail.len() {
            let n = token
                .bytes()
                .take_while(|c| word(*c) || b".~+/-".contains(c))
                .count();
            if n > 0 {
                return s.len() - token.len()
                    + n
                    + token[n..].bytes().take_while(|&b| b == b'=').count();
            }
        }
    }
    if let Some(tail) = s.strip_prefix("sk-") {
        let n = tail.bytes().take_while(|c| word(*c) || *c == b'-').count();
        if n >= 8 {
            return 3 + n;
        }
    }
    for prefix in ["token=", "secret=", "api_key=", "endpoint_token="] {
        if let Some(tail) = s.strip_prefix(prefix) {
            let n = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '&' | '"' | '\'' | '\x60'))
                .unwrap_or(tail.len());
            if n > 0 {
                return prefix.len() + n;
            }
        }
    }
    0
}

fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in text.split('\n') {
        let line = line.trim_end();
        if line.is_empty() && blank {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        blank = line.is_empty();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if matches!(c, ' ' | '\t') && chars.peek().is_some_and(|c| matches!(c, ' ' | '\t')) {
                while chars.peek().is_some_and(|c| matches!(c, ' ' | '\t')) {
                    chars.next();
                }
                out.push(' ');
            } else {
                out.push(c);
            }
        }
    }
    out.trim().into()
}

pub(super) fn sanitize(s: &str) -> (String, bool) {
    let lower = s.to_ascii_lowercase();
    let (mut i, mut start) = (0, 0);
    let mut out = String::new();
    while i < s.len() {
        let n = token_len(&lower[i..], i == 0 || !word(lower.as_bytes()[i - 1]));
        if n > 0 {
            out.push_str(&s[start..i]);
            i += n;
            start = i;
        } else if let Some(ch) = s[i..].chars().next() {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    if start == 0 {
        return (s.into(), false);
    }
    out.push_str(&s[start..]);
    (tidy(&out), true)
}

fn sensitive(key: &str, val: &Value) -> bool {
    let lower = key.to_ascii_lowercase();
    for prefix in ["dsh", FRAMEWORK] {
        if let Some(suffix) = lower.strip_prefix(prefix)
            && (suffix.is_empty()
                || suffix.starts_with(['_', '-'])
                || suffix.as_bytes()[0].is_ascii_alphabetic())
        {
            return true;
        }
    }
    if lower.contains(ORG) {
        return true;
    }
    match lower.replace(['_', '-'], "").as_str() {
        "endpointtoken" | "localendpoint" | "hostendpoint" | "machinetoken" | "providertoken"
        | "providerhost" | "hostruntime" | "runtimehost" | "accesstoken" | "refreshtoken"
        | "idtoken" | "apikey" | "secretkey" | "authtoken" | "ipcsocket" | "socketpath"
        | "proxyurl" | "vwapitoken" | "vwhost" | "localserverurl" => true,
        "endpoint" | "baseurl" | "host" | "server" | "url" | "ipc" | "socket" => {
            val.as_str().is_some_and(|s| sanitize(s).1)
        }
        _ => false,
    }
}

pub(super) fn strip(v: Value, order: &mut Order, path: &str, stripped: &mut Vec<String>) -> Value {
    match (v, order) {
        (Value::String(s), _) => {
            let (clean, changed) = sanitize(&s);
            if changed {
                stripped.push(path.into());
            }
            Value::String(clean)
        }
        (Value::Array(items), Order::Array(orders)) => {
            let mut result = Vec::new();
            for (i, (item, mut child)) in items.into_iter().zip(std::mem::take(orders)).enumerate()
            {
                let field = format!("{path}[{i}]");
                let package = item
                    .as_str()
                    .is_some_and(|s| s.trim_start().to_ascii_lowercase().starts_with(ORG));
                let was_string = item.is_string();
                let before = stripped.len();
                let clean = strip(item, &mut child, &field, stripped);
                if package || (was_string && clean == "" && before < stripped.len()) {
                    continue;
                }
                result.push(clean);
                orders.push(child);
            }
            Value::Array(result)
        }
        (Value::Object(mut obj), Order::Object(fields)) => {
            let mut result = serde_json::Map::new();
            fields.retain_mut(|(k, child)| {
                let Some(v) = obj.remove(k) else {
                    return false;
                };
                let field = format!("{path}.{k}");
                if sensitive(k, &v) {
                    stripped.push(field);
                    return false;
                }
                result.insert(k.clone(), strip(v, child, &field, stripped));
                true
            });
            Value::Object(result)
        }
        (Value::Object(_) | Value::Array(_), _) => unreachable!("order parsed from the same JSON"),
        (v, _) => v,
    }
}
