//! Files that follow a file of an installed package: a copy, for example of an
//! EFI binary, or a desktop entry with declared changes. Apply writes them, and
//! a pacman hook of the configuration writes them again after a transaction.
use crate::generation::FileSpec;
use crate::{files, report};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::os::fd::AsRawFd;

/// The pacman hook, which nix/lib.nix adds to the declared files.
pub const HOOK: &str = "/etc/pacman.d/hooks/95-pacnix-package-files.hook";
/// The digest of the content that pacnix wrote last, by path. The package can
/// be gone when the declaration goes, thus its file cannot tell this.
const RECORD: &str = "/var/lib/pacnix/package-files.json";

pub type Record = BTreeMap<String, String>;

pub fn record() -> Result<Record> {
    match std::fs::read(RECORD) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Record::new()),
        r => serde_json::from_slice(&r?).with_context(|| format!("read {RECORD}")),
    }
}

pub fn save(record: &Record) -> Result<()> {
    let new = format!("{RECORD}.new");
    std::fs::write(&new, serde_json::to_vec(record)?)?;
    std::fs::File::open(&new)?.sync_all()?;
    Ok(std::fs::rename(&new, RECORD)?)
}

/// Waits for the other process that writes these files: an apply or the hook of a pacman transaction.
pub fn lock() -> Result<std::fs::File> {
    let f = std::fs::File::create("/run/lock/pacnix-package-files.lock")?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(std::io::Error::last_os_error()).context("lock the package files");
    }
    Ok(f)
}

/// The declared changes of a desktop entry. None removes a key.
#[derive(Deserialize, Clone, PartialEq)]
pub struct Desktop {
    settings: Keys,
    actions: BTreeMap<String, Keys>,
}

type Keys = BTreeMap<String, Option<String>>;

impl Desktop {
    /// Changes only the lines of the declared keys. An action that the package does not have stays absent.
    fn edit(&self, data: &[u8]) -> Vec<u8> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        let mut group: Vec<&[u8]> = Vec::new();
        let mut keys: Option<&Keys> = None;
        let mut flush = |group: &mut Vec<&[u8]>, keys: Option<&Keys>| out.extend(change(std::mem::take(group), keys));
        for line in data.strip_suffix(b"\n").unwrap_or(data).split(|b| *b == b'\n') {
            if let Some(name) = line.trim_ascii().strip_prefix(b"[").and_then(|l| l.strip_suffix(b"]")) {
                flush(&mut group, keys);
                keys = match name.strip_prefix(b"Desktop Action ") {
                    Some(action) => std::str::from_utf8(action).ok().and_then(|a| self.actions.get(a)),
                    None => (name == b"Desktop Entry").then_some(&self.settings),
                };
            }
            group.push(line);
        }
        flush(&mut group, keys);
        let mut text = out.join(&b'\n');
        text.push(b'\n');
        text
    }
}

/// The lines of a group with the declared keys: a key keeps its line, and a new key goes to the end of the group.
fn change(group: Vec<&[u8]>, keys: Option<&Keys>) -> Vec<Vec<u8>> {
    let mut left = keys.cloned().unwrap_or_default();
    let mut lines: Vec<Vec<u8>> = Vec::new();
    for line in group {
        let key = line.iter().position(|b| *b == b'=').and_then(|i| std::str::from_utf8(line[..i].trim_ascii()).ok());
        match key.filter(|k| keys.is_some_and(|d| d.contains_key(*k))) {
            Some(key) => lines.extend(left.remove(key).flatten().map(|v| format!("{key}={v}").into_bytes())),
            None => lines.push(line.to_vec()),
        }
    }
    let end = lines.iter().rposition(|l| !l.trim_ascii().is_empty()).map_or(0, |i| i + 1);
    let new = left.into_iter().filter_map(|(k, v)| Some(format!("{k}={}", v?).into_bytes()));
    lines.splice(end..end, new);
    lines
}

/// The content of a file that follows a package file. None: no installed package has the package file.
pub fn content(spec: &FileSpec) -> Result<Option<Vec<u8>>> {
    let data = match std::fs::read(&spec.source) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        r => r.with_context(|| format!("read package file {}", spec.source))?,
    };
    Ok(Some(match &spec.desktop {
        Some(d) => d.edit(&data),
        None => data,
    }))
}

/// A changed desktop entry whose application is not installed: the file does not exist until a package brings the entry.
pub fn waits(spec: &FileSpec) -> bool {
    spec.desktop.is_some() && !std::path::Path::new(&spec.source).exists()
}

/// The place of the checksum and of the entry of the certificate table in an EFI binary, and the start of its signatures.
fn signature(data: &[u8]) -> Option<(usize, usize, usize)> {
    let u32_at = |i: usize| Some(u32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?) as usize);
    let header = u32_at(0x3c).filter(|_| data.starts_with(b"MZ"))?;
    let optional = header.checked_add(24).filter(|_| data.get(header..header + 4) == Some(b"PE\0\0"))?;
    let table = optional + match data.get(optional..optional + 2)? {
        [0x0b, 0x01] => 128,
        [0x0b, 0x02] => 144,
        _ => return None,
    };
    let (start, size) = (u32_at(table)?, u32_at(table + 4)?);
    let signed = start > table && size > 0 && start <= data.len();
    Some((optional + 64, table, if signed { start } else { data.len() }))
}

/// The SHA-256 of a content. For an EFI binary, the signatures do not count, as in its Authenticode hash.
pub fn digest(data: &[u8]) -> String {
    let mut hash = Sha256::new();
    match signature(data) {
        Some((checksum, table, end)) if table + 8 <= end => {
            hash.update(&data[..checksum]);
            hash.update(&data[checksum + 4..table]);
            hash.update(&data[table + 8..end]);
            // A signature starts at a multiple of 8 bytes.
            hash.update(&[0; 8][..end.next_multiple_of(8) - end]);
        }
        _ => hash.update(data),
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether the file on disk has the content of the package file.
pub fn current(path: &str, spec: &FileSpec) -> bool {
    let want = content(spec).ok().flatten().map(|d| digest(&d));
    want.is_some() && want == std::fs::read(path).ok().map(|d| digest(&d))
}

/// The pacman hook: writes the files of the active generation that follow a
/// package file again. A copy whose package file is gone stays, for example an
/// EFI binary that a boot entry needs.
pub fn refresh() -> Result<()> {
    let _lock = lock()?;
    let Some(mut g) = crate::generation::active()? else { return Ok(()) };
    let mut failed = false;
    let all = std::mem::take(&mut g.m.files);
    for (path, spec) in all.into_iter().filter(|(_, s)| s.package && (s.desktop.is_some() || std::path::Path::new(&s.source).exists())) {
        match files::check_mount(&g, &path) {
            Ok(()) => _ = g.m.files.insert(path, spec),
            Err(e) => {
                esay!("• Error: {path} stays as it is: {e:#}");
                failed = true;
            }
        }
    }
    let plan = files::plan(&g, std::slice::from_ref(&g))?;
    let changed = files::apply(&g, &plan)?;
    files::run_triggers(&plan, &changed)?;
    if failed || report::failed() {
        bail!("some files do not have the content of their package files. Correct the cause, then run pacnix apply --no-upgrade.");
    }
    Ok(())
}
