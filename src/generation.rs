use crate::{Ctx, ask, audit, cmd, files, forward, home, notes, package_files, packages, report, run_cmd, secure, trust, units, users};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;

pub const PROFILE: &str = "/nix/var/nix/profiles/pacnix";
pub const STATE: &str = "/var/lib/pacnix";
const PENDING: &str = "/var/lib/pacnix/pending";
const MODULES: &str = "/usr/share/pacnix";
const NIX: [&str; 3] = ["nix", "--extra-experimental-features", "nix-command flakes"];

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Manifest {
    pub packages: Packages,
    pub files: BTreeMap<String, FileSpec>,
    pub units: Units,
    pub triggers: BTreeMap<String, Trigger>,
    pub claims: BTreeMap<String, Claim>,
    pub audit: AuditSpec,
    pub home: BTreeMap<String, Home>,
    pub toml: BTreeMap<String, BTreeMap<String, crate::home_toml::Spec>>,
    pub qsettings: BTreeMap<String, BTreeMap<String, crate::home_toml::Spec>>,
    pub users: Accounts,
    pub mounts: BTreeMap<String, String>,
    pub boot: BootSpec,
    #[serde(rename = "installSteps")]
    pub install_steps: Vec<InstallStep>,
    /// The warnings of the evaluation, with the paths of the flake and of the pacnix modules.
    pub warnings: Vec<String>,
}

/// A setup step that waits for its prerequisites.
#[derive(Deserialize, Clone)]
pub struct InstallStep {
    pub name: String,
    pub message: Option<String>,
    pub check: Option<NoteCheck>,
    pub after: Vec<String>,
    pub action: Option<Vec<String>>,
    #[serde(default, rename = "actionAsRoot")]
    pub action_as_root: bool,
}

/// A command that tells if a setup step is done.
#[derive(Deserialize, Clone)]
pub struct NoteCheck {
    pub user: String,
    pub command: Vec<String>,
    #[serde(rename = "rebootExitStatus")]
    pub reboot_exit_status: Option<i32>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct BootSpec {
    #[serde(rename = "secureBoot")]
    pub secure_boot: SecureBoot,
    /// The declared device of the EFI system partition.
    #[serde(rename = "espDevice")]
    pub esp_device: Option<String>,
    pub luks: BTreeMap<String, Luks>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct SecureBoot {
    pub enable: bool,
    #[serde(rename = "dbAdditions")]
    pub db_additions: Vec<String>,
    pub files: Vec<SignedFile>,
    pub esp: String,
}

#[derive(Deserialize, Default, Clone)]
pub struct SignedFile {
    pub path: String,
    pub output: String,
    pub required: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Luks {
    pub device: String,
    pub tpm2: Tpm2,
    #[serde(rename = "recoveryKey")]
    pub recovery_key: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Tpm2 {
    pub enable: bool,
    pub pcrs: Vec<u32>,
    pub pin: bool,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Accounts {
    pub users: BTreeMap<String, User>,
    pub groups: BTreeMap<String, Group>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct User {
    pub uid: Option<u32>,
    pub group: Option<String>,
    #[serde(rename = "extraGroups")]
    pub extra_groups: Vec<String>,
    pub shell: Option<String>,
    pub home: String,
    pub description: Option<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Group {
    pub gid: Option<u32>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Packages {
    pub repo: Vec<String>,
    pub aur: Vec<String>,
    pub local: BTreeMap<String, String>,
    pub providers: BTreeMap<String, String>,
    pub versions: BTreeMap<String, String>,
    pub server: Option<String>,
    #[serde(rename = "serverKey")]
    pub server_key: Option<String>,
    pub serve: Serve,
    #[serde(rename = "keepBuildCache")]
    pub keep_build_cache: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Serve {
    pub aur: Vec<String>,
    pub local: BTreeMap<String, String>,
}

#[derive(Deserialize, Clone, PartialEq)]
pub struct FileSpec {
    pub source: String,
    pub target: Option<String>,
    pub mode: Option<String>,
    pub user: String,
    pub group: String,
    /// The source is a file of an installed package, which can change without the configuration.
    #[serde(default)]
    pub package: bool,
    #[serde(default)]
    pub desktop: Option<package_files::Desktop>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Units {
    pub enable: Vec<String>,
    pub disable: Vec<String>,
    pub mask: Vec<String>,
}

#[derive(Deserialize, Clone)]
pub struct Trigger {
    pub paths: Vec<String>,
    pub command: String,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct Claim {
    pub system: Vec<String>,
    pub home: Vec<String>,
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
pub struct AuditSpec {
    /// The claim patterns of the pacnix modules.
    #[serde(default)]
    pub builtin: Vec<String>,
}

#[derive(Deserialize, Clone)]
pub struct Home {
    pub directory: String,
    pub drv: String,
    /// The derivation of home.path, the packages of the home configuration.
    pub path: String,
    /// The home files of an empty home configuration of the user, relative to the home directory.
    #[serde(default)]
    pub support: Vec<String>,
}

#[derive(Clone, Default)]
pub struct Generation {
    pub path: String,
    pub m: Manifest,
}

impl Generation {
    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("read generation {path}"))?;
        let m = serde_json::from_str(&text).with_context(|| format!("parse generation {path}"))?;
        Ok(Generation { path: path.to_string(), m })
    }
}

/// Evaluates the flake and writes the generation to the Nix store. Root
/// evaluates with direct access to the store, without the nix-daemon. The
/// output of Nix shows only at an error: pacnix never writes the lock file.
pub fn build(ctx: &Ctx) -> Result<Generation> {
    let _stage = report::stage("Evaluating the configuration");
    let attr = format!("{}#pacnixConfigurations.\"{}\".generation", ctx.flake, ctx.host);
    let dir = format!("/run/pacnix/eval-{}", std::process::id());
    let result = format!("{dir}/generation");
    std::fs::create_dir_all(&dir)?;
    let mut c = cmd(NIX[0], &NIX[1..]);
    c.args(["eval", "--no-warn-dirty", "--write-to", &result, &attr]);
    if Path::new(MODULES).join("flake.nix").exists() {
        c.args(["--override-input", "pacnix", &format!("path:{MODULES}")]);
    }
    let (status, lines) = forward(&mut c, usize::MAX, true, |_| false)?;
    let path = std::fs::read_to_string(&result);
    let _ = std::fs::remove_dir_all(&dir);
    if !status.success() {
        return Err(crate::failed_with(eval_error(ctx, &lines), &lines));
    }
    let mut g = Generation::load(path?.trim())?;
    g.m.warnings = g.m.warnings.iter().map(|w| local_paths(ctx, w)).collect();
    Ok(g)
}

/// The text with the paths of the flake and of the pacnix modules instead of their copies in the Nix store.
fn local_paths(ctx: &Ctx, text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("/nix/store/") {
        out.push_str(&rest[..i]);
        let path = &rest[i..];
        let end = path.find(['\'', '`', ':', ' ', '"', '\n']).unwrap_or(path.len());
        let (path, after) = path.split_at(end);
        let local = path.split_once("-source/").map(|(_, rel)| rel).and_then(|rel| [ctx.flake.as_str(), MODULES].iter().map(|d| format!("{d}/{rel}")).find(|p| Path::new(p).exists()));
        out.push_str(local.as_deref().unwrap_or(path));
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The error of Nix without its trace and its command: the last error with
/// its location and the suggestion of Nix, with the paths of the flake and of
/// the pacnix modules instead of their copies in the Nix store.
fn eval_error(ctx: &Ctx, lines: &[String]) -> String {
    let start = match lines.iter().rposition(|l| l.trim_start().starts_with("error:")) {
        Some(i) if lines[i].trim() == "error:" => i + 1,
        Some(i) => i,
        None => lines.len().saturating_sub(6),
    };
    let indent = lines.get(start).map_or(0, |l| l.len() - l.trim_start().len());
    let mut text: Vec<String> = lines[start..].iter().map(|l| l[indent.min(l.len() - l.trim_start().len())..].to_string()).collect();
    if let Some(first) = text.first_mut() {
        *first = first.trim_start_matches("error: ").to_string();
    }
    let text = text.join("\n");
    if text.contains("does not provide attribute") && text.contains(&format!("pacnixConfigurations.\"{}\"", ctx.host)) {
        return format!("the flake {} has no host {} in pacnixConfigurations. Add the host to the flake, or give --host with a host of the flake.", ctx.flake, ctx.host);
    }
    let mut out = local_paths(ctx, &text);
    // Nix names only the file of an option that does not exist: the line comes from the first line with the last part of the name.
    // The full name first, then its last part, for a name inside a nested set.
    let option = out.split_once("The option `").and_then(|(_, r)| r.split_once("' does not exist")).map(|(o, _)| o.to_string());
    let file = out.split_once("- In `").and_then(|(_, r)| r.split_once('\'')).map(|(f, _)| f.to_string());
    if let (Some(option), Some(file)) = (option, file) {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let find = |o: &str| text.lines().position(|l| l.contains(o));
        if let Some(n) = find(&option).or_else(|| find(option.rsplit('.').next().unwrap_or(&option))) {
            out = out.replacen(&format!("- In `{file}'"), &format!("- In `{file}:{}'", n + 1), 1);
        }
    }
    // The suggestion of Nix for an option comes first, before the definitions.
    let first_hint = out.lines().find(|l| l.trim_start().starts_with("Did you mean")).and_then(|l| l.split_once('`')).and_then(|(_, r)| r.split_once('\'')).map(|(o, _)| format!("Did you mean `{o}'?"));
    let mut lines: Vec<&str> = out.lines().collect();
    if let Some(i) = lines.iter().position(|l| l.trim_start().starts_with("Did you mean")) {
        // Nix sorts the suggestions by their distance: the first is the closest.
        let full = lines.remove(i).trim_start();
        let hint = first_hint.as_deref().unwrap_or(full);
        let first = lines[0].split_once(" Definition values:").map(|(head, _)| head).unwrap_or(lines[0]);
        // Each location shows with its line of the file, not with the value of Nix.
        let at: Vec<String> = lines[1..]
            .iter()
            .filter_map(|l| l.trim_start().strip_prefix("- In `")?.split_once('\'').map(|(at, _)| at.to_string()))
            .map(|at| {
                let source = at.rsplit_once(':').and_then(|(f, n)| std::fs::read_to_string(f).ok()?.lines().nth(n.parse::<usize>().ok()? - 1).map(|l| l.trim().to_string()));
                format!("- in {at}{}", source.map(|s| format!(": {s}")).unwrap_or_default())
            })
            .collect();
        return format!("the configuration has an error:\n  {first}\n  {hint}{}", at.iter().map(|a| format!("\n  {a}")).collect::<String>());
    }
    format!("the configuration has an error:\n  {}", lines.join("\n").replace('\n', "\n  "))
}

/// The generation that the profile points to.
pub fn active() -> Result<Option<Generation>> {
    match std::fs::canonicalize(PROFILE) {
        Ok(p) => Ok(Some(Generation::load(&p.display().to_string())?)),
        Err(_) => Ok(None),
    }
}

/// A generation whose apply did not complete. Its files count as managed.
pub fn pending() -> Option<Generation> {
    let p = std::fs::canonicalize(PENDING).ok()?;
    Generation::load(&p.display().to_string()).ok()
}

/// All generations in the profile, oldest first, as (number, generation).
pub fn history() -> Result<Vec<(u64, Generation)>> {
    let mut list = Vec::new();
    let dir = Path::new(PROFILE).parent().unwrap();
    for e in std::fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if let Some(n) = name.strip_prefix("pacnix-").and_then(|s| s.strip_suffix("-link")).and_then(|s| s.parse().ok()) {
            if let Ok(p) = std::fs::canonicalize(dir.join(&name)) {
                list.push((n, Generation::load(&p.display().to_string())?));
            }
        }
    }
    list.sort_by_key(|(n, _)| *n);
    Ok(list)
}

pub struct Plan {
    pub target: Generation,
    /// The active generation and an earlier one whose apply did not complete.
    ledger: Vec<Generation>,
    pub packages: packages::Plan,
    pub users: users::Plan,
    pub files: files::Plan,
    pub units: units::Plan,
    pub home: home::Plan,
    pub secure: secure::Plan,
    /// The paths of the features that leave, by feature.
    pub data: Vec<(String, Vec<String>)>,
}

impl Plan {
    fn compute(ctx: &Ctx, target: Generation) -> Result<Plan> {
        let _stage = report::stage("Computing the changes");
        let old = active()?.unwrap_or_default();
        let ledger: Vec<Generation> = std::iter::once(old.clone()).chain(pending()).collect();
        // Before any change, also before the upgrade: Secure Boot must keep the system bootable.
        secure::check(&target, &old)?;
        let packages = packages::plan(ctx, &target, &old)?;
        packages::check(ctx, &packages)?;
        let users = users::plan(&target, &old)?;
        let files = files::plan(&target, &ledger)?;
        let units = units::plan(&target, &old, false)?;
        let home = home::plan(&target)?;
        let secure = secure::plan(&target, &old)?;
        let data = audit::leftovers(&old, &target)?;
        Ok(Plan { target, ledger, packages, users, files, units, home, secure, data })
    }

    /// The items and lines of the plan, by kind of change: the noun and the verb of the last line of the run.
    fn sections(&self) -> Vec<((&'static str, &'static str), Lines)> {
        let kinds = [
            ("package", ""),
            ("install reason", "set"),
            ("user", "changed"),
            ("file", "created"),
            ("file", "changed"),
            ("file", "deleted"),
            ("file", "restored"),
            ("file", "kept"),
            ("trigger", "run"),
            ("unit", "changed"),
            ("home configuration", "activated"),
            ("home file", "created"),
            ("home file", "changed"),
            ("home file", "deleted"),
            ("home file", "restored"),
            ("home file", "kept"),
            ("Secure Boot step", ""),
            ("removed feature", ""),
        ];
        let mut s: Vec<((&'static str, &'static str), Lines)> = kinds.map(|k| (k, Vec::new())).into();
        let [packages, marks, users, created, changed, deleted, restored, kept, triggers, units, activate, home_created, home_changed, home_deleted, home_restored, home_kept, secure, data] = &mut s[..] else { unreachable!() };
        self.packages.print(&mut packages.1, &mut marks.1);
        self.users.print(&mut users.1);
        self.files.print([&mut created.1, &mut changed.1, &mut deleted.1, &mut restored.1, &mut kept.1]);
        files::print_triggers(&self.files, &mut triggers.1, &mut units.1);
        self.units.print(&mut units.1);
        self.home.print([&mut activate.1, &mut home_created.1, &mut home_changed.1, &mut home_deleted.1, &mut home_restored.1, &mut home_kept.1]);
        self.secure.print(&mut secure.1);
        data.1.extend(self.data.iter().map(|(f, paths)| (f.clone(), format!("Keep the data of removed feature {f} for pacnix audit: {}", paths.join(", ")))));
        s
    }

    /// Gives the changes to the last line of the run.
    fn count(&self) {
        // The last line names the target of a declared link.
        let link = |p: String| match self.target.m.files.get(&p).and_then(|f| f.target.clone()) {
            Some(t) => format!("{p} (link to {t})"),
            None => p,
        };
        let mut kinds: Vec<_> = self.sections().into_iter().skip(1).map(|(kind, lines)| (kind, lines.into_iter().map(|l| link(l.0)).collect())).collect();
        // The recovery keys of the start of the run left the plan.
        kinds.push((("recovery key", "enrolled"), secure::recovered()));
        report::planned(kinds);
    }

    /// The upgrade, the changes, the declared items that need no change, and a last line.
    /// Shows the plan once in a run: the changes and the notes of Secure Boot.
    /// Without the upgrade, also the packages that the local sync databases
    /// tell are newer.
    fn show(&self, upgrade: bool) -> Result<()> {
        if SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) || crate::handoff::resumed() {
            return Ok(());
        }
        let newer = if upgrade { vec![] } else { packages::newer()? };
        match newer.len() {
            0 => {}
            1 => say!("• System upgrade: {} is newer.", newer[0]),
            2 | 3 => say!("• System upgrade: {} are newer.", newer.join(", ")),
            n => say!("• System upgrade: {n} packages are newer."),
        }
        let sections = self.sections();
        let lines: Vec<&(String, String)> = sections.iter().flat_map(|s| &s.1).collect();
        if !lines.is_empty() {
            say!("• Planned changes ({}):", lines.len());
        }
        lines.iter().for_each(|l| say!("{}", report::plan_line(l)));
        self.secure.notes().iter().for_each(|n| say!("• Note: {n}"));
        Ok(())
    }
}

/// The lines of a kind of change, each with its item: a package, a path, a unit or a name.
pub type Lines = Vec<(String, String)>;

/// The file and line of the first line in the *.nix files of a local flake that contains the text.
pub fn locate(ctx: &Ctx, text: &str) -> Option<String> {
    if ctx.flake.contains(':') {
        return None;
    }
    let files = walkdir::WalkDir::new(&ctx.flake).into_iter().filter_entry(|e| e.file_name() != ".git").filter_map(|e| e.ok());
    files.filter(|e| e.path().extension().is_some_and(|x| x == "nix")).find_map(|e| {
        let n = std::fs::read_to_string(e.path()).ok()?.lines().position(|l| l.contains(text))?;
        Some(format!("{}:{}", e.path().display(), n + 1))
    })
}

/// Set when the plan showed in this run, so that a retry does not show it again.
static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Makes the system agree with the configuration in stages: the plan, the
/// upgrade (pacman -Syu and the rebuild of changed AUR packages), then the
/// configuration. Apply asks only for the secrets, before any long work, see
/// `preflight`. The changes of AUR packages and the Arch Linux news since the
/// last upgrade show as notices, which audit also shows. The plan stage
/// evaluates the flake also without `configure`, thus apply --no-upgrade
/// --no-config shows the plan and changes nothing. Without `upgrade`, the sync
/// databases and the AUR packages stay as they are. Without `configure`, the
/// upgrade uses the active generation.
pub fn apply(ctx: &Ctx, show: bool, upgrade: bool, configure: bool) -> Result<()> {
    // With --no-config, the plan only shows: its failure does not stop the
    // upgrade. Otherwise a failed plan stops the apply before any change,
    // unless the upgrade installs a newer pacnix, for example with a new
    // option: the upgrade uses the active generation, and the new pacnix
    // evaluates the configuration again.
    let mut failed = None;
    let mut before = match (show || configure).then(|| build(ctx).and_then(|g| Plan::compute(ctx, g))) {
        Some(Err(e)) if !configure && upgrade && !report::interrupted() => {
            say!("• The plan failed: {e:#}. The system upgrade continues.");
            None
        }
        Some(Err(e)) if upgrade && !crate::handoff::resumed() && !report::interrupted() => match active()? {
            Some(a) if packages::pacnix_newer(&a).unwrap_or(false) => {
                say!("• The plan failed: {e:#}. The system upgrade continues with the configuration of the last apply, and the new pacnix evaluates the configuration again.");
                failed = Some(e);
                None
            }
            _ => return Err(e),
        },
        other => other.transpose()?,
    };
    if let Some(b) = before.as_ref().filter(|_| show) {
        b.show(upgrade)?;
    }
    if let Some(b) = before.as_ref().filter(|_| !crate::handoff::resumed()) {
        b.target.m.warnings.iter().for_each(|w| say!("• Warning: {w}"));
    }
    if !upgrade {
        say!("• System upgrade: skipped, because of --no-upgrade.");
    }
    if !configure {
        say!("• Configuration: skipped, because of --no-config.");
        before = None;
        if !upgrade {
            return Ok(());
        }
    }
    let target = match &before {
        Some(b) => b.target.clone(),
        None => active()?.context("no generation is active. Run pacnix apply without --no-config")?,
    };
    let (mut plan, mut read) = (None, false);
    if upgrade {
        let news = (!crate::handoff::resumed()).then(|| std::thread::spawn(trust::news));
        if let Some(b) = &before {
            files::check(&b.target, &b.files)?;
        }
        let builds = packages::upgrade_builds(&target, before.as_ref().map(|b| &b.packages))?;
        let fetched = match &before {
            Some(b) => packages::fetch_builds(&b.target, &b.packages)?,
            None => packages::Builds::default(),
        };
        let news = news.and_then(|n| n.join().ok()).flatten();
        read = news.is_some() || crate::handoff::NEWS.load(std::sync::atomic::Ordering::Relaxed);
        crate::handoff::NEWS.store(read, std::sync::atomic::Ordering::Relaxed);
        report::notices(&[builds.asks.clone(), fetched.asks.clone(), news.unwrap_or_default()].concat());
        if let Some(b) = &mut before {
            preflight(b)?;
        }
        // When the upgrade changes no package and no sync database, the plan and its builds stay the same.
        let (state, built) = (packages::databases(), builds.queue.is_empty());
        report::changing();
        packages::upgrade(&target, builds)?;
        plan = before.filter(|_| built && packages::databases() == state).map(|b| (b, fetched));
        if let Some(e) = failed {
            packages::clean_staging()?;
            trust::news_read(read);
            return Err(e.context("the system upgrade is done, and the configuration is not applied"));
        }
    } else if let Some(b) = before {
        files::check(&b.target, &b.files)?;
        let fetched = packages::fetch_builds(&b.target, &b.packages)?;
        plan = Some((b, fetched));
    }
    if configure {
        activate(ctx, target.clone(), plan)?;
        commit(&target)?;
    } else {
        packages::clean_staging()?;
    }
    trust::news_read(read);
    if configure {
        report::setup_actions(notes::apply(&target)?);
    }
    Ok(())
}

/// Makes the generation the active generation of the profile.
fn commit(target: &Generation) -> Result<()> {
    // The changes of the apply, for example deleted files, are on the disk
    // before the profile records the generation, also after a power loss.
    unsafe { libc::sync() };
    run_cmd(cmd("nix-env", &["--profile", PROFILE, "--set", &target.path]))?;
    let _ = std::fs::remove_file(PENDING);
    Ok(())
}

/// The questions of the run, one time before the long work, also for the
/// retries: the passwords of the new users, the passphrases and PINs of the
/// LUKS devices, then the recovery keys, which pacnix enrolls and shows at
/// once. The late steps do not ask: they show the next command.
fn preflight(plan: &mut Plan) -> Result<()> {
    if !crate::closed() {
        users::ask_passwords(&plan.users)?;
        secure::ask_secrets(&plan.target, &plan.secure)?;
        secure::recover(&mut plan.secure)?;
        crate::close();
    }
    Ok(())
}

/// Brings the system to the target generation. The profile is not changed.
fn activate(ctx: &Ctx, target: Generation, plan: Option<(Plan, packages::Builds)>) -> Result<()> {
    packages::recover_lock()?;
    let (mut plan, builds) = match plan {
        Some(plan) => plan,
        None => {
            let plan = Plan::compute(ctx, target)?;
            files::check(&plan.target, &plan.files)?;
            let builds = packages::fetch_builds(&plan.target, &plan.packages)?;
            (plan, builds)
        }
    };
    report::notices(&builds.asks);
    preflight(&mut plan)?;
    let p = &plan.target.m.packages;
    report::declared(p.repo.iter().chain(&p.aur).chain(p.local.keys()).cloned().collect());
    plan.count();
    report::changing();
    let current = std::fs::canonicalize(PENDING).ok();
    if current.as_deref() != Some(Path::new(&plan.target.path)) {
        std::fs::create_dir_all(STATE)?;
        let _ = std::fs::remove_file(PENDING);
        run_cmd(cmd("nix-store", &["--add-root", PENDING, "--realise", &plan.target.path]))?;
    }
    let leaving = units::leaving(&plan.units, &plan.files.deleted());
    let skip = packages::prepare(&plan.target, &mut plan.packages, builds)?;
    units::stop(&leaving)?;
    packages::apply(&plan.packages, &skip)?;
    packages::discard(&plan.target)?;
    users::apply(&plan.users)?;
    let lock = package_files::lock()?;
    // The package step can bring, change or remove the package files that declared files follow.
    if std::iter::once(&plan.target).chain(&plan.ledger).any(files::follow_packages) {
        plan.files = files::plan(&plan.target, &plan.ledger)?;
        files::check(&plan.target, &plan.files)?;
        plan.count();
    }
    let changed = files::apply(&plan.target, &plan.files)?;
    drop(lock);
    files::run_triggers(&plan.files, &changed)?;
    secure::apply(&plan.target, &plan.secure)?;
    units::apply(&plan.units, &changed)?;
    home::apply(&plan.target, &plan.home)?;
    if !plan.data.is_empty() || !plan.packages.remove.is_empty() {
        report::last("• The data of the removed packages and features stays. pacnix audit shows it and deletes it when you ask.".to_string());
    }
    if !report::failed() {
        packages::clean_staging()?;
        packages::prune(&plan.target)?;
    }
    report::save_retries();
    Ok(())
}

/// Removes pacnix and keeps the system as configured: the declared files,
/// units and packages stay, and the Home Manager files become copies outside
/// the Nix store. The package pacnix leaves with pacman, with the aurutils and
/// nix that it brought. Then the footprint of pacnix, the feature pacnix, goes
/// as the data of a removed feature, with the users and groups of pacnix and
/// Nix and the key of packages.server in the pacman keyring. The originals of
/// the replaced files stay, and a Nix that the user installed stays with its
/// data, users and groups.
pub fn uninstall() -> Result<()> {
    let current = active()?.context("no active generation")?;
    let remove = packages::uninstall_plan()?;
    let nix_stays = !remove.iter().any(|p| p == "nix");
    let mut target = current.clone();
    let footprint = target.m.claims.remove("pacnix").unwrap_or_default();
    let of_nix = |p: &String| nix_stays && p.contains("nix") && !p.contains("pacnix");
    let stays = Claim {
        system: footprint.system.iter().filter(|p| of_nix(p)).cloned().chain([files::ORIGINALS.to_string()]).collect(),
        home: footprint.home.iter().filter(|p| of_nix(p)).cloned().collect(),
    };
    target.m.claims.insert("uninstall".to_string(), stays);
    let data = audit::leftovers(&current, &target)?;
    // The users of pacnix and of the Nix builds have the group pacnix or nixbld as primary group.
    let gid = |g: &str| crate::output_any(cmd("getent", &["group", g])).ok()?.split(':').nth(2)?.parse::<u32>().ok();
    let groups: Vec<&str> = ["pacnix", "nixbld"].into_iter().filter(|g| gid(g).is_some() && !(nix_stays && *g == "nixbld")).collect();
    let gids: Vec<u32> = groups.iter().filter_map(|g| gid(g)).collect();
    let passwd = std::fs::read_to_string("/etc/passwd")?;
    let users: Vec<&str> = passwd.lines().map(|l| l.split(':').collect::<Vec<_>>()).filter(|f| f.get(3).and_then(|g| g.parse().ok()).is_some_and(|g| gids.contains(&g))).map(|f| f[0]).collect();
    let key = current.m.packages.server_key.clone().map(|k| k.replace(' ', "").to_uppercase()).filter(|k| run_cmd(cmd("pacman-key", &["--list-keys", k])).is_ok());
    let mut asks = audit::asks(&data);
    if !groups.is_empty() {
        asks.push(format!("Delete the users {} and the groups {}.", users.join(" "), groups.join(" ")));
    }
    asks.extend(key.iter().map(|k| format!("Delete the key {k} of packages.server in the pacman keyring.")));
    let mut removals = if remove.is_empty() { vec![] } else { vec![format!("Remove {}: {}.", crate::count(remove.len(), "package"), remove.join(" "))] };
    // The hook runs pacnix: the files that follow a package file stay without updates.
    let hook = files::follow_packages(&current) && Path::new(package_files::HOOK).exists();
    if hook {
        removals.push(format!("Delete the pacman hook {}, which updates files with pacnix.", package_files::HOOK));
    }
    let delete = ask(&removals, &asks)?;
    report::changing();
    home::detach(&current)?;
    if hook {
        std::fs::remove_file(package_files::HOOK)?;
        files::prune_dirs(package_files::HOOK);
    }
    packages::uninstall(&remove)?;
    if delete {
        audit::delete(&target, &data)?;
        for u in &users {
            run_cmd(cmd("userdel", &[u]))?;
        }
        for g in groups {
            if gid(g).is_some() {
                run_cmd(cmd("groupdel", &[g]))?;
            }
        }
        if let Some(k) = key {
            run_cmd(cmd("pacman-key", &["--delete", &k]))?;
        }
        // The Nix of the user keeps no generation of pacnix, so that its garbage collection frees them.
        let profiles = Path::new(PROFILE).parent().unwrap();
        for e in std::fs::read_dir(profiles).into_iter().flatten().flatten() {
            if nix_stays && e.file_name().to_string_lossy().starts_with("pacnix") {
                std::fs::remove_file(e.path())?;
            }
        }
    }
    if std::fs::read_dir(files::ORIGINALS).is_ok_and(|mut d| d.next().is_some()) {
        report::last(format!("• The originals of the files that pacnix replaced stay in {}.", files::ORIGINALS));
    }
    Ok(())
}
