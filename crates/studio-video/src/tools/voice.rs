//! Validate voice documents and preserve recorded sentence state across ordered edits.

use super::hash::sha256_hex;
use super::json_order::{Order, stringify};
use super::node_io::{apply_patches, edit_file};
use super::{Result, ToolError};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

fn invalid(msg: &str) -> ToolError {
    ToolError::Invalid(msg.into())
}

fn object(v: &Value, allowed: &[&str]) -> Result<()> {
    if !v
        .as_object()
        .is_some_and(|o| o.keys().all(|k| allowed.contains(&k.as_str())))
    {
        return Err(invalid("unsupported voice document field or object"));
    }
    Ok(())
}

fn text(v: &Value, max: usize) -> bool {
    v.as_str()
        .is_some_and(|s| !s.contains('\0') && s.encode_utf16().count() <= max)
}

fn lower_hex(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn voice_id(v: &Value) -> bool {
    v.as_str()
        .and_then(|s| s.strip_prefix("m_"))
        .is_some_and(|s| lower_hex(s, 32))
}

fn nonnegative(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| *n >= 0.0)
}

fn iso_date(raw: &str) -> bool {
    fn digits(s: &str, width: usize) -> Option<u32> {
        (s.len() == width && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    }
    let raw = raw.trim();
    let (date, time) = raw
        .split_once(['T', 't', ' '])
        .map_or((raw, None), |(d, t)| (d, Some(t)));
    let (sign, date) = date
        .strip_prefix('-')
        .map(|s| (-1, s))
        .or_else(|| date.strip_prefix('+').map(|s| (1, s)))
        .unwrap_or((0, date));
    let mut parts = date.split('-');
    let year = parts.next().unwrap_or("");
    let Some(year) = digits(year, if sign == 0 { 4 } else { 6 }) else {
        return false;
    };
    if sign < 0 && year == 0 {
        return false;
    }
    let year = if sign < 0 {
        -(year as i32)
    } else {
        year as i32
    };
    let Some(month) = digits(parts.next().unwrap_or("01"), 2).filter(|v| (1..=12).contains(v))
    else {
        return false;
    };
    let Some(day) = digits(parts.next().unwrap_or("01"), 2).filter(|v| (1..=31).contains(v)) else {
        return false;
    };
    if (year, month, day) < (-271821, 4, 20) || (year, month, day) > (275760, 9, 13) {
        return false;
    }
    if parts.next().is_some() {
        return false;
    }
    let Some(time) = time else {
        return true;
    };
    let time = if let Some((clock, zone)) = time.split_once(['+', '-']) {
        if !matches!(zone.len(), 4 | 5) || zone.len() == 5 && zone.as_bytes()[2] != b':' {
            return false;
        }
        let zone = zone.replace(':', "");
        if zone.len() != 4
            || !zone.is_ascii()
            || !digits(&zone[..2], 2).is_some_and(|h| h < 24)
            || !digits(&zone[2..], 2).is_some_and(|m| m < 60)
        {
            return false;
        }
        clock
    } else {
        time.strip_suffix(['Z', 'z']).unwrap_or(time)
    };
    let mut clock = time.split(':');
    let Some(h) = clock.next().and_then(|s| digits(s, 2)) else {
        return false;
    };
    let Some(m) = clock.next().and_then(|s| digits(s, 2)) else {
        return false;
    };
    let seconds = clock.next().unwrap_or("00");
    let (s, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
    digits(s, 2).is_some_and(|s| {
        h <= 24
            && m < 60
            && s < 60
            && (h < 24 || (m == 0 && s == 0 && fraction.bytes().all(|b| b == b'0')))
    }) && !fraction.is_empty()
        && fraction.bytes().all(|b| b.is_ascii_digit())
        && clock.next().is_none()
}

// Existing documents also use the RFC-style and numeric dates accepted by Date.parse.
fn legacy_date(raw: &str) -> bool {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = raw.trim().to_ascii_lowercase();
    if !lower.is_ascii() || lower.is_empty() {
        return false;
    }
    let mut numbers = Vec::new();
    let mut month = None;
    let mut clock = false;
    for token in lower
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | '(' | ')'))
        .filter(|s| !s.is_empty())
    {
        if token.contains(':') {
            if clock || !iso_date(&format!("2000-01-01T{token}")) {
                return false;
            }
            clock = true;
            continue;
        }
        let offset = token.strip_prefix("gmt").unwrap_or(token);
        if clock
            && offset.starts_with(['+', '-'])
            && offset[1..].len() <= 4
            && offset[1..].bytes().all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if matches!(
            token,
            "gmt"
                | "utc"
                | "ut"
                | "z"
                | "est"
                | "edt"
                | "cst"
                | "cdt"
                | "mst"
                | "mdt"
                | "pst"
                | "pdt"
                | "am"
                | "pm"
        ) {
            continue;
        }
        for part in token.split(['-', '/', '.']).filter(|p| !p.is_empty()) {
            if let Ok(n) = part.parse::<u32>() {
                numbers.push(n);
                continue;
            }
            let first = part.get(..3).unwrap_or("");
            if let Some(i) = MONTHS.iter().position(|m| *m == first) {
                if month.replace(i + 1).is_some() {
                    return false;
                }
            } else if !matches!(first, "mon" | "tue" | "wed" | "thu" | "fri" | "sat" | "sun") {
                return false;
            }
        }
    }
    let day = |v: u32| (1..=31).contains(&v);
    let mon = |v: u32| (1..=12).contains(&v);
    let year = |v: u32| v <= 275760;
    if month.is_some() {
        match numbers.as_slice() {
            [n] => year(*n),
            [d, y] => day(*d) && year(*y) || year(*d) && day(*y),
            _ => false,
        }
    } else {
        match numbers.as_slice() {
            [n] => *n <= 12 || (32..=275760).contains(n),
            [m, d] if mon(*m) => day(*d),
            [y, m] => year(*y) && (*y == 0 || *y >= 32) && mon(*m),
            [m, d, y] if mon(*m) => day(*d) && year(*y),
            [y, m, d] => year(*y) && (*y == 0 || *y >= 32) && mon(*m) && day(*d),
            _ => false,
        }
    }
}

fn valid_date(raw: &str) -> bool {
    iso_date(raw) || legacy_date(raw)
}

pub(super) fn now_iso() -> String {
    let raw_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ms = i64::try_from(raw_ms).unwrap_or(i64::MAX);
    let seconds = ms / 1000;
    // Convert days since Unix epoch to the proleptic Gregorian civil date.
    let z = seconds / 86400 + 719468;
    let era = z / 146097;
    let doe = z % 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let day_of_year = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60,
        ms % 1000
    )
}

fn validate_audio(a: &Value, files: &mut HashSet<String>) -> Result<()> {
    object(a, &["file", "duration", "sha256", "sampleRate"])?;
    let file = a["file"].as_str().unwrap_or("");
    if !text(&a["file"], 500)
        || file.contains(['\\', ':'])
        || file.split('/').any(|p| matches!(p, "" | "." | ".."))
        || !nonnegative(&a["duration"]).is_some_and(|n| n > 0.0 && n <= 36000.0)
        || !a["sha256"].as_str().is_some_and(|s| lower_hex(s, 64))
        || a.get("sampleRate")
            .is_some_and(|v| !v.as_f64().is_some_and(|n| n > 0.0 && n.fract() == 0.0))
    {
        return Err(invalid("invalid voice audio metadata or relative path"));
    }
    if !files.insert(file.into()) {
        return Err(invalid("duplicate voice audio file"));
    }
    Ok(())
}

fn validate_sentence(
    row: &Value,
    ids: &mut HashSet<String>,
    files: &mut HashSet<String>,
) -> Result<()> {
    object(
        row,
        &[
            "id",
            "text",
            "voice",
            "gapAfter",
            "state",
            "error",
            "audio",
            "recognized",
            "diff",
            "words",
        ],
    )?;
    let id = row["id"].as_str().unwrap_or("");
    if id.is_empty()
        || id.len() > 80
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || !ids.insert(id.into())
        || !text(&row["text"], 20000)
        || !matches!(
            row["state"].as_str(),
            Some("empty" | "ready" | "stale" | "failed")
        )
    {
        return Err(invalid("invalid sentence id, text or state"));
    }
    if row.get("voice").is_some_and(|v| !voice_id(v))
        || row
            .get("gapAfter")
            .is_some_and(|v| !nonnegative(v).is_some_and(|n| n <= 60.0))
        || row.get("error").is_some_and(|v| !text(v, 2000))
        || row.get("recognized").is_some_and(|v| !text(v, 40000))
    {
        return Err(invalid("invalid sentence voice, gap or transcript"));
    }
    if !row["audio"].is_null() {
        validate_audio(&row["audio"], files)?;
    } else if row["state"] == "ready" {
        return Err(invalid("ready sentence is missing audio"));
    }
    if let Some(diff) = row.get("diff") {
        let valid = diff.as_array().is_some_and(|arr| {
            arr.len() <= 40000
                && arr.iter().all(|d| {
                    matches!(
                        d["op"].as_str(),
                        Some("equal" | "insert" | "delete" | "replace")
                    ) && text(&d["text"], 40000)
                        && d.get("spoken").is_none_or(|v| text(v, 40000))
                })
        });
        if !valid {
            return Err(invalid("invalid sentence diff"));
        }
    }
    if let Some(words) = row.get("words") {
        let words = words
            .as_array()
            .filter(|a| a.len() <= 20000)
            .ok_or_else(|| invalid("invalid word list"))?;
        let duration = row["audio"]["duration"]
            .as_f64()
            .ok_or_else(|| invalid("word times require audio"))?;
        let mut at = 0.0;
        for word in words {
            object(word, &["text", "start", "end"])?;
            let start = nonnegative(&word["start"]).ok_or_else(|| invalid("invalid word start"))?;
            let end = nonnegative(&word["end"]).ok_or_else(|| invalid("invalid word end"))?;
            if !text(&word["text"], 2000) || start < at || end < start || end > duration + 0.05 {
                return Err(invalid("word time out of bounds or out of order"));
            }
            at = start;
        }
    }
    Ok(())
}

pub fn validate_voice(v: &Value) -> Result<Value> {
    check_voice(v)?;
    Ok(v.clone())
}

fn check_voice(v: &Value) -> Result<()> {
    object(
        v,
        &[
            "version",
            "title",
            "voice",
            "sentences",
            "audio",
            "updatedAt",
        ],
    )?;
    if v["version"].as_f64() != Some(1.0)
        || !text(&v["title"], 200)
        || !v.get("voice").is_some_and(|v| v.is_null() || voice_id(v))
        || !text(&v["updatedAt"], 40)
        || !v["updatedAt"].as_str().is_some_and(valid_date)
    {
        return Err(invalid(
            "invalid voice document version, title, voice or timestamp",
        ));
    }
    let rows = v["sentences"]
        .as_array()
        .filter(|a| a.len() <= 500)
        .ok_or_else(|| invalid("voice document exceeds 500 sentences or lacks sentences"))?;
    if stringify(v, &Order::Scalar, false).encode_utf16().count() > 1024 * 1024 {
        return Err(invalid("voice document exceeds 1 MiB"));
    }
    let mut ids = HashSet::new();
    let mut files = HashSet::new();
    for row in rows {
        validate_sentence(row, &mut ids, &mut files)?;
    }
    if !v["audio"].is_null() {
        validate_audio(&v["audio"], &mut files)?;
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct VoiceTiming {
    pub sentences: Vec<Value>,
    pub duration: f64,
}

pub fn timing(doc: &Value) -> Result<VoiceTiming> {
    let rows = doc["sentences"]
        .as_array()
        .filter(|rows| rows.iter().all(Value::is_object))
        .ok_or_else(|| invalid("expected voice sentence objects"))?;
    let duration = |r: &Value| r["audio"]["duration"].as_f64().unwrap_or(0.0);
    let last = rows.iter().rposition(|r| duration(r) > 0.0);
    let mut time = 0.0;
    let sentences = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let mut timed = r.clone();
            timed["start"] = json!(time);
            let dur = duration(r);
            time += dur;
            timed["end"] = json!(time);
            if dur > 0.0 && last.is_some_and(|last| i < last) {
                time += r["gapAfter"].as_f64().unwrap_or(0.0);
            }
            timed
        })
        .collect();
    Ok(VoiceTiming {
        sentences,
        duration: time,
    })
}

fn edited(old: &Value, patch: &Value, order: &Order) -> Result<(Value, Order)> {
    check_voice(old)?;
    object(patch, &["title", "voice", "sentences"])?;
    let voice = patch.get("voice").unwrap_or(&old["voice"]);
    let old_rows = old["sentences"]
        .as_array()
        .ok_or_else(|| invalid("expected voice sentences array"))?;
    let keys = ["id", "text", "voice", "gapAfter"];
    let patch_rows = patch
        .get("sentences")
        .map(|v| {
            v.as_array()
                .ok_or_else(|| invalid("sentences must be an array"))
        })
        .transpose()?;
    let rows = patch_rows.unwrap_or(old_rows);
    if rows.len() > 500 {
        return Err(invalid("voice document exceeds 500 sentences"));
    }
    // Validation guarantees unique old IDs. Match reordered sentences in O(old + new).
    let positions: HashMap<_, _> = old_rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((row["id"].as_str()?, i)))
        .collect();
    let mut sentences = Vec::with_capacity(rows.len());
    let mut orders = Vec::with_capacity(rows.len());
    for row in rows {
        if patch_rows.is_some() {
            object(row, &keys)?;
        }
        let (Some(id), Some(_)) = (row["id"].as_str(), row["text"].as_str()) else {
            return Err(invalid("sentence requires id and text"));
        };
        let prev = positions.get(id).copied();
        let mut next = prev.map_or_else(|| json!({"state":"empty"}), |i| old_rows[i].clone());
        let mut ord = prev.map_or_else(
            || Order::fields(&["state"]),
            |i| order.field("sentences").index(i).clone(),
        );
        for key in keys {
            if let Some(v) = row.get(key) {
                next[key] = v.clone();
                ord.set(key, Order::Scalar);
            } else if let Some(obj) = next.as_object_mut() {
                obj.remove(key);
            }
        }
        if let Some(i) = prev {
            let old_row = &old_rows[i];
            if old_row["text"] != row["text"]
                || old_row.get("voice").unwrap_or(&old["voice"])
                    != row.get("voice").unwrap_or(voice)
            {
                next["state"] = json!("stale");
                if let Some(obj) = next.as_object_mut() {
                    for k in ["error", "recognized", "diff"] {
                        obj.remove(k);
                    }
                }
            }
        }
        sentences.push(next);
        orders.push(ord);
    }
    let mut doc = json!({"version":1,"title":patch.get("title").filter(|v| !v.is_null()).unwrap_or(&old["title"]),
        "voice":voice,"sentences":sentences,"updatedAt":now_iso()});
    let mut doc_order = Order::fields(&["version", "title", "voice", "sentences", "updatedAt"]);
    doc_order.set("sentences", Order::Array(orders));
    if doc["sentences"] == old["sentences"] && !old["audio"].is_null() {
        doc["audio"] = old["audio"].clone();
        doc_order.set("audio", order.field("audio").clone());
    }
    check_voice(&doc)?;
    Ok((doc, doc_order))
}

pub fn edit_voice(old: &Value, patch: &Value) -> Result<Value> {
    Ok(edited(old, patch, &Order::Scalar)?.0)
}

fn parse(raw: &str) -> Result<(Value, Order)> {
    let raw = raw.trim_start_matches('\u{feff}');
    let doc = serde_json::from_str(raw)?;
    check_voice(&doc)?;
    Ok((doc, serde_json::from_str(raw)?))
}

pub fn voice_hash(text: &str) -> String {
    sha256_hex(text)
}

pub fn voice_update(root: &Path, args: &Value) -> Result<Value> {
    edit_file(root, args, true, |target, current| {
        let (doc, order) = if let Some(text) = args["text"].as_str() {
            parse(text)?
        } else if args["patch"].is_array() {
            let text =
                current.ok_or_else(|| invalid("cannot apply text patch to missing voice file"))?;
            parse(&apply_patches(text, &args["patch"])?)?
        } else {
            let (old, order) = match current {
                Some(text) => parse(text)?,
                None => {
                    let name = target
                        .rel_path
                        .rsplit('/')
                        .next()
                        .unwrap_or(target.rel_path.as_str());
                    let title = args["patch"]["title"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| name.strip_suffix(".voice.json").unwrap_or(name));
                    (
                        json!({"version":1,"title":title,"voice":null,"sentences":[],"updatedAt":now_iso()}),
                        Order::Scalar,
                    )
                }
            };
            edited(&old, &args["patch"], &order)?
        };
        let mut bytes = stringify(&doc, &order, true);
        bytes.push('\n');
        let timed = timing(&doc)?;
        let payload = json!({"revision":voice_hash(&bytes),"duration":timed.duration,"sentences":timed.sentences.len(),"document":doc});
        Ok((bytes, payload))
    })
}
