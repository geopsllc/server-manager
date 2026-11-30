//! Local users and groups (/etc/passwd, /etc/group, /etc/shadow) and Samba accounts.
//!
//! Every change is first planned as a list of [`Op`]s against the current state.
//! The plan is checked by applying it to a copy (so nobody can remove their own
//! admin access), then run as fixed-argv shadow-utils / smbpasswd commands, or
//! applied to the fake state in mock mode. Passwords only ever go to stdin.

use std::collections::{BTreeMap, BTreeSet};
use std::process::Stdio;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use proto::validate::{full_name as valid_full_name, group_name as valid_group, password as valid_password, username as valid_user};
use proto::{GroupInfo, NewUser, Role, Secret, UserAccount, UsersOverview};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::auth::{ADMIN_GROUPS, VIEWER_GROUPS};

const USERADD: &str = "/usr/sbin/useradd";
const USERMOD: &str = "/usr/sbin/usermod";
const USERDEL: &str = "/usr/sbin/userdel";
const GROUPADD: &str = "/usr/sbin/groupadd";
const GROUPDEL: &str = "/usr/sbin/groupdel";
const GPASSWD: &str = "/usr/bin/gpasswd";
const CHPASSWD: &str = "/usr/sbin/chpasswd";
const SMBPASSWD: &str = "/usr/bin/smbpasswd";
const PDBEDIT: &str = "/usr/bin/pdbedit";
const LOGIN_SHELL: &str = "/bin/bash";
const NOLOGIN: &str = "/usr/sbin/nologin";
const NOBODY: u32 = 65534;

// ---------- state ----------

#[derive(Debug, Clone, Default)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub gecos: String,
    pub home: String,
    pub shell: String,
    pub has_password: bool,
    pub locked: bool,
    pub expired: bool,
}

impl User {
    fn system(&self) -> bool {
        self.uid < 1000 || self.uid == NOBODY
    }
    fn full_name(&self) -> &str {
        self.gecos.split(',').next().unwrap_or("")
    }
}

#[derive(Debug, Clone, Default)]
pub struct Group {
    pub name: String,
    pub gid: u32,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Db {
    pub users: Vec<User>,
    pub groups: Vec<Group>,
    /// None: Samba isn't installed. Otherwise account → enabled.
    pub samba: Option<BTreeMap<String, bool>>,
}

fn login_shell(shell: &str) -> bool {
    !shell.is_empty() && !shell.ends_with("/nologin") && !shell.ends_with("/false")
}

impl Db {
    /// Parse passwd, group and shadow text (shadow may be empty when unreadable).
    pub fn parse(passwd: &str, group: &str, shadow: &str) -> Db {
        let shadow: BTreeMap<&str, Vec<&str>> = shadow
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                (f.len() >= 2).then(|| (f[0], f))
            })
            .collect();
        let today = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() / 86400) as i64;
        let users = passwd
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                if f.len() < 7 {
                    return None;
                }
                let (has_password, locked, expired) = match shadow.get(f[0]) {
                    Some(s) => {
                        let hash = s[1];
                        let locked = hash.starts_with('!');
                        let rest = hash.trim_start_matches('!');
                        let has = !rest.is_empty() && rest != "*" && !rest.starts_with('*');
                        let expired = s.get(7).and_then(|e| e.parse::<i64>().ok()).is_some_and(|e| e <= today);
                        (has, locked, expired)
                    }
                    None => (false, false, false),
                };
                Some(User {
                    name: f[0].into(),
                    uid: f[2].parse().ok()?,
                    gid: f[3].parse().ok()?,
                    gecos: f[4].into(),
                    home: f[5].into(),
                    shell: f[6].into(),
                    has_password,
                    locked,
                    expired,
                })
            })
            .collect();
        let groups = group
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                if f.len() < 4 {
                    return None;
                }
                Some(Group {
                    name: f[0].into(),
                    gid: f[2].parse().ok()?,
                    members: f[3].split(',').filter(|m| !m.is_empty()).map(String::from).collect(),
                })
            })
            .collect();
        Db { users, groups, samba: None }
    }

    /// `pdbedit -L -w` lines: name:uid:LM:NT:[flags]:LCT-…
    pub fn parse_samba(text: &str) -> BTreeMap<String, bool> {
        text.lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                (f.len() >= 5 && !f[0].is_empty()).then(|| (f[0].to_string(), !f[4].contains('D')))
            })
            .collect()
    }

    fn user(&self, name: &str) -> Option<&User> {
        self.users.iter().find(|u| u.name == name)
    }
    fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }
    /// Supplementary groups of a user.
    fn groups_of(&self, user: &str) -> Vec<String> {
        self.groups.iter().filter(|g| g.members.iter().any(|m| m == user)).map(|g| g.name.clone()).collect()
    }
    /// All groups including the primary one.
    fn all_groups_of(&self, u: &User) -> Vec<String> {
        let mut v = self.groups_of(&u.name);
        if let Some(g) = self.groups.iter().find(|g| g.gid == u.gid) {
            v.push(g.name.clone());
        }
        v
    }
    fn role(&self, u: &User) -> Option<Role> {
        let gs = self.all_groups_of(u);
        if gs.iter().any(|g| ADMIN_GROUPS.contains(&g.as_str())) {
            Some(Role::Admin)
        } else if gs.iter().any(|g| VIEWER_GROUPS.contains(&g.as_str())) {
            Some(Role::Viewer)
        } else {
            None
        }
    }
    fn samba_of(&self, name: &str) -> Option<bool> {
        self.samba.as_ref().and_then(|s| s.get(name).copied())
    }

    pub fn overview(&self, me: &str) -> UsersOverview {
        let mut users: Vec<UserAccount> = self
            .users
            .iter()
            .map(|u| {
                let mut groups = self.groups_of(&u.name);
                groups.sort();
                UserAccount {
                    name: u.name.clone(),
                    uid: u.uid,
                    gid: u.gid,
                    primary_group: self.groups.iter().find(|g| g.gid == u.gid).map(|g| g.name.clone()).unwrap_or_else(|| u.gid.to_string()),
                    full_name: u.full_name().to_string(),
                    home: u.home.clone(),
                    shell: u.shell.clone(),
                    login: login_shell(&u.shell),
                    groups,
                    has_password: u.has_password,
                    disabled: (u.locked && u.has_password) || u.expired,
                    samba: self.samba_of(&u.name),
                    sm_role: self.role(u),
                    system: u.system(),
                }
            })
            .collect();
        users.sort_by(|a, b| a.system.cmp(&b.system).then(a.uid.cmp(&b.uid)));
        let mut groups: Vec<GroupInfo> = self
            .groups
            .iter()
            .map(|g| GroupInfo {
                name: g.name.clone(),
                gid: g.gid,
                members: g.members.clone(),
                primary_of: self.users.iter().filter(|u| u.gid == g.gid).map(|u| u.name.clone()).collect(),
                system: g.gid < 1000 || g.gid == NOBODY,
            })
            .collect();
        groups.sort_by(|a, b| a.system.cmp(&b.system).then(a.name.cmp(&b.name)));
        UsersOverview { users, groups, samba: self.samba.is_some(), me: me.to_string() }
    }

    /// Mock mode and plan checks: what the system looks like after `ops`.
    fn apply(&mut self, ops: &[Op]) {
        for op in ops {
            match op {
                Op::UserAdd { name, full_name, shell, groups } => {
                    let next = |ids: Vec<u32>| (1000..60000).find(|i| !ids.contains(i)).unwrap_or(59999);
                    let uid = next(self.users.iter().map(|u| u.uid).collect());
                    let gid = next(self.groups.iter().map(|g| g.gid).collect());
                    self.groups.push(Group { name: name.clone(), gid, members: vec![] });
                    self.users.push(User { name: name.clone(), uid, gid, gecos: full_name.clone(), home: format!("/home/{name}"), shell: shell.clone(), ..Default::default() });
                    for g in groups {
                        if let Some(g) = self.groups.iter_mut().find(|x| &x.name == g) {
                            g.members.push(name.clone());
                        }
                    }
                }
                Op::SetFullName { name, full_name } => {
                    if let Some(u) = self.users.iter_mut().find(|u| &u.name == name) {
                        u.gecos = full_name.clone();
                    }
                }
                Op::SetShell { name, shell } => {
                    if let Some(u) = self.users.iter_mut().find(|u| &u.name == name) {
                        u.shell = shell.clone();
                    }
                }
                Op::Join { user, group } => {
                    if let Some(g) = self.groups.iter_mut().find(|g| &g.name == group) {
                        if !g.members.contains(user) {
                            g.members.push(user.clone());
                        }
                    }
                }
                Op::Leave { user, group } => {
                    if let Some(g) = self.groups.iter_mut().find(|g| &g.name == group) {
                        g.members.retain(|m| m != user);
                    }
                }
                Op::Password { name, .. } => {
                    if let Some(u) = self.users.iter_mut().find(|u| &u.name == name) {
                        u.has_password = true;
                    }
                }
                Op::Disable { name } => {
                    if let Some(u) = self.users.iter_mut().find(|u| &u.name == name) {
                        u.locked = true;
                        u.expired = true;
                    }
                }
                Op::Enable { name, .. } => {
                    if let Some(u) = self.users.iter_mut().find(|u| &u.name == name) {
                        u.locked = false;
                        u.expired = false;
                    }
                }
                Op::UserDel { name, .. } => {
                    if let Some(i) = self.users.iter().position(|u| &u.name == name) {
                        let u = self.users.remove(i);
                        // userdel drops the user's own group when nobody else uses it.
                        let shared = self.users.iter().any(|o| o.gid == u.gid);
                        self.groups.retain(|g| !(g.gid == u.gid && g.name == u.name && g.members.is_empty() && !shared));
                        for g in &mut self.groups {
                            g.members.retain(|m| m != name);
                        }
                    }
                }
                Op::SambaSet { name, .. } => {
                    if let Some(s) = &mut self.samba {
                        s.entry(name.clone()).or_insert(true);
                    }
                }
                Op::SambaDel { name } => {
                    if let Some(s) = &mut self.samba {
                        s.remove(name);
                    }
                }
                Op::SambaEnable { name, on } => {
                    if let Some(e) = self.samba.as_mut().and_then(|s| s.get_mut(name)) {
                        *e = *on;
                    }
                }
                Op::GroupAdd { name } => {
                    let gid = (1000..60000).find(|i| !self.groups.iter().any(|g| g.gid == *i)).unwrap_or(59999);
                    self.groups.push(Group { name: name.clone(), gid, members: vec![] });
                }
                Op::GroupDel { name } => self.groups.retain(|g| &g.name != name),
            }
        }
    }
}

// ---------- operations ----------

#[derive(Debug, Clone)]
pub enum Op {
    UserAdd { name: String, full_name: String, shell: String, groups: Vec<String> },
    SetFullName { name: String, full_name: String },
    SetShell { name: String, shell: String },
    Join { user: String, group: String },
    Leave { user: String, group: String },
    Password { name: String, password: Secret },
    /// Lock the password and expire the account (also stops SSH key logins).
    Disable { name: String },
    /// Clear the expiry; `unlock` the password too when one is set.
    Enable { name: String, unlock: bool },
    UserDel { name: String, remove_home: bool },
    /// Add a Samba account, or change its password.
    SambaSet { name: String, password: Secret },
    SambaDel { name: String },
    SambaEnable { name: String, on: bool },
    GroupAdd { name: String },
    GroupDel { name: String },
}

/// A regular (UID ≥ 1000) user that exists.
fn human<'a>(db: &'a Db, name: &str) -> Result<&'a User> {
    if !valid_user(name) {
        bail!("invalid username");
    }
    let u = db.user(name).with_context(|| format!("no user {name}"))?;
    if u.system() {
        bail!("{name} is a system account; it can't be changed here");
    }
    Ok(u)
}

fn check_groups(db: &Db, groups: &[String]) -> Result<()> {
    for g in groups {
        if !valid_group(g) || db.group(g).is_none() {
            bail!("no group {g}");
        }
    }
    Ok(())
}

fn need_samba(db: &Db) -> Result<()> {
    if db.samba.is_none() {
        bail!("Samba isn't installed (no smbpasswd)");
    }
    Ok(())
}

/// Join/leave ops that turn `user`'s supplementary groups into `want`.
fn membership(db: &Db, user: &str, want: &[String]) -> Vec<Op> {
    let have: BTreeSet<String> = db.groups_of(user).into_iter().collect();
    let want: BTreeSet<String> = want.iter().cloned().collect();
    let mut ops: Vec<Op> = want.difference(&have).map(|g| Op::Join { user: user.into(), group: g.clone() }).collect();
    ops.extend(have.difference(&want).map(|g| Op::Leave { user: user.into(), group: g.clone() }));
    ops
}

pub fn plan_create(db: &Db, n: &NewUser) -> Result<Vec<Op>> {
    if !valid_user(&n.name) {
        bail!("Usernames start with a lowercase letter and use only a–z, 0–9, _ and - (32 at most)");
    }
    if db.user(&n.name).is_some() {
        bail!("user {} already exists", n.name);
    }
    if db.group(&n.name).is_some() {
        bail!("a group named {} already exists; pick another username", n.name);
    }
    if !valid_full_name(&n.full_name) {
        bail!("the full name can't contain : , = or \\");
    }
    if !valid_password(&n.password.0) {
        bail!("enter a password (no line breaks, 256 characters at most)");
    }
    check_groups(db, &n.groups)?;
    if n.samba {
        need_samba(db)?;
    }
    let mut groups = n.groups.clone();
    groups.sort();
    groups.dedup();
    let mut ops = vec![
        Op::UserAdd { name: n.name.clone(), full_name: n.full_name.trim().into(), shell: if n.login { LOGIN_SHELL } else { NOLOGIN }.into(), groups },
        Op::Password { name: n.name.clone(), password: n.password.clone() },
    ];
    if n.samba {
        ops.push(Op::SambaSet { name: n.name.clone(), password: n.password.clone() });
    }
    Ok(ops)
}

pub fn plan_update(db: &Db, name: &str, full_name: &str, login: bool, groups: &[String]) -> Result<Vec<Op>> {
    let u = human(db, name)?;
    if !valid_full_name(full_name) {
        bail!("the full name can't contain : , = or \\");
    }
    check_groups(db, groups)?;
    let mut ops = vec![];
    let full_name = full_name.trim();
    if full_name != u.full_name() {
        // Keep the other GECOS fields (room, phone…) as they are.
        let rest: Vec<&str> = u.gecos.split(',').skip(1).collect();
        let gecos = if rest.iter().any(|r| !r.is_empty()) { format!("{full_name},{}", rest.join(",")) } else { full_name.to_string() };
        ops.push(Op::SetFullName { name: name.into(), full_name: gecos });
    }
    if login != login_shell(&u.shell) {
        ops.push(Op::SetShell { name: name.into(), shell: if login { LOGIN_SHELL } else { NOLOGIN }.into() });
    }
    // The primary group isn't a supplementary one: ignore it if sent.
    let primary = db.groups.iter().find(|g| g.gid == u.gid).map(|g| g.name.clone());
    let want: Vec<String> = groups.iter().filter(|g| Some(*g) != primary.as_ref()).cloned().collect();
    ops.extend(membership(db, name, &want));
    Ok(ops)
}

pub fn plan_password(db: &Db, name: &str, password: &Secret, unix: bool, samba: bool) -> Result<Vec<Op>> {
    human(db, name)?;
    if !valid_password(&password.0) {
        bail!("enter a password (no line breaks, 256 characters at most)");
    }
    if !unix && !samba {
        bail!("choose which password to change");
    }
    let mut ops = vec![];
    if unix {
        ops.push(Op::Password { name: name.into(), password: password.clone() });
    }
    if samba {
        need_samba(db)?;
        ops.push(Op::SambaSet { name: name.into(), password: password.clone() });
    }
    Ok(ops)
}

pub fn plan_enabled(db: &Db, me: &str, name: &str, enabled: bool) -> Result<Vec<Op>> {
    let u = human(db, name)?;
    if !enabled && name == me {
        bail!("you can't disable the account you're signed in with");
    }
    let mut ops = vec![if enabled { Op::Enable { name: name.into(), unlock: u.locked && u.has_password } } else { Op::Disable { name: name.into() } }];
    if db.samba_of(name).is_some() {
        ops.push(Op::SambaEnable { name: name.into(), on: enabled });
    }
    Ok(ops)
}

pub fn plan_delete(db: &Db, me: &str, name: &str, remove_home: bool) -> Result<Vec<Op>> {
    let u = human(db, name)?;
    if name == me {
        bail!("you can't delete the account you're signed in with");
    }
    if remove_home && !home_is_removable(&u.home, name) {
        bail!("{name}'s home is {}, not a folder under /home; delete the user without removing it", u.home);
    }
    let mut ops = vec![];
    if db.samba_of(name).is_some() {
        ops.push(Op::SambaDel { name: name.into() });
    }
    ops.push(Op::UserDel { name: name.into(), remove_home });
    Ok(ops)
}

/// Only /home/<one folder> is ever removed (never a share or a pool root).
fn home_is_removable(home: &str, name: &str) -> bool {
    home.strip_prefix("/home/").is_some_and(|r| !r.is_empty() && !r.contains('/') && r != "." && r != ".." && (r == name || valid_user(r)))
}

pub fn plan_samba(db: &Db, name: &str, enabled: bool, password: Option<&Secret>) -> Result<Vec<Op>> {
    need_samba(db)?;
    human(db, name)?;
    let exists = db.samba_of(name).is_some();
    Ok(match (enabled, exists, password) {
        (true, _, Some(p)) => {
            if !valid_password(&p.0) {
                bail!("enter a password (no line breaks, 256 characters at most)");
            }
            let mut ops = vec![Op::SambaSet { name: name.into(), password: p.clone() }];
            if db.samba_of(name) == Some(false) {
                ops.push(Op::SambaEnable { name: name.into(), on: true });
            }
            ops
        }
        (true, false, None) => bail!("a Samba account needs a password"),
        (true, true, None) => vec![Op::SambaEnable { name: name.into(), on: true }],
        (false, true, _) => vec![Op::SambaDel { name: name.into() }],
        (false, false, _) => vec![],
    })
}

pub fn plan_group_create(db: &Db, name: &str) -> Result<Vec<Op>> {
    if !valid_group(name) {
        bail!("Group names start with a lowercase letter and use only a–z, 0–9, _ and - (32 at most)");
    }
    if db.group(name).is_some() {
        bail!("group {name} already exists");
    }
    Ok(vec![Op::GroupAdd { name: name.into() }])
}

pub fn plan_group_delete(db: &Db, name: &str) -> Result<Vec<Op>> {
    let g = db.group(name).filter(|_| valid_group(name)).with_context(|| format!("no group {name}"))?;
    if g.gid < 1000 || g.gid == NOBODY {
        bail!("{name} is a system group; it can't be deleted here");
    }
    if let Some(u) = db.users.iter().find(|u| u.gid == g.gid) {
        bail!("{name} is {}'s primary group; delete or change that user first", u.name);
    }
    Ok(vec![Op::GroupDel { name: name.into() }])
}

pub fn plan_members(db: &Db, name: &str, members: &[String]) -> Result<Vec<Op>> {
    let g = db.group(name).filter(|_| valid_group(name)).with_context(|| format!("no group {name}"))?;
    if g.gid == 0 {
        bail!("the root group can't be changed here");
    }
    for m in members {
        if !valid_user(m) || db.user(m).is_none() {
            bail!("no user {m}");
        }
    }
    let have: BTreeSet<&String> = g.members.iter().collect();
    let want: BTreeSet<&String> = members.iter().filter(|m| db.user(m).is_some_and(|u| u.gid != g.gid)).collect();
    let mut ops: Vec<Op> = want.difference(&have).map(|u| Op::Join { user: (*u).clone(), group: name.into() }).collect();
    ops.extend(have.difference(&want).map(|u| Op::Leave { user: (*u).clone(), group: name.into() }));
    Ok(ops)
}

/// Refuse plans that would take admin access away from the signed-in user.
pub fn check_self(db: &Db, me: &str, ops: &[Op]) -> Result<()> {
    let Some(u) = db.user(me) else { return Ok(()) };
    if db.role(u) != Some(Role::Admin) {
        return Ok(());
    }
    let mut after = db.clone();
    after.apply(ops);
    if after.user(me).and_then(|u| after.role(u)) != Some(Role::Admin) {
        bail!("that would remove your own admin access (you need to stay in sudo or server-manager-admin)");
    }
    Ok(())
}

// ---------- running ----------

pub struct State {
    mock: Option<Mutex<Db>>,
    /// One change at a time.
    lock: tokio::sync::Mutex<()>,
}

impl State {
    pub fn new(mock: bool) -> Self {
        State { mock: mock.then(|| Mutex::new(crate::mock::users())), lock: Default::default() }
    }

    pub async fn db(&self) -> Result<Db> {
        if let Some(m) = &self.mock {
            return Ok(m.lock().unwrap().clone());
        }
        let read = |p: &str| std::fs::read_to_string(p).with_context(|| format!("reading {p}"));
        let mut db = Db::parse(&read("/etc/passwd")?, &read("/etc/group")?, &std::fs::read_to_string("/etc/shadow").unwrap_or_default());
        if std::path::Path::new(SMBPASSWD).exists() {
            let out = Command::new(PDBEDIT).args(["-L", "-w"]).stdin(Stdio::null()).output().await;
            db.samba = Some(match out {
                Ok(o) if o.status.success() => Db::parse_samba(&String::from_utf8_lossy(&o.stdout)),
                _ => BTreeMap::new(),
            });
        }
        Ok(db)
    }

    /// Plan against the current state, check it, then run it.
    pub async fn change(&self, me: &str, plan: impl FnOnce(&Db) -> Result<Vec<Op>>, message: impl FnOnce(&[Op]) -> String) -> Result<String> {
        let _guard = self.lock.lock().await;
        let db = self.db().await?;
        let ops = plan(&db)?;
        check_self(&db, me, &ops)?;
        if ops.is_empty() {
            return Ok("Nothing to change".into());
        }
        match &self.mock {
            Some(m) => m.lock().unwrap().apply(&ops),
            None => {
                for op in &ops {
                    run(op).await?;
                }
            }
        }
        Ok(message(&ops))
    }
}

async fn cmd(prog: &str, args: &[&str], stdin: Option<String>) -> Result<()> {
    let mut child = Command::new(prog)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {prog}"))?;
    if let Some(input) = stdin {
        let mut w = child.stdin.take().context("stdin")?;
        w.write_all(input.as_bytes()).await?;
        drop(w);
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let e = e.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or("").to_string();
        let name = prog.rsplit('/').next().unwrap_or(prog);
        bail!("{name}: {}", if e.is_empty() { format!("exit {}", out.status) } else { e });
    }
    Ok(())
}

async fn run(op: &Op) -> Result<()> {
    match op {
        Op::UserAdd { name, full_name, shell, groups } => {
            let gs = groups.join(",");
            let mut a = vec!["--create-home", "--user-group", "--shell", shell.as_str(), "--comment", full_name.as_str()];
            if !groups.is_empty() {
                a.extend(["--groups", gs.as_str()]);
            }
            a.extend(["--", name.as_str()]);
            cmd(USERADD, &a, None).await
        }
        Op::SetFullName { name, full_name } => cmd(USERMOD, &["--comment", full_name, "--", name], None).await,
        Op::SetShell { name, shell } => cmd(USERMOD, &["--shell", shell, "--", name], None).await,
        Op::Join { user, group } => cmd(GPASSWD, &["-a", user, group], None).await,
        Op::Leave { user, group } => cmd(GPASSWD, &["-d", user, group], None).await,
        Op::Password { name, password } => cmd(CHPASSWD, &[], Some(format!("{name}:{}\n", password.0))).await,
        Op::Disable { name } => cmd(USERMOD, &["--lock", "--expiredate", "1", "--", name], None).await,
        Op::Enable { name, unlock } => {
            cmd(USERMOD, &["--expiredate", "", "--", name], None).await?;
            if *unlock { cmd(USERMOD, &["--unlock", "--", name], None).await } else { Ok(()) }
        }
        Op::UserDel { name, remove_home } => {
            let mut a = vec![];
            if *remove_home {
                a.push("--remove");
            }
            a.extend(["--", name.as_str()]);
            cmd(USERDEL, &a, None).await
        }
        Op::SambaSet { name, password } => cmd(SMBPASSWD, &["-s", "-a", name], Some(format!("{0}\n{0}\n", password.0))).await,
        Op::SambaDel { name } => cmd(SMBPASSWD, &["-x", name], None).await,
        Op::SambaEnable { name, on } => cmd(SMBPASSWD, &[if *on { "-e" } else { "-d" }, name], None).await,
        Op::GroupAdd { name } => cmd(GROUPADD, &["--", name], None).await,
        Op::GroupDel { name } => cmd(GROUPDEL, &["--", name], None).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\nnobody:x:65534:65534:nobody:/nonexistent:/usr/sbin/nologin\nadmin:x:1000:1000:Admin,,,:/home/admin:/bin/bash\nmedia:x:1001:1001::/Alpha/media:/usr/sbin/nologin\nbob:x:1002:1002:Bob:/home/bob:/bin/bash\n";
    const GROUP: &str = "root:x:0:\nsudo:x:27:admin\ndocker:x:999:admin,bob\nadmin:x:1000:\nmedia:x:1001:bob\nbob:x:1002:\nserver-manager-admin:x:998:bob\n";
    const SHADOW: &str = "root:*:19000:0:99999:7:::\nadmin:$y$j9T$abc:19000:0:99999:7:::\nmedia:!:19000:0:99999:7:::\nbob:!$y$j9T$xyz:19000:0:99999:7::1:\n";

    fn db() -> Db {
        let mut d = Db::parse(PASSWD, GROUP, SHADOW);
        d.samba = Some(Db::parse_samba("media:1001:XXX:HASH:[U          ]:LCT-1:\nbob:1002:XXX:HASH:[DU         ]:LCT-1:\n"));
        d
    }

    #[test]
    fn parsing() {
        let o = db().overview("admin");
        let get = |n: &str| o.users.iter().find(|u| u.name == n).unwrap().clone();
        let admin = get("admin");
        assert_eq!(admin.full_name, "Admin");
        assert!(admin.has_password && !admin.disabled && admin.login);
        assert_eq!(admin.groups, vec!["docker", "sudo"]);
        assert_eq!(admin.sm_role, Some(Role::Admin));
        let media = get("media");
        assert!(!media.has_password && !media.disabled && !media.login);
        assert_eq!(media.samba, Some(true));
        assert_eq!(media.sm_role, None);
        let bob = get("bob");
        assert!(bob.disabled && bob.has_password);
        assert_eq!(bob.samba, Some(false));
        assert!(get("nobody").system && get("root").system);
        assert_eq!(o.users[0].name, "admin");
        let media_g = o.groups.iter().find(|g| g.name == "media").unwrap();
        assert_eq!((media_g.members.clone(), media_g.primary_of.clone()), (vec!["bob".to_string()], vec!["media".to_string()]));
    }

    #[test]
    fn plans() {
        let d = db();
        let nu = |name: &str| NewUser { name: name.into(), password: Secret("pw".into()), samba: true, groups: vec!["media".into()], ..Default::default() };
        let ops = plan_create(&d, &nu("carol")).unwrap();
        assert!(matches!(&ops[0], Op::UserAdd { shell, groups, .. } if shell == NOLOGIN && groups == &["media"]));
        assert!(matches!(&ops[2], Op::SambaSet { .. }));
        assert!(plan_create(&d, &nu("bob")).is_err());
        assert!(plan_create(&d, &nu("sudo")).is_err(), "clashes with a group");
        assert!(plan_create(&d, &NewUser { groups: vec!["nope".into()], ..nu("carol") }).is_err());
        assert!(plan_create(&d, &NewUser { password: Secret("a\nb".into()), ..nu("carol") }).is_err());

        // Groups diff, primary group ignored, GECOS extras kept.
        let ops = plan_update(&d, "admin", "Ada", true, &["docker".into(), "media".into(), "admin".into()]).unwrap();
        assert!(matches!(&ops[0], Op::SetFullName { full_name, .. } if full_name == "Ada"));
        assert!(ops.iter().any(|o| matches!(o, Op::Join { group, .. } if group == "media")));
        assert!(ops.iter().any(|o| matches!(o, Op::Leave { group, .. } if group == "sudo")));
        assert!(!ops.iter().any(|o| matches!(o, Op::Join { group, .. } if group == "admin")));
        assert!(check_self(&d, "admin", &ops).is_err(), "admin would leave sudo");
        let keep = plan_update(&d, "admin", "Admin", true, &["sudo".into()]).unwrap();
        assert!(check_self(&d, "admin", &keep).is_ok());
        assert!(plan_update(&d, "root", "", true, &[]).is_err());

        assert!(plan_delete(&d, "admin", "admin", false).is_err());
        assert!(plan_delete(&d, "admin", "media", true).is_err(), "home is a share");
        let ops = plan_delete(&d, "admin", "media", false).unwrap();
        assert!(matches!(&ops[0], Op::SambaDel { .. }));
        assert!(plan_delete(&d, "admin", "bob", true).is_ok());

        assert!(plan_enabled(&d, "admin", "admin", false).is_err());
        let ops = plan_enabled(&d, "admin", "bob", true).unwrap();
        assert!(matches!(&ops[0], Op::Enable { unlock: true, .. }));

        assert!(plan_samba(&d, "admin", true, None).is_err());
        assert!(plan_samba(&d, "bob", true, None).is_ok());

        assert!(plan_group_delete(&d, "docker").is_err());
        assert!(plan_group_delete(&d, "media").is_err(), "primary group");
        let ops = plan_members(&d, "sudo", &["bob".into()]).unwrap();
        assert_eq!(ops.len(), 2);
        assert!(check_self(&d, "admin", &ops).is_err());
        assert!(plan_members(&d, "media", &["media".into()]).unwrap().iter().any(|o| matches!(o, Op::Leave { user, .. } if user == "bob")));
    }

    #[test]
    fn apply_delete_drops_user_group() {
        let mut d = db();
        d.apply(&[Op::UserDel { name: "bob".into(), remove_home: true }]);
        assert!(d.group("bob").is_none());
        assert!(!d.group("docker").unwrap().members.contains(&"bob".to_string()));
    }

    #[test]
    fn secret_not_printed() {
        let op = Op::Password { name: "x".into(), password: Secret("hunter2".into()) };
        assert!(!format!("{op:?}").contains("hunter2"));
    }
}
