use crate::generation::{Generation, STATE};
use crate::{cmd, report, run_cmd};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{IsTerminal, Write};
use std::process::Stdio;
use std::sync::Mutex;

/// The accounts that pacnix created, one "user NAME" or "group NAME" a line.
/// Only these go when their declaration goes.
const CREATED: &str = "/var/lib/pacnix/accounts";

/// For each account that existed before pacnix, each value that pacnix
/// changed: the value before the first change and the value of the last apply.
const ORIGINALS: &str = "/var/lib/pacnix/users.json";

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Field {
    original: String,
    applied: String,
}

type Originals = BTreeMap<String, BTreeMap<String, Field>>;

/// The passwords of the new accounts, from the start of the apply. They stay in memory.
pub static PASSWORDS: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

#[derive(Default)]
pub struct Plan {
    groupadd: Vec<(String, Vec<String>)>,
    useradd: Vec<(String, Vec<String>)>,
    usermod: Vec<(String, Vec<String>, Vec<String>)>,
    userdel: Vec<String>,
    groupdel: Vec<String>,
    originals: Originals,
    save: bool,
}

impl Plan {
    pub fn print(&self, l: &mut crate::generation::Lines) {
        l.extend(self.groupadd.iter().map(|(g, _)| (g.clone(), format!("Create group {g}"))));
        l.extend(self.useradd.iter().map(|(u, _)| (u.clone(), format!("Create user {u}"))));
        l.extend(self.usermod.iter().map(|(u, _, what)| (u.clone(), format!("Change user {u}: {}", what.join(", ")))));
        l.extend(self.userdel.iter().map(|u| (u.clone(), format!("Delete user {u} (the home directory stays)"))));
        l.extend(self.groupdel.iter().map(|g| (g.clone(), format!("Delete group {g}"))));
    }
}

/// The fields of a line of /etc/passwd or /etc/group, from getent.
pub fn entry(db: &str, name: &str) -> Option<Vec<String>> {
    let out = cmd("getent", &[db, name]).output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).trim().split(':').map(String::from).collect())
}

/// The supplementary groups of a user, from /etc/group.
fn supplementary(user: &str) -> BTreeSet<String> {
    let text = std::fs::read_to_string("/etc/group").unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() == 4 && f[3].split(',').any(|m| m == user)).then(|| f[0].to_string())
        })
        .collect()
}

fn created() -> BTreeSet<String> {
    std::fs::read_to_string(CREATED).unwrap_or_default().lines().map(String::from).collect()
}

fn record(add: &[String], remove: &[String]) -> Result<()> {
    let mut set = created();
    set.extend(add.iter().cloned());
    set.retain(|l| !remove.contains(l));
    std::fs::create_dir_all(STATE)?;
    std::fs::write(CREATED, set.into_iter().map(|l| l + "\n").collect::<String>())?;
    Ok(())
}

pub fn plan(g: &Generation, old: &Generation) -> Result<Plan> {
    let mut plan = Plan::default();
    let (users, groups) = (&g.m.users.users, &g.m.users.groups);
    for (name, grp) in groups {
        if entry("group", name).is_none() {
            let mut args = Vec::new();
            if let Some(gid) = grp.gid {
                args.extend(["-g".to_string(), gid.to_string()]);
            }
            plan.groupadd.push((name.clone(), args));
        }
    }
    let mine = created();
    let before: Originals = std::fs::read(ORIGINALS).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let saved = |name: &String| before.get(name).cloned().unwrap_or_default();
    let names: BTreeSet<&String> = users.keys().chain(before.keys()).collect();
    for name in names {
        let Some(u) = users.get(name) else {
            if let Some(f) = entry("passwd", name) {
                modify(&mut plan, name, &f, None, saved(name));
            }
            continue;
        };
        let Some(f) = entry("passwd", name) else {
            let mut args = vec!["-m".to_string(), "-d".to_string(), u.home.clone()];
            let opt = |flag: &str, v: &Option<String>| v.iter().flat_map(|v| [flag.to_string(), v.clone()]).collect::<Vec<_>>();
            args.extend(opt("-u", &u.uid.map(|i| i.to_string())));
            args.extend(opt("-g", &u.group));
            args.extend(opt("-s", &u.shell));
            args.extend(opt("-c", &u.description));
            if !u.extra_groups.is_empty() {
                args.extend(["-G".to_string(), u.extra_groups.join(",")]);
            }
            plan.useradd.push((name.clone(), args));
            continue;
        };
        if let Some(uid) = u.uid.filter(|uid| f.get(2) != Some(&uid.to_string())) {
            bail!("users.users.{name}.uid is {uid}, and the existing account has the ID {}. pacnix does not change the ID of an account.", f[2]);
        }
        modify(&mut plan, name, &f, Some(u), saved(name));
        // pacnix deletes an account that it created: it keeps no originals for it.
        if mine.contains(&format!("user {name}")) {
            plan.originals.remove(name);
        }
    }
    plan.save = plan.originals != before;
    let gone = |kind: &str, name: &String, declared: bool| !declared && mine.contains(&format!("{kind} {name}"));
    plan.userdel = old.m.users.users.keys().filter(|n| gone("user", n, users.contains_key(*n)) && entry("passwd", n).is_some()).cloned().collect();
    plan.groupdel = old.m.users.groups.keys().filter(|n| gone("group", n, groups.contains_key(*n)) && entry("group", n).is_some()).cloned().collect();
    Ok(plan)
}

/// The usermod of an existing account: the declared values, and the values
/// from before pacnix of the fields that have no declaration, while they
/// have the value of the last apply.
fn modify(plan: &mut Plan, name: &str, f: &[String], u: Option<&crate::generation::User>, mut record: BTreeMap<String, Field>) {
    let group = |gid: &str| entry("group", gid).map(|e| e[0].clone()).unwrap_or_else(|| gid.to_string());
    let mut groups: Vec<String> = u.map(|u| u.extra_groups.clone()).unwrap_or_default();
    groups.sort();
    let current: Vec<String> = supplementary(name).into_iter().collect();
    let fields = [
        ("shell", "-s", f[6].clone(), u.and_then(|u| u.shell.clone())),
        ("description", "-c", f[4].clone(), u.and_then(|u| u.description.clone())),
        ("primary group", "-g", group(&f[3]), u.and_then(|u| u.group.clone())),
        ("groups", "-G", current.join(","), u.map(|_| groups.join(","))),
    ];
    let (mut args, mut what) = (Vec::new(), Vec::new());
    for (field, flag, now, want) in fields {
        let (value, note) = match (want, record.remove(field)) {
            (Some(want), r) => {
                // A value that the account had already is no change of pacnix.
                if let Some(original) = r.map(|r| r.original).or_else(|| (now != want).then(|| now.clone())) {
                    plan.originals.entry(name.to_string()).or_default().insert(field.to_string(), Field { original, applied: want.clone() });
                }
                (want, "")
            }
            (None, Some(r)) if r.applied == now => (r.original, " (the state before pacnix)"),
            (None, _) => continue,
        };
        if value != now {
            args.extend([flag.to_string(), value.clone()]);
            let shown = if value.is_empty() && field == "groups" { "none" } else { &value };
            what.push(format!("{field} {shown}{note}"));
        }
    }
    if !args.is_empty() {
        plan.usermod.push((name.to_string(), args, what));
    }
}

/// Asks for the password of each account that the apply creates, at the
/// start of the apply, before any change. Without a terminal, the account has
/// no password, and the summary says so.
pub fn ask_passwords(plan: &Plan) -> Result<()> {
    if !std::io::stdin().is_terminal() {
        return Ok(());
    }
    let mut passwords = PASSWORDS.lock().unwrap();
    for (name, _) in &plan.useradd {
        while !passwords.contains_key(name) {
            let first = rpassword::prompt_password(format!("Password of the new user {name}: "))?;
            let again = rpassword::prompt_password(format!("Password of the new user {name} again: "))?;
            if first == again && !first.is_empty() {
                passwords.insert(name.clone(), first);
            } else {
                say!("• The passwords are empty or not equal. Type them again.");
            }
        }
    }
    Ok(())
}

pub fn apply(plan: &Plan) -> Result<()> {
    for (name, args) in &plan.groupadd {
        run_cmd(cmd("groupadd", &[]).args(args).arg(name))?;
        record(&[format!("group {name}")], &[])?;
    }
    for (name, args) in &plan.useradd {
        run_cmd(cmd("useradd", &[]).args(args).arg(name))?;
        record(&[format!("user {name}")], &[])?;
        match PASSWORDS.lock().unwrap().remove(name) {
            Some(password) => {
                let mut c = cmd("chpasswd", &[]).stdin(Stdio::piped()).spawn()?;
                writeln!(c.stdin.take().unwrap(), "{name}:{password}")?;
                if !c.wait()?.success() {
                    bail!("chpasswd failed for the user {name}");
                }
            }
            None => report::last(format!("• The new user {name} has no password. Set it with: passwd {name}")),
        }
    }
    for (name, args, _) in &plan.usermod {
        run_cmd(cmd("usermod", &[]).args(args).arg(name))?;
    }
    if plan.save {
        std::fs::create_dir_all(STATE)?;
        std::fs::write(ORIGINALS, serde_json::to_vec(&plan.originals)?)?;
    }
    for name in &plan.userdel {
        run_cmd(cmd("userdel", &[name]))?;
        record(&[], &[format!("user {name}")])?;
    }
    for name in &plan.groupdel {
        run_cmd(cmd("groupdel", &[name]))?;
        record(&[], &[format!("group {name}")])?;
    }
    Ok(())
}
