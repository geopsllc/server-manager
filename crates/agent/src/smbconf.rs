//! smb.conf, edited in place: comments, blank lines, ordering, key spelling and
//! untouched parameters survive every edit. Only the lines that change are rewritten.
//!
//! Samba ignores case, spaces and underscores in parameter names and has a few
//! synonyms (`writable` = not `read only`, `public` = `guest ok`, …); edits update
//! whichever spelling the file already uses.

use anyhow::{Result, bail};
use proto::SmbShare;

#[derive(Debug, Clone)]
pub struct Conf {
    lines: Vec<String>,
}

#[derive(Debug, Clone)]
enum Kind {
    Section(String),
    Param(String, String),
    Other,
}

#[derive(Debug, Clone)]
struct Entry {
    /// Physical lines [start, end): a logical line may continue with a trailing `\`.
    start: usize,
    end: usize,
    kind: Kind,
}

/// Canonical form of a parameter name: "Read Only" → "readonly".
pub fn norm(k: &str) -> String {
    k.chars().filter(|c| !c.is_whitespace() && *c != '_').flat_map(char::to_lowercase).collect()
}

fn truthy(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" | "on" => Some(true),
        "no" | "false" | "0" | "off" => Some(false),
        _ => None,
    }
}

fn yn(b: bool) -> &'static str {
    if b { "yes" } else { "no" }
}

/// Share fields the form edits: (canonical key, synonyms, inverse synonyms).
const PATH: &[&str] = &["path", "directory"];
const COMMENT: &[&str] = &["comment"];
const READ_ONLY: &[&str] = &["readonly"];
const WRITABLE: &[&str] = &["writable", "writeable", "writeok"];
const BROWSEABLE: &[&str] = &["browseable", "browsable"];
const GUEST_OK: &[&str] = &["guestok", "public"];
const VALID_USERS: &[&str] = &["validusers"];
const WRITE_LIST: &[&str] = &["writelist"];

fn managed(k: &str) -> bool {
    [PATH, COMMENT, READ_ONLY, WRITABLE, BROWSEABLE, GUEST_OK, VALID_USERS, WRITE_LIST].iter().any(|g| g.contains(&k))
}

impl Conf {
    pub fn parse(text: &str) -> Self {
        Self { lines: text.lines().map(str::to_string).collect() }
    }

    pub fn text(&self) -> String {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s
    }

    fn entries(&self) -> Vec<Entry> {
        let mut out = vec![];
        let mut i = 0;
        while i < self.lines.len() {
            let start = i;
            let mut logical = String::new();
            loop {
                let l = &self.lines[i];
                i += 1;
                match l.trim_end().strip_suffix('\\') {
                    Some(head) if i < self.lines.len() => logical.push_str(head),
                    _ => {
                        logical.push_str(l);
                        break;
                    }
                }
            }
            let t = logical.trim();
            let kind = if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                Kind::Other
            } else if let Some(name) = t.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(n, _)| n.trim()) {
                Kind::Section(name.to_string())
            } else if let Some((k, v)) = t.split_once('=') {
                Kind::Param(k.trim().to_string(), v.trim().to_string())
            } else {
                Kind::Other
            };
            out.push(Entry { start, end: i, kind });
        }
        out
    }

    /// All sections in order with their parameters. Parameters before the first
    /// section header belong to [global], as in Samba.
    pub fn sections(&self) -> Vec<(String, Vec<(String, String)>)> {
        let mut out: Vec<(String, Vec<(String, String)>)> = vec![];
        for e in self.entries() {
            match e.kind {
                Kind::Section(n) => out.push((n, vec![])),
                Kind::Param(k, v) => {
                    if out.is_empty() {
                        out.push(("global".into(), vec![]));
                    }
                    out.last_mut().unwrap().1.push((k, v));
                }
                Kind::Other => {}
            }
        }
        out
    }

    /// Entry indexes: (header, params) of a section (case-insensitive name).
    fn section(&self, entries: &[Entry], name: &str) -> Option<(usize, Vec<usize>)> {
        let h = entries.iter().position(|e| matches!(&e.kind, Kind::Section(n) if n.eq_ignore_ascii_case(name)))?;
        let params = entries[h + 1..]
            .iter()
            .enumerate()
            .take_while(|(_, e)| !matches!(e.kind, Kind::Section(_)))
            .filter(|(_, e)| matches!(e.kind, Kind::Param(..)))
            .map(|(i, _)| h + 1 + i)
            .collect();
        Some((h, params))
    }

    pub fn has_section(&self, name: &str) -> bool {
        self.section(&self.entries(), name).is_some()
    }

    fn replace(&mut self, start: usize, end: usize, with: Vec<String>) {
        self.lines.splice(start..end, with);
    }

    /// Set one parameter. `names` are accepted spellings (normalized); `inverse`
    /// spellings mean the opposite boolean. `value` None removes it. When absent,
    /// it's added only if `add` is true.
    fn set(&mut self, sec: &str, names: &[&str], inverse: &[&str], value: Option<&str>, add: bool) {
        let entries = self.entries();
        let Some((h, params)) = self.section(&entries, sec) else { return };
        let hits: Vec<(usize, bool)> = params
            .iter()
            .filter_map(|&i| match &entries[i].kind {
                Kind::Param(k, _) if names.contains(&norm(k).as_str()) => Some((i, false)),
                Kind::Param(k, _) if inverse.contains(&norm(k).as_str()) => Some((i, true)),
                _ => None,
            })
            .collect();
        // Work bottom-up so earlier line numbers stay valid.
        if let Some(&(last, inv)) = hits.last() {
            // Samba uses the last occurrence; update that one, drop earlier duplicates.
            let e = &entries[last];
            let line = &self.lines[e.start];
            let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            let Kind::Param(key, old) = &e.kind else { unreachable!() };
            match value {
                Some(v) => {
                    let v = if inv { truthy(v).map(|b| yn(!b).to_string()).unwrap_or(v.to_string()) } else { v.to_string() };
                    // Same meaning: leave the line exactly as written (continuations, spacing, yes/true).
                    let same = old.trim() == v.trim() || (truthy(old).is_some() && truthy(old) == truthy(&v));
                    if !same {
                        self.replace(e.start, e.end, vec![format!("{indent}{key} = {v}")]);
                    }
                }
                None => self.replace(e.start, e.end, vec![]),
            }
            for &(i, _) in hits[..hits.len() - 1].iter().rev() {
                let e = &entries[i];
                self.replace(e.start, e.end, vec![]);
            }
            return;
        }
        let (Some(v), true) = (value, add) else { return };
        let (at, indent) = match params.last() {
            Some(&i) => {
                let l = &self.lines[entries[i].start];
                (entries[i].end, l.chars().take_while(|c| c.is_whitespace()).collect::<String>())
            }
            None => (entries[h].end, "   ".to_string()),
        };
        let key = display_key(names[0]);
        self.lines.insert(at, format!("{indent}{key} = {v}"));
    }

    fn params(&self, sec: &str) -> Vec<(String, String)> {
        self.sections().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(sec)).map(|(_, p)| p).unwrap_or_default()
    }

    #[cfg(test)]
    pub fn share(&self, name: &str) -> Option<SmbShare> {
        let (n, p) = self.sections().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Some(to_share(&n, &p))
    }

    pub fn shares(&self) -> Vec<SmbShare> {
        self.sections().iter().filter(|(n, _)| !n.eq_ignore_ascii_case("global")).map(|(n, p)| to_share(n, p)).collect()
    }

    /// Create or update a share from the form. `original` is its name before the edit.
    pub fn save_share(&mut self, original: Option<&str>, s: &SmbShare) -> Result<()> {
        if !proto::validate::smb_share_name(&s.name) {
            bail!("invalid share name");
        }
        if !proto::validate::share_path(&s.path) {
            bail!("the path must be an absolute folder path");
        }
        for v in [&s.comment, &s.valid_users, &s.write_list] {
            if !proto::validate::smb_value(v) {
                bail!("values can't contain line breaks or end with a backslash");
            }
        }
        for (k, v) in &s.extra {
            if !proto::validate::smb_key(k) || !proto::validate::smb_value(v) {
                bail!("invalid parameter {k:?}");
            }
            if managed(&norm(k)) {
                bail!("set {k:?} with the form fields, not as an extra parameter");
            }
        }
        let renamed = original.is_some_and(|o| !o.eq_ignore_ascii_case(&s.name));
        if (original.is_none() || renamed) && self.has_section(&s.name) {
            bail!("a share named {:?} already exists", s.name);
        }
        match original {
            None => {
                while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
                    self.lines.pop();
                }
                self.lines.push(String::new());
                self.lines.push(format!("[{}]", s.name));
            }
            Some(o) => {
                let entries = self.entries();
                let Some((h, _)) = self.section(&entries, o) else { bail!("share {o:?} not found (was it removed?)") };
                if matches!(o.to_ascii_lowercase().as_str(), "global" | "homes" | "printers" | "print$") {
                    bail!("[{o}] is edited by hand");
                }
                if renamed {
                    let e = &entries[h];
                    let indent: String = self.lines[e.start].chars().take_while(|c| c.is_whitespace()).collect();
                    self.replace(e.start, e.end, vec![format!("{indent}[{}]", s.name)]);
                }
            }
        }
        let n = s.name.as_str();
        self.set(n, PATH, &[], Some(&s.path), true);
        let opt = |v: &str| (!v.trim().is_empty()).then(|| v.trim().to_string());
        self.set(n, COMMENT, &[], opt(&s.comment).as_deref(), true);
        // Booleans are written when they differ from Samba's default or already appear.
        self.set(n, READ_ONLY, WRITABLE, Some(yn(s.read_only)), !s.read_only);
        self.set(n, BROWSEABLE, &[], Some(yn(s.browseable)), !s.browseable);
        self.set(n, GUEST_OK, &[], Some(yn(s.guest_ok)), s.guest_ok);
        self.set(n, VALID_USERS, &[], opt(&s.valid_users).as_deref(), true);
        self.set(n, WRITE_LIST, &[], opt(&s.write_list).as_deref(), true);

        // Extra parameters: update, add, and drop the ones the form removed.
        let wanted: Vec<String> = s.extra.iter().map(|(k, _)| norm(k)).collect();
        for (k, _) in self.params(n) {
            let nk = norm(&k);
            if !managed(&nk) && !wanted.contains(&nk) {
                self.set(n, &[nk.as_str()], &[], None, false);
            }
        }
        for (k, v) in &s.extra {
            let nk = norm(k);
            let exists = self.params(n).iter().any(|(x, _)| norm(x) == nk);
            if exists {
                self.set(n, &[nk.as_str()], &[], Some(v.trim()), false);
            } else {
                // Keep the user's spelling for new keys.
                let entries = self.entries();
                let (h, params) = self.section(&entries, n).unwrap();
                let (at, indent) = match params.last() {
                    Some(&i) => (entries[i].end, self.lines[entries[i].start].chars().take_while(|c| c.is_whitespace()).collect()),
                    None => (entries[h].end, "   ".to_string()),
                };
                self.lines.insert(at, format!("{indent}{} = {}", k.trim(), v.trim()));
            }
        }
        Ok(())
    }

    pub fn delete_share(&mut self, name: &str) -> Result<()> {
        if matches!(name.to_ascii_lowercase().as_str(), "global" | "homes" | "printers" | "print$") {
            bail!("[{name}] is edited by hand");
        }
        let entries = self.entries();
        let Some((h, params)) = self.section(&entries, name) else { bail!("share {name:?} not found") };
        let end = params.last().map(|&i| entries[i].end).unwrap_or(entries[h].end);
        let start = entries[h].start;
        self.replace(start, end, vec![]);
        // Don't leave a double blank line behind.
        if start > 0 && start < self.lines.len() && self.lines[start - 1].trim().is_empty() && self.lines[start].trim().is_empty() {
            self.lines.remove(start);
        }
        while self.lines.last().is_some_and(|l| l.trim().is_empty()) && self.lines.len() > 1 {
            self.lines.pop();
        }
        Ok(())
    }
}

fn display_key(canon: &str) -> &'static str {
    match canon {
        "path" => "path",
        "comment" => "comment",
        "readonly" => "read only",
        "browseable" => "browseable",
        "guestok" => "guest ok",
        "validusers" => "valid users",
        "writelist" => "write list",
        _ => "unknown",
    }
}

fn to_share(name: &str, params: &[(String, String)]) -> SmbShare {
    let mut s = SmbShare { name: name.to_string(), read_only: true, browseable: true, ..Default::default() };
    for (k, v) in params {
        let nk = norm(k);
        let b = truthy(v);
        match nk.as_str() {
            _ if PATH.contains(&nk.as_str()) => s.path = v.clone(),
            "comment" => s.comment = v.clone(),
            "readonly" => s.read_only = b.unwrap_or(s.read_only),
            _ if WRITABLE.contains(&nk.as_str()) => s.read_only = b.map(|b| !b).unwrap_or(s.read_only),
            _ if BROWSEABLE.contains(&nk.as_str()) => s.browseable = b.unwrap_or(s.browseable),
            _ if GUEST_OK.contains(&nk.as_str()) => s.guest_ok = b.unwrap_or(s.guest_ok),
            "validusers" => s.valid_users = v.clone(),
            "writelist" => s.write_list = v.clone(),
            _ => s.extra.push((k.clone(), v.clone())),
        }
    }
    s.special = matches!(name.to_ascii_lowercase().as_str(), "homes" | "printers" | "print$");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# Main Samba config
[global]
   workgroup = WORKGROUP
   server string = %h server
;  wins support = no
   map to guest = bad user

# Movies and music
[Media]
   path = /tank/media
   Writeable = yes
   browsable = yes
   valid users = @family
   create mask = 0664
   vfs objects = catia \\
      fruit streams_xattr
   fruit:time machine = yes
   fruit:time machine max size = 2T

[homes]
   comment = Home Directories
   browseable = no
";

    #[test]
    fn reads_shares() {
        let c = Conf::parse(SAMPLE);
        let shares = c.shares();
        assert_eq!(shares.len(), 2);
        let m = &shares[0];
        assert_eq!((m.name.as_str(), m.path.as_str(), m.read_only, m.browseable, m.guest_ok), ("Media", "/tank/media", false, true, false));
        assert_eq!(m.valid_users, "@family");
        assert_eq!(m.extra[..2], [("create mask".into(), "0664".into()), ("vfs objects".into(), "catia       fruit streams_xattr".into())]);
        assert_eq!(m.extra[2], ("fruit:time machine".into(), "yes".into()));
        assert!(shares[1].special && !shares[1].browseable);
        assert_eq!(c.sections()[0].1[0], ("workgroup".into(), "WORKGROUP".into()));
    }

    #[test]
    fn edits_in_place() {
        let mut c = Conf::parse(SAMPLE);
        let mut m = c.share("media").unwrap();
        m.read_only = true; // via the inverse synonym "Writeable"
        m.guest_ok = true; // new line
        m.valid_users = String::new(); // removed
        m.extra.retain(|(k, _)| k != "create mask");
        m.extra.push(("force group".into(), "family".into()));
        c.save_share(Some("Media"), &m).unwrap();
        let t = c.text();
        assert!(t.contains("   Writeable = no\n"), "{t}");
        assert!(t.contains("   guest ok = yes\n"));
        assert!(!t.contains("valid users") && !t.contains("create mask"));
        assert!(t.contains("   vfs objects = catia \\\n      fruit streams_xattr\n   fruit:time machine = yes\n   fruit:time machine max size = 2T\n   guest ok = yes\n   force group = family\n"), "{t}");
        assert!(t.contains("   browsable = yes\n"), "unchanged lines keep their spelling");
        // untouched parts are byte-for-byte the same
        assert!(t.starts_with("# Main Samba config\n[global]\n   workgroup = WORKGROUP\n   server string = %h server\n;  wins support = no\n"));
        assert!(t.contains("# Movies and music\n[Media]\n   path = /tank/media\n"));
        assert!(t.ends_with("[homes]\n   comment = Home Directories\n   browseable = no\n"));
        assert_eq!(key(&Conf::parse(&t).share("Media").unwrap()), key(&m));
    }

    #[test]
    fn create_rename_delete() {
        let mut c = Conf::parse(SAMPLE);
        let new = SmbShare { name: "Backup".into(), path: "/tank/backup".into(), comment: "Time Machine".into(), read_only: false, browseable: true, ..Default::default() };
        c.save_share(None, &new).unwrap();
        assert!(c.text().ends_with("   browseable = no\n\n[Backup]\n   path = /tank/backup\n   comment = Time Machine\n   read only = no\n"), "{}", c.text());
        assert!(c.save_share(None, &new).is_err(), "duplicate");

        let mut r = c.share("Media").unwrap();
        r.name = "Movies".into();
        c.save_share(Some("Media"), &r).unwrap();
        assert!(c.text().contains("# Movies and music\n[Movies]\n"));

        c.delete_share("Movies").unwrap();
        let t = c.text();
        assert!(!t.contains("[Movies]") && !t.contains("vfs objects") && !t.contains("fruit"));
        assert!(t.contains("# Movies and music\n\n[homes]"), "{t}");
        assert!(c.delete_share("homes").is_err());
        assert!(c.save_share(None, &SmbShare { name: "x".into(), path: "relative".into(), ..Default::default() }).is_err());
    }

    fn key(s: &SmbShare) -> impl PartialEq + std::fmt::Debug {
        let mut e = s.extra.clone();
        e.sort();
        (s.name.clone(), s.path.clone(), s.read_only, s.browseable, s.guest_ok, s.valid_users.clone(), s.write_list.clone(), e)
    }
}
