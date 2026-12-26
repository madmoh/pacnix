use crate::generation::{Generation, Lines, STATE};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, fchown};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use toml::{Table, Value};

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    settings: Map<String, Json>,
    #[serde(default)]
    array_keys: BTreeMap<String, String>,
}

// The format of a settings file. A record without it is of a TOML file.
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
enum Format {
    #[default]
    Toml,
    Qt,
}

impl Format {
    fn name(self) -> &'static str {
        match self {
            Self::Toml => "TOML",
            Self::Qt => "Qt settings",
        }
    }

    fn parse(self, text: &str) -> Result<Table> {
        match self {
            Self::Toml => text.parse().map_err(|_| anyhow::anyhow!("Invalid TOML. Check the file syntax.")),
            Self::Qt => Ok(crate::qsettings::parse(text)),
        }
    }

    fn edit(self, text: &str, table: &Table) -> Result<String> {
        match self {
            Self::Toml => Ok(edit(text, table).map_or_else(|| toml::to_string(table), Ok)?),
            Self::Qt => crate::qsettings::edit(text, table),
        }
    }
}

// Only selected leaves enter the private record. TOML literals retain types
// (including dates and non-finite floats) across a JSON round trip.
#[derive(Default, Serialize, Deserialize, PartialEq, Clone)]
struct Tree {
    created: bool,
    fields: BTreeMap<String, Field>,
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
enum Field {
    Default(Vec<u8>),
    Leaf { original: Option<String>, applied: Option<String> },
    Table(Tree),
    Rows { key: String, created: bool, rows: BTreeMap<String, Tree> },
}

impl Field {
    // A table becomes one value. Keep ownership only if every field is ours.
    fn owns(&self, value: &Value) -> bool {
        match self {
            Self::Default(hash) => *hash == digest(&value.to_string()),
            Self::Leaf { original: None, applied: Some(applied) } => *applied == value.to_string(),
            Self::Table(tree) if tree.created => value.as_table().is_some_and(|table| {
                table.len() == tree.fields.len() && table.iter().all(|(name, v)| tree.fields.get(name).is_some_and(|field| field.owns(v)))
            }),
            _ => false,
        }
    }
}

// What an apply does with the original values, for the plan line.
#[derive(Default)]
struct Notes {
    kept: bool,
    restored: bool,
}

fn merge(table: &mut Table, old: Tree, settings: &Map<String, Json>, keys: &BTreeMap<String, String>, notes: &mut Notes) -> Result<Tree> {
    let mut next = Tree {
        created: old.created,
        ..Tree::default()
    };
    let mut fields = old.fields;
    let names: BTreeSet<_> = fields.keys().chain(settings.keys()).cloned().collect();
    for name in names {
        let prior = fields.remove(&name);
        let want = settings.get(&name);
        let mut value = table.remove(&name);
        let field = if let Some(Json::Object(fields)) = want
            && let Some(default) = fields.get("$default")
        {
            ensure!(fields.len() == 1 && !keys.contains_key(&name), "Use tomlDefault for a single field.");
            let initial = Value::deserialize(default)?;
            let owned = value.as_ref().is_none_or(|v| prior.as_ref().is_some_and(|field| field.owns(v)));
            let current = value.get_or_insert(initial);
            owned.then(|| Field::Default(digest(&current.to_string())))
        } else if want.is_none()
            && let Some(field @ Field::Default(_)) = prior
        {
            if value.as_ref().is_some_and(|v| field.owns(v)) {
                value = None;
            }
            None
        } else if keys.contains_key(&name) || matches!(prior, Some(Field::Rows { .. })) {
            rows(&mut value, prior, want, keys.get(&name), notes)?
        } else if want.is_some_and(Json::is_object) || matches!(prior, Some(Field::Table(_))) {
            let previous = match prior {
                Some(Field::Table(t)) => t,
                None => Tree {
                    created: value.is_none(),
                    ..Tree::default()
                },
                _ => anyhow::bail!("Remove the old declaration before changing the type of {name}."),
            };
            if want.is_none() && !matches!(value, Some(Value::Table(_))) {
                if let Some(v) = value {
                    table.insert(name, v);
                }
                continue;
            }
            let mut sub = value.take().unwrap_or_else(|| Value::Table(Table::new()));
            let t = sub.as_table_mut().context("Expected a TOML table.")?;
            let empty = Map::new();
            let desired = match want {
                Some(j) => j.as_object().context("Remove the table declaration before changing its type.")?,
                None => &empty,
            };
            let tree = merge(t, previous, desired, &BTreeMap::new(), notes)?;
            if !tree.created || !t.is_empty() {
                value = Some(sub);
            }
            want.map(|_| Field::Table(tree))
        } else {
            let current = value.as_ref().map(ToString::to_string);
            let original = match prior {
                Some(Field::Leaf { original, applied }) => {
                    if want.is_none() && current == applied {
                        value = original.as_deref().map(str::parse).transpose()?;
                        notes.restored |= value.is_some();
                    }
                    original
                }
                _ => current.clone(),
            };
            if let Some(j) = want {
                value = if j.is_null() { None } else { Some(Value::deserialize(j)?) };
                notes.kept |= original.is_some() && original == current && current != value.as_ref().map(ToString::to_string);
                Some(Field::Leaf {
                    original,
                    applied: value.as_ref().map(ToString::to_string),
                })
            } else {
                None
            }
        };
        if let Some(v) = value {
            table.insert(name.clone(), v);
        }
        if let Some(f) = field {
            next.fields.insert(name, f);
        }
    }
    Ok(next)
}

fn rows(value: &mut Option<Value>, prior: Option<Field>, want: Option<&Json>, key: Option<&String>, notes: &mut Notes) -> Result<Option<Field>> {
    let (key, created, mut old) = match prior {
        Some(Field::Rows { key: k, created, rows }) if want.is_none() || key == Some(&k) => (k, created, rows),
        None => (key.unwrap().clone(), value.is_none(), BTreeMap::new()),
        _ => anyhow::bail!("Remove the array declaration before changing its identity field."),
    };
    if value.is_none() && want.is_none() {
        return Ok(None);
    }
    let list = value
        .get_or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .context("Expected a TOML array.")?;
    let mut indices = BTreeMap::new();
    let mut duplicates = BTreeSet::new();
    for (i, row) in list.iter().enumerate() {
        ensure!(row.is_table(), "Expected an array of TOML tables.");
        if let Some(id) = row.get(&key).and_then(Value::as_str)
            && indices.insert(id.to_owned(), i).is_some()
        {
            duplicates.insert(id.to_owned());
        }
    }
    ensure!(!duplicates.iter().any(|id| old.contains_key(id)), "Duplicate TOML identity field {key}.");
    let mut next = BTreeMap::new();
    let empty = Vec::new();
    let declared = match want {
        Some(j) => j.as_array().context("Declare a list for each array in arrayKeys.")?,
        None => &empty,
    };
    for row in declared {
        let id = row
            .get(&key)
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
            .with_context(|| format!("Each row needs a nonempty string in {key}."))?;
        ensure!(!duplicates.contains(id), "Duplicate TOML identity field {key}.");
        ensure!(!next.contains_key(id), "Duplicate declaration for the identity field {key}.");
        let index = indices.get(id);
        let i = index.copied().unwrap_or_else(|| {
            list.push(Value::Table(Table::from_iter([(key.clone(), Value::String(id.into()))])));
            list.len() - 1
        });
        let mut fields = row.as_object().unwrap().clone();
        fields.remove(&key);
        let previous = old.remove(id).unwrap_or_else(|| Tree {
            created: index.is_none(),
            ..Tree::default()
        });
        let tree = merge(list[i].as_table_mut().unwrap(), previous, &fields, &BTreeMap::new(), notes)?;
        next.insert(id.to_owned(), tree);
    }
    let mut remove = Vec::new();
    for (id, tree) in old {
        let Some(&i) = indices.get(&id) else { continue };
        let t = list[i].as_table_mut().unwrap();
        let created = tree.created;
        merge(t, tree, &Map::new(), &BTreeMap::new(), notes)?;
        // Keep the identity of any row that still contains application data.
        if created && t.len() == 1 {
            remove.push(i);
        }
    }
    remove.sort_unstable();
    for i in remove.into_iter().rev() {
        list.remove(i);
    }
    if created && list.is_empty() {
        *value = None;
    }
    Ok(want.map(|_| Field::Rows { key, created, rows: next }))
}

// The text of one item, as a plain value, and the reverse.
fn plain(item: &toml_edit::Item) -> Option<Value> {
    let mut doc = toml_edit::DocumentMut::new();
    doc.insert("x", item.clone());
    doc.to_string().parse::<Table>().ok()?.remove("x")
}

fn item(value: &Value) -> Option<toml_edit::Item> {
    let text = toml::to_string(&Table::from_iter([("x".to_owned(), value.clone())])).ok()?;
    text.parse::<toml_edit::DocumentMut>().ok()?.remove("x")
}

// Whether two rows of an array of tables share a field, thus are the same row.
fn same(a: &dyn toml_edit::TableLike, b: &Table) -> bool {
    a.iter().any(|(k, v)| b.get(k).is_some_and(|w| plain(v).as_ref() == Some(w)))
}

// Changes only the items that differ, so that comments and the layout of the others stay.
fn sync(doc: &mut dyn toml_edit::TableLike, want: &Table) -> Option<()> {
    let gone: Vec<String> = doc.iter().map(|(k, _)| k.to_owned()).filter(|k| !want.contains_key(k)).collect();
    gone.iter().for_each(|k| drop(doc.remove(k)));
    for (key, value) in want {
        let Some(old) = doc.get_mut(key) else {
            doc.insert(key, item(value)?);
            continue;
        };
        if plain(old).as_ref() == Some(value) {
            continue;
        }
        match (old, value) {
            (old, Value::Table(t)) if old.is_table_like() => sync(old.as_table_like_mut()?, t)?,
            (toml_edit::Item::ArrayOfTables(rows), Value::Array(list)) if list.iter().all(Value::is_table) => {
                let mut kept = toml_edit::ArrayOfTables::new();
                let mut next = list.iter().filter_map(Value::as_table).peekable();
                let total = rows.len();
                for (i, mut row) in std::mem::take(rows).into_iter().enumerate() {
                    let Some(w) = next.peek() else { break };
                    if same(&row, w) || total - i <= list.len() - kept.len() {
                        sync(&mut row, w)?;
                        kept.push(row);
                        next.next();
                    }
                }
                for w in next {
                    let mut row = toml_edit::Table::new();
                    sync(&mut row, w)?;
                    kept.push(row);
                }
                *rows = kept;
            }
            (old, value) => *old = item(value)?,
        }
    }
    Some(())
}

// The file with the new settings and with the comments and layout of the text, if it agrees.
fn edit(text: &str, table: &Table) -> Option<String> {
    let mut doc = text.parse::<toml_edit::DocumentMut>().ok()?;
    sync(doc.as_table_mut(), table)?;
    let output = doc.to_string();
    (output.parse::<Table>().ok().as_ref() == Some(table)).then_some(output)
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Target {
    user: String,
    home: String,
    uid: u32,
    gid: u32,
    relative: String,
}

#[derive(Serialize, Deserialize)]
struct Record {
    target: Target,
    #[serde(default)]
    format: Format,
    tree: Option<Tree>,
    // If interrupted between the file and record renames, the written
    // version identifies which set of originals applies.
    pending: Option<(Option<Vec<u8>>, Option<Tree>)>,
}

pub struct Change {
    record: Record,
    spec: Option<Spec>,
}

fn digest(text: &str) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).to_vec()
}

fn account(user: &str, relative: &str) -> Result<Option<Target>> {
    let Some(f) = crate::users::entry("passwd", user) else { return Ok(None) };
    ensure!(f.len() >= 6 && f[0] == user && f[5].starts_with('/') && f[5] != "/", "Invalid home account.");
    Ok(Some(Target {
        user: user.into(),
        home: f[5].clone(),
        uid: f[2].parse()?,
        gid: f[3].parse()?,
        relative: relative.into(),
    }))
}

fn pinned(dir: &File) -> PathBuf {
    format!("/proc/self/fd/{}", dir.as_raw_fd()).into()
}

impl Target {
    fn path(&self) -> String {
        format!("{}/{}", self.home, self.relative)
    }

    // Pin each directory while opening its child. Never follow a user link
    // with root privileges, including during an atomic replacement.
    fn parent(&self, create: bool) -> Result<Option<File>> {
        let mut dir = None;
        let parts = std::iter::once(Path::new(&self.home)).chain(Path::new(&self.relative).parent().unwrap().iter().map(Path::new));
        for part in parts {
            let path = dir.as_ref().map_or_else(|| part.to_owned(), |d| pinned(d).join(part));
            let open = || OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&path);
            let file = match open() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if !create {
                        return Ok(None);
                    }
                    ensure!(dir.is_some(), "The home directory is missing.");
                    crate::run_cmd(
                        crate::cmd("mkdir", &["-m", "700", "--"])
                            .arg(part)
                            .current_dir(pinned(dir.as_ref().unwrap()))
                            .gid(self.gid)
                            .uid(self.uid),
                    )?;
                    open()?
                }
                f => f?,
            };
            ensure!(
                file.metadata()?.uid() == self.uid,
                "The user must own the home directory and its subdirectories."
            );
            dir = Some(file);
        }
        Ok(dir)
    }

    fn file(&self, dir: &File) -> PathBuf {
        pinned(dir).join(Path::new(&self.relative).file_name().unwrap())
    }

    fn read(&self) -> Result<Option<(String, u32)>> {
        let Some(dir) = self.parent(false)? else { return Ok(None) };
        let mut f = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.file(&dir))
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            f => f?,
        };
        let meta = f.metadata()?;
        ensure!(
            meta.is_file() && meta.uid() == self.uid && meta.nlink() == 1,
            "Expected a regular file with a single link that the user owns."
        );
        let mut text = String::new();
        f.read_to_string(&mut text)?;
        Ok(Some((text, meta.mode() & 0o7777)))
    }
}

impl Record {
    fn save(&self) -> Result<()> {
        let dir = Path::new(STATE).join("toml");
        let name = digest(&self.target.path()).iter().map(|b| format!("{b:02x}")).collect::<String>();
        let path = dir.join(name);
        if self.tree.is_none() && self.pending.is_none() {
            if path.try_exists()? {
                fs::remove_file(path)?;
            }
            return Ok(());
        }
        fs::DirBuilder::new().mode(0o700).recursive(true).create(&dir)?;
        let mut tmp = NamedTempFile::new_in(&dir)?;
        serde_json::to_writer(&mut tmp, self)?;
        tmp.persist(path)?;
        Ok(())
    }
}

impl Change {
    fn reconcile(&self, write: bool) -> Result<Option<(usize, &'static str)>> {
        let mut target = self.record.target.clone();
        if write && self.spec.is_some() {
            let current = account(&target.user, &target.relative)?.context("The user is missing.")?;
            ensure!(
                current.home == target.home && (target.uid == u32::MAX || current.uid == target.uid),
                "The home account changed."
            );
            target = current;
        }
        let before = if target.uid == u32::MAX { None } else { target.read()? };
        let text = before.as_ref().map(|(s, _)| s.as_str());
        let format = self.record.format;
        let mut table = format.parse(text.unwrap_or(""))?;
        let mut old = self.record.tree.clone();
        if let Some((hash, tree)) = &self.record.pending
            && *hash == text.map(digest)
        {
            old = tree.clone();
        }
        let original = toml::to_string(&table)?;
        let empty = Spec::default();
        let spec = self.spec.as_ref().unwrap_or(&empty);
        ensure!(
            spec.array_keys.keys().all(|k| spec.settings.contains_key(k)),
            "Each array in arrayKeys needs a list in settings."
        );
        let prior = old.clone().unwrap_or_else(|| Tree {
            created: text.is_none(),
            ..Tree::default()
        });
        let mut notes = Notes::default();
        let tree = if text.is_none() && self.spec.is_none() {
            Tree::default()
        } else {
            merge(&mut table, prior, &spec.settings, &spec.array_keys, &mut notes)?
        };
        let output = toml::to_string(&table)?;
        let delete = tree.created && table.is_empty();
        let next = self.spec.as_ref().filter(|_| !delete).map(|_| tree);
        let action = match before.as_ref() {
            None if !table.is_empty() => Some(0),
            Some(_) if delete => Some(2),
            Some((_, mode)) if output != original || (self.spec.is_some() && *mode != 0o600) => Some(1),
            _ => None,
        };
        let note = match (action, self.spec.is_some()) {
            (Some(1), _) if notes.restored => " (restoring the original settings)",
            (Some(1), true) if notes.kept => " (pacnix keeps the original settings)",
            (Some(1), false) => " (removing the settings that pacnix made)",
            _ => "",
        };
        let action = action.map(|i| (i, note));
        // The plan also makes the text, thus it refuses a file that apply cannot change.
        let output = if original == output || delete { text.unwrap_or("").to_owned() } else { format.edit(text.unwrap_or(""), &table)? };
        if !write {
            return Ok(action);
        }
        let mut record = Record {
            target,
            format,
            tree: old,
            pending: None,
        };
        if action.is_some() {
            let target = &record.target;
            let dir = target.parent(!delete)?.context("The parent directory changed.")?;
            let path = target.file(&dir);
            let mut file = None;
            let mut hash = None;
            if !delete {
                let mut tmp = NamedTempFile::new_in(pinned(&dir))?;
                tmp.as_file().set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
                tmp.write_all(output.as_bytes())?;
                fchown(tmp.as_file(), Some(target.uid), Some(target.gid))?;
                hash = Some(digest(&output));
                file = Some(tmp);
            }
            ensure!(target.read()? == before, "The file changed during apply. Close the application and try again.");
            record.pending = Some((hash, next.clone()));
            record.save()?;
            match file {
                Some(tmp) => {
                    tmp.persist(path)?;
                }
                None => fs::remove_file(path)?,
            }
        } else if next == record.tree && self.record.pending.is_none() {
            return Ok(None);
        }
        record.pending = None;
        record.tree = next;
        record.save()?;
        Ok(action)
    }

    pub fn apply(&self) -> Result<()> {
        let path = self.record.target.path();
        crate::isolated(&format!("update {} file {path}", self.record.format.name()), || {
            self.reconcile(true)?;
            Ok(())
        })?;
        Ok(())
    }
}

pub fn plan(g: &Generation, lines: &mut [Lines; 3]) -> Result<Vec<Change>> {
    let mut changes = BTreeMap::new();
    match fs::read_dir(Path::new(STATE).join("toml")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        entries => {
            for e in entries? {
                let entry = e?;
                if entry.file_name().as_encoded_bytes().starts_with(b".") {
                    continue;
                }
                let record: Record = serde_json::from_slice(&fs::read(entry.path())?)?;
                changes.insert(record.target.path(), Change { record, spec: None });
            }
        }
    }
    let declared = g.m.toml.iter().map(|f| (Format::Toml, f)).chain(g.m.qsettings.iter().map(|f| (Format::Qt, f)));
    for (format, (user, files)) in declared {
        ensure!(!user.is_empty() && !user.starts_with('-'), "Invalid user of a {} file.", format.name());
        for (relative, spec) in files {
            ensure!(
                relative.split('/').all(|p| !matches!(p, "" | "." | "..")) && !relative.chars().any(char::is_control),
                "Use a relative path inside the home directory."
            );
            ensure!(
                !Path::new(relative).ancestors().skip(1).any(|p| files.contains_key(p.to_str().unwrap())),
                "A settings file cannot contain another file."
            );
            let target = match account(user, relative)? {
                Some(t) => t,
                None => {
                    let u = g.m.users.users.get(user).with_context(|| format!("Unknown user {user} of a {} file.", format.name()))?;
                    Target {
                        user: user.clone(),
                        home: u.home.clone(),
                        uid: u32::MAX,
                        gid: u32::MAX,
                        relative: relative.clone(),
                    }
                }
            };
            let path = target.path();
            ensure!(!g.m.files.contains_key(&path), "Declare {path} in only one place.");
            let change = changes.entry(path.clone()).or_insert_with(|| Change {
                record: Record {
                    target: target.clone(),
                    format,
                    tree: None,
                    pending: None,
                },
                spec: None,
            });
            ensure!(
                change.spec.is_none() && change.record.target.uid == target.uid && change.record.target.user == *user,
                "Conflicting ownership of {path}."
            );
            ensure!(change.record.format == format, "Remove the old declaration of {path} before changing its format.");
            let mut spec = spec.clone();
            if format == Format::Qt {
                spec.settings = crate::qsettings::settings(&spec.settings)?;
            }
            change.spec = Some(spec);
        }
    }
    for (path, change) in &changes {
        if let Some((i, note)) = change.reconcile(false).with_context(|| format!("Check {} file {path}", change.record.format.name()))? {
            let verb = ["Creating", "Changing", "Deleting"][i];
            lines[i].push((path.clone(), format!("{verb} {} file {path}{note}", change.record.format.name())));
        }
    }
    Ok(changes.into_values().collect())
}
