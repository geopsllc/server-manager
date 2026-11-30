//! /etc/exports, edited in place: comments, blank lines and untouched exports
//! stay exactly as written; only the edited export's line is regenerated.

use anyhow::{Result, bail};
use proto::{NfsClient, NfsExport};

#[derive(Debug, Clone)]
pub struct Exports {
    lines: Vec<String>,
}

#[derive(Debug, Clone)]
struct Entry {
    start: usize,
    end: usize,
    export: Option<Parsed>,
}

#[derive(Debug, Clone)]
struct Parsed {
    path: String,
    /// `-opts` given before the clients (applies to clients without their own).
    defaults: Option<String>,
    clients: Vec<NfsClient>,
}

/// exports(5) escapes: `\040` is a space.
fn unescape(s: &str) -> String {
    s.replace("\\040", " ")
}

fn parse_line(l: &str) -> Option<Parsed> {
    let t = l.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let (path, rest) = if let Some(r) = t.strip_prefix('"') {
        let (p, rest) = r.split_once('"')?;
        (p.to_string(), rest)
    } else {
        let end = t.find(char::is_whitespace).unwrap_or(t.len());
        (unescape(&t[..end]), &t[end..])
    };
    let mut defaults = None;
    let mut clients = vec![];
    for tok in rest.split_whitespace() {
        if let Some(d) = tok.strip_prefix('-') {
            defaults = Some(d.to_string());
        } else if let Some((h, o)) = tok.split_once('(') {
            clients.push(NfsClient { host: h.to_string(), options: o.trim_end_matches(')').to_string() });
        } else {
            clients.push(NfsClient { host: tok.to_string(), options: String::new() });
        }
    }
    Some(Parsed { path, defaults, clients })
}

fn render(p: &Parsed) -> String {
    let mut s = if p.path.contains(char::is_whitespace) { format!("\"{}\"", p.path) } else { p.path.clone() };
    if let Some(d) = &p.defaults {
        s.push_str(&format!(" -{d}"));
    }
    for c in &p.clients {
        s.push(' ');
        s.push_str(&c.host);
        if !c.options.is_empty() {
            s.push_str(&format!("({})", c.options));
        }
    }
    s
}

impl Exports {
    pub fn parse(text: &str) -> Self {
        Self { lines: text.lines().map(str::to_string).collect() }
    }

    pub fn text(&self) -> String {
        if self.lines.is_empty() {
            return String::new();
        }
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
                    Some(head) if i < self.lines.len() && !l.trim_start().starts_with('#') => {
                        logical.push_str(head);
                        logical.push(' ');
                    }
                    _ => {
                        logical.push_str(l);
                        break;
                    }
                }
            }
            out.push(Entry { start, end: i, export: parse_line(&logical) });
        }
        out
    }

    pub fn exports(&self) -> Vec<NfsExport> {
        self.entries()
            .into_iter()
            .filter_map(|e| e.export)
            .map(|p| NfsExport {
                path: p.path,
                // A client without options gets the line's -defaults, as exportfs does.
                clients: p
                    .clients
                    .into_iter()
                    .map(|c| NfsClient { options: if c.options.is_empty() { p.defaults.clone().unwrap_or_default() } else { c.options }, ..c })
                    .collect(),
                path_info: None,
            })
            .collect()
    }

    fn find(&self, path: &str) -> Option<Entry> {
        self.entries().into_iter().find(|e| e.export.as_ref().is_some_and(|p| p.path == path))
    }

    pub fn save(&mut self, original: Option<&str>, e: &NfsExport) -> Result<()> {
        if !proto::validate::share_path(&e.path) || e.path.contains('\t') {
            bail!("the path must be an absolute folder path");
        }
        if e.clients.is_empty() {
            bail!("add at least one client");
        }
        for c in &e.clients {
            if !proto::validate::nfs_host(&c.host) {
                bail!("invalid client {:?}: use a host name, IP, network like 10.0.0.0/24, *.domain or *", c.host);
            }
            if !proto::validate::nfs_options(&c.options) {
                bail!("invalid options for {}: {:?}", c.host, c.options);
            }
        }
        let renamed = original.is_some_and(|o| o != e.path);
        if (original.is_none() || renamed) && self.find(&e.path).is_some() {
            bail!("{} is already exported", e.path);
        }
        match original {
            None => {
                while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
                    self.lines.pop();
                }
                self.lines.push(render(&Parsed { path: e.path.clone(), defaults: None, clients: e.clients.clone() }));
            }
            Some(o) => {
                let Some(entry) = self.find(o) else { bail!("{o} is no longer exported (was the file edited?)") };
                let old = entry.export.unwrap();
                // Unchanged? Leave the line (and its formatting) alone.
                let current: Vec<NfsClient> = self.exports().into_iter().find(|x| x.path == o).map(|x| x.clients).unwrap_or_default();
                if !renamed && current == e.clients {
                    return Ok(());
                }
                // Clients now carry their options explicitly, so the -defaults are folded in.
                let _ = old.defaults;
                let line = render(&Parsed { path: e.path.clone(), defaults: None, clients: e.clients.clone() });
                self.lines.splice(entry.start..entry.end, [line]);
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, path: &str) -> Result<()> {
        let Some(e) = self.find(path) else { bail!("{path} is not exported") };
        self.lines.splice(e.start..e.end, []);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# /etc/exports: the access control list for filesystems which may be exported
#               to NFS clients.  See exports(5).
#
/tank/media    10.0.0.0/24(ro,sync,no_subtree_check) 10.0.0.5(rw,sync,no_subtree_check)
\"/tank/vm images\" -rw,no_root_squash \\
    10.0.0.20 10.0.0.21(ro)
/tank/backup\\040old *(ro)
";

    fn c(h: &str, o: &str) -> NfsClient {
        NfsClient { host: h.into(), options: o.into() }
    }

    #[test]
    fn reads() {
        let x = Exports::parse(SAMPLE).exports();
        assert_eq!(x.len(), 3);
        assert_eq!(x[0].path, "/tank/media");
        assert_eq!(x[0].clients, vec![c("10.0.0.0/24", "ro,sync,no_subtree_check"), c("10.0.0.5", "rw,sync,no_subtree_check")]);
        assert_eq!(x[1].path, "/tank/vm images");
        assert_eq!(x[1].clients, vec![c("10.0.0.20", "rw,no_root_squash"), c("10.0.0.21", "ro")]);
        assert_eq!(x[2].path, "/tank/backup old");
    }

    #[test]
    fn edits_in_place() {
        let mut ex = Exports::parse(SAMPLE);
        let mut media = ex.exports()[0].clone();
        // unchanged save keeps the original spacing
        ex.save(Some("/tank/media"), &media).unwrap();
        assert_eq!(ex.text(), SAMPLE);

        media.clients.push(c("10.0.0.6", "rw,sync"));
        ex.save(Some("/tank/media"), &media).unwrap();
        let t = ex.text();
        assert!(t.contains("\n/tank/media 10.0.0.0/24(ro,sync,no_subtree_check) 10.0.0.5(rw,sync,no_subtree_check) 10.0.0.6(rw,sync)\n"), "{t}");
        assert!(t.starts_with("# /etc/exports: the access"));

        let mut vm = ex.exports()[1].clone();
        vm.clients.pop();
        ex.save(Some("/tank/vm images"), &vm).unwrap();
        assert!(ex.text().contains("\n\"/tank/vm images\" 10.0.0.20(rw,no_root_squash)\n/tank/backup\\040old *(ro)\n"), "{}", ex.text());

        ex.save(None, &NfsExport { path: "/tank/new".into(), clients: vec![c("*", "ro")], path_info: None }).unwrap();
        assert!(ex.text().ends_with("*(ro)\n/tank/new *(ro)\n"));
        assert!(ex.save(None, &NfsExport { path: "/tank/new".into(), clients: vec![c("*", "ro")], path_info: None }).is_err());
        assert!(ex.save(None, &NfsExport { path: "/x".into(), clients: vec![c("a b", "ro")], path_info: None }).is_err());

        ex.delete("/tank/media").unwrap();
        assert!(!ex.text().contains("/tank/media"));
        assert!(ex.text().contains("#\n\"/tank/vm images\""));
    }
}
