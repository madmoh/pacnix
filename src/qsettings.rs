//! The INI format of QSettings of Qt 6: reads the values as Qt does and
//! changes only the lines of the declared keys. A value has the text that Qt
//! writes for it, thus types such as @ByteArray and @Variant stay as they are.
use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value as Json};
use std::collections::BTreeMap;
use std::ops::Range;
use toml::{Table, Value};

/// A section header with the group of its keys, or a key with its path and its value.
enum Item {
    Section(String),
    Key { path: String, value: Range<usize> },
}

struct Line {
    span: Range<usize>,
    item: Item,
}

/// The next line with content, as QConfFileSettingsPrivate::readIniLine: its
/// range and the place of its equals sign. Quotes and a backslash continue a line.
fn next_line(text: &[u8], position: &mut usize) -> Option<(Range<usize>, Option<usize>)> {
    let space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r');
    let mut start = *position;
    let (mut quoted, mut equals) = (false, None);
    while start < text.len() && space(text[start]) {
        start += 1;
    }
    let mut i = start;
    while i < text.len() {
        match text[i] {
            b'=' if !quoted && equals.is_none() => equals = Some(i),
            b'\n' | b'\r' if !quoted => break,
            b'\\' => {
                let pair = text.get(i + 1..i + 3);
                i += if pair == Some(b"\r\n") || pair == Some(b"\n\r") { 2 } else { 1 };
            }
            b'"' => quoted = !quoted,
            b';' if i == start => {
                while i < text.len() && !matches!(text[i], b'\n' | b'\r') {
                    i += 1;
                }
                while i < text.len() && space(text[i]) {
                    i += 1;
                }
                start = i;
                continue;
            }
            b';' if !quoted => break,
            _ => {}
        }
        i += 1;
    }
    let end = i.min(text.len());
    *position = end;
    (end > start).then_some((start..end, equals))
}

fn lines(text: &str) -> Vec<Line> {
    let mut position = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let (mut list, mut group) = (Vec::new(), String::new());
    while let Some((span, equals)) = next_line(text.as_bytes(), &mut position) {
        let line = &text[span.clone()];
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split(']').next().unwrap_or(header).trim_ascii();
            group = match name.to_ascii_lowercase().as_str() {
                "general" => String::new(),
                "%general" => format!("{}/", &name[1..]),
                _ => format!("{}/", unescape_key(name)),
            };
            list.push(Line { span, item: Item::Section(group.clone()) });
        } else if let Some(equals) = equals {
            let path = format!("{group}{}", unescape_key(text[span.start..equals].trim_ascii()));
            let value = equals + 1..span.end;
            list.push(Line { span, item: Item::Key { path, value } });
        }
    }
    list
}

fn unescape_key(key: &str) -> String {
    let units: Vec<u16> = key.encode_utf16().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < units.len() {
        let (start, digits) = if units.get(i + 1) == Some(&(b'U' as u16)) { (i + 2, 4) } else { (i + 1, 2) };
        let code = || {
            let hex = String::from_utf16(units.get(start..start + digits)?).ok()?;
            hex.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u16::from_str_radix(&hex, 16).ok())?
        };
        match units[i] {
            0x5c => out.push(b'/' as u16),
            0x25 if let Some(c) = code() => {
                out.push(c);
                i = start + digits - 1;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf16_lossy(&out)
}

fn escape_key(key: &str) -> String {
    key.encode_utf16()
        .map(|c| match u8::try_from(c) {
            Ok(b'/') => "\\".to_string(),
            Ok(b) if b.is_ascii_alphanumeric() || b"_-.".contains(&b) => (b as char).to_string(),
            Ok(b) => format!("%{b:02X}"),
            Err(_) => format!("%U{c:04X}"),
        })
        .collect()
}

/// The strings of a value, as QSettingsPrivate::iniUnescapedStringList: more than one for a list.
fn unescape(value: &str) -> Vec<Vec<u16>> {
    let text = value.as_bytes();
    let (mut list, mut item) = (Vec::new(), Vec::new());
    let (mut in_quotes, mut quoted, mut keep, mut i) = (false, false, 0, 0);
    let skip = |i: &mut usize| {
        while text.get(*i).is_some_and(|b| matches!(b, b' ' | b'\t')) {
            *i += 1;
        }
    };
    // Spaces at the end of a value without quotes do not count.
    let chop = |item: &mut Vec<u16>, keep: usize, quoted: bool| {
        while !quoted && item.len() > keep && matches!(item.last(), Some(0x20 | 0x09)) {
            item.pop();
        }
    };
    skip(&mut i);
    while i < text.len() {
        match text[i] {
            b'\\' => {
                i += 1;
                let Some(&c) = text.get(i) else { break };
                i += value[i..].chars().next().map_or(1, char::len_utf8);
                let radix = if c == b'x' { 16 } else { 8 };
                if let Some(at) = b"abfnrtv\"?'\\".iter().position(|e| *e == c) {
                    item.push(b"\x07\x08\x0c\n\r\t\x0b\"?'\\"[at] as u16);
                } else if c == b'x' || (b'0'..=b'7').contains(&c) {
                    let digit = |i: usize| text.get(i).and_then(|b| (*b as char).to_digit(radix));
                    i -= (radix == 8) as usize;
                    if digit(i).is_some() {
                        let mut code = 0u16;
                        while let Some(d) = digit(i) {
                            code = code.wrapping_mul(radix as u16).wrapping_add(d as u16);
                            i += 1;
                        }
                        item.push(code);
                    }
                } else if matches!((c, text.get(i)), (b'\n', Some(b'\r')) | (b'\r', Some(b'\n'))) {
                    i += 1;
                }
                keep = item.len();
            }
            b'"' => {
                i += 1;
                quoted = true;
                in_quotes = !in_quotes;
                if !in_quotes {
                    skip(&mut i);
                    keep = item.len();
                }
            }
            b',' if !in_quotes => {
                chop(&mut item, keep, quoted);
                list.push(std::mem::take(&mut item));
                (quoted, keep) = (false, 0);
                i += 1;
                skip(&mut i);
            }
            _ => {
                let end = text[i + 1..].iter().position(|b| b"\\\",".contains(b)).map_or(text.len(), |n| i + 1 + n);
                item.extend(value[i..end].encode_utf16());
                i = end;
            }
        }
    }
    chop(&mut item, keep, quoted);
    list.push(item);
    list
}

/// The text that Qt writes for a value, as QSettingsPrivate::iniEscapedStringList.
fn escape(items: &[Vec<u16>]) -> String {
    items.iter().map(|i| escape_item(i)).collect::<Vec<_>>().join(", ")
}

fn escape_item(item: &[u16]) -> String {
    let text = String::from_utf16_lossy(item);
    // Qt escapes the bytes of its binary types.
    let binary = ["@ByteArray(", "@Variant(", "@DateTime("].iter().any(|p| text.starts_with(p));
    let (mut out, mut quotes, mut digit) = (String::new(), false, false);
    for c in text.chars() {
        quotes |= matches!(c, ';' | ',' | '=');
        if digit && c.is_ascii_hexdigit() {
            out += &format!("\\x{:x}", c as u32);
            continue;
        }
        digit = false;
        match c {
            '\0' => {
                out += "\\0";
                digit = true;
            }
            '\x07' => out += "\\a",
            '\x08' => out += "\\b",
            '\x0c' => out += "\\f",
            '\n' => out += "\\n",
            '\r' => out += "\\r",
            '\t' => out += "\\t",
            '\x0b' => out += "\\v",
            '"' | '\\' => out.extend(['\\', c]),
            c if c <= '\x1f' || (c >= '\x7f' && binary) => {
                c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out += &format!("\\x{u:x}"));
                digit = true;
            }
            c => out.push(c),
        }
    }
    if quotes || out.starts_with(' ') || out.ends_with(' ') { format!("\"{out}\"") } else { out }
}

/// The keys of a file with the text of their values. The last line of a key applies.
pub fn parse(text: &str) -> Table {
    let keys = lines(text).into_iter().filter_map(|l| match l.item {
        Item::Key { path, value } => Some((path, Value::String(escape(&unescape(&text[value]))))),
        Item::Section(_) => None,
    });
    keys.collect()
}

/// The declared values as the text that Qt writes. null stays, to remove a key.
pub fn settings(values: &Map<String, Json>) -> Result<Map<String, Json>> {
    let scalar = |v: &Json| -> Result<Vec<u16>> {
        let text = match v {
            Json::String(s) if s.starts_with('@') => format!("@{s}"),
            Json::String(s) => s.clone(),
            Json::Bool(b) => b.to_string(),
            Json::Number(n) if n.is_i64() || n.is_u64() => n.to_string(),
            Json::Number(n) => n.as_f64().context("The number is too large.")?.to_string(),
            _ => anyhow::bail!("Use a string, a number, a Boolean value or a list of them."),
        };
        Ok(text.encode_utf16().collect())
    };
    let text = |v: &Json| -> Result<Json> {
        Ok(match v {
            Json::Null => Json::Null,
            Json::Array(list) if list.is_empty() => Json::String("@Invalid()".into()),
            Json::Array(list) => Json::String(escape(&list.iter().map(scalar).collect::<Result<Vec<_>>>()?)),
            v => Json::String(escape(&[scalar(v)?])),
        })
    };
    values.iter().map(|(k, v)| Ok((k.clone(), text(v).with_context(|| format!("Check the Qt setting {k}"))?))).collect()
}

/// The text with the keys of the table: only the lines of the keys that differ change.
pub fn edit(text: &str, want: &Table) -> Result<String> {
    let now = parse(text);
    let mut list = lines(text);
    // The keys before the first header are in the group General.
    list.insert(0, Line { span: 0..0, item: Item::Section(String::new()) });
    let line_end = |at: usize| match text[at..].find(['\n', '\r']) {
        Some(n) if text[at + n..].starts_with("\r\n") => at + n + 2,
        Some(n) => at + n + 1,
        None => text.len(),
    };
    let mut new: BTreeMap<String, String> = BTreeMap::new();
    for (path, value) in want.iter().filter(|(p, _)| !now.contains_key(*p)) {
        let (group, key) = path.split_at(path.find('/').map_or(0, |i| i + 1));
        *new.entry(group.to_string()).or_default() += &format!("{}={}\n", escape_key(key), value.as_str().unwrap_or_default());
    }
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let headers: Vec<usize> = (0..list.len()).filter(|i| matches!(list[*i].item, Item::Section(_))).collect();
    for (n, &header) in headers.iter().enumerate().rev() {
        let Item::Section(group) = &list[header].item else { continue };
        let end = headers.get(n + 1).copied().unwrap_or(list.len());
        let mut removed = Vec::new();
        for (i, line) in list.iter().enumerate().take(end).skip(header + 1) {
            let Item::Key { path, value } = &line.item else { continue };
            let last = !list[i + 1..].iter().any(|l| matches!(&l.item, Item::Key { path: p, .. } if p == path));
            if now.get(path) == want.get(path) {
                continue;
            }
            match want.get(path).and_then(Value::as_str).filter(|_| last) {
                Some(v) => edits.push((value.clone(), v.to_string())),
                None => {
                    let start = text[..line.span.start].trim_end_matches([' ', '\t']).len();
                    let rest = line_end(line.span.end);
                    // A comment after the value stays.
                    let stop = if text[line.span.end..rest].trim_ascii().is_empty() { rest } else { line.span.end };
                    removed.push(start..stop);
                }
            }
        }
        // The keys before the first header take new keys only when the file has such keys.
        let block = header > 0 || end > 1;
        let start = if header == 0 { 0 } else { line_end(list[header].span.end) };
        if let Some(lines) = block.then(|| new.remove(group)).flatten() {
            let at = if end > header + 1 { line_end(list[end - 1].span.end) } else { start };
            let gap = if at > 0 && !text[..at].ends_with(['\n', '\r']) { "\n" } else { "" };
            edits.push((at..at, format!("{gap}{lines}")));
        } else if header > 0 && !removed.is_empty() {
            // A header goes with the last content of its section.
            let stop = list.get(end).map_or(text.len(), |l| l.span.start);
            let mut left = text[start..stop].to_string();
            removed.iter().rev().for_each(|r| left.replace_range(r.start - start..r.end - start, ""));
            if left.trim_ascii().is_empty() {
                removed = vec![list[header].span.start..stop];
            }
        }
        edits.extend(removed.into_iter().map(|r| (r, String::new())));
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = text.to_string();
    for (range, value) in edits.into_iter().rev() {
        out.replace_range(range, &value);
    }
    for (group, lines) in new {
        let name = match group.trim_end_matches('/') {
            "" => "General".to_string(),
            g if g.eq_ignore_ascii_case("general") => format!("%{g}"),
            g => escape_key(g),
        };
        let gap = if out.is_empty() { "" } else if out.ends_with(['\n', '\r']) { "\n" } else { "\n\n" };
        out += &format!("{gap}[{name}]\n{lines}");
    }
    ensure!(parse(&out) == *want, "pacnix cannot change these settings without a change of other settings. Check the file for a quote without its end.");
    Ok(out)
}
