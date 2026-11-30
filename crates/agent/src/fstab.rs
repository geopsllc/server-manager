//! /etc/fstab, edited in place: comments, blank lines and other entries stay
//! exactly as written; only the entry being added, changed or removed is touched.

use anyhow::{Result, bail};

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// UUID=…, LABEL=…, /dev/…
    pub spec: String,
    pub mountpoint: String,
    pub fstype: String,
    pub options: String,
    pub dump: String,
    pub pass: String,
}

#[derive(Debug, Clone)]
pub struct Fstab {
    lines: Vec<String>,
}

/// fstab(5) escapes spaces in fields as \040.
fn unescape(s: &str) -> String {
    s.replace("\\040", " ").replace("\\011", "\t")
}
fn escape(s: &str) -> String {
    s.replace(' ', "\\040").replace('\t', "\\011")
}

fn parse_line(l: &str) -> Option<Entry> {
    let t = l.trim();
    if t.is_empty() || t.starts_with('#') {
        return None;
    }
    let f: Vec<&str> = t.split_whitespace().collect();
    if f.len() < 3 {
        return None;
    }
    Some(Entry {
        spec: unescape(f[0]),
        mountpoint: unescape(f[1]),
        fstype: f[2].to_string(),
        options: f.get(3).unwrap_or(&"defaults").to_string(),
        dump: f.get(4).unwrap_or(&"0").to_string(),
        pass: f.get(5).unwrap_or(&"0").to_string(),
    })
}

pub fn render(e: &Entry) -> String {
    format!("{} {} {} {} {} {}", escape(&e.spec), escape(&e.mountpoint), e.fstype, e.options, e.dump, e.pass)
}

/// Mount options as written in fstab: no spaces, quotes or other line breakers.
pub fn valid_options(o: &str) -> bool {
    !o.is_empty() && o.len() <= 512 && o.chars().all(|c| c.is_ascii_alphanumeric() || ",=_.:/+-@".contains(c))
}

impl Fstab {
    pub fn parse(text: &str) -> Self {
        Self { lines: text.lines().map(str::to_string).collect() }
    }

    pub fn text(&self) -> String {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.lines.iter().filter_map(|l| parse_line(l)).collect()
    }

    fn index_of(&self, mountpoint: &str) -> Option<usize> {
        self.lines.iter().position(|l| parse_line(l).is_some_and(|e| e.mountpoint == mountpoint))
    }

    /// Add an entry, or update the one for the same mount point (keeping its line
    /// untouched when nothing changed).
    pub fn upsert(&mut self, e: &Entry) -> Result<()> {
        if !valid_options(&e.options) {
            bail!("invalid mount options {:?}", e.options);
        }
        if !proto::validate::share_path(&e.mountpoint) {
            bail!("invalid mount point");
        }
        match self.index_of(&e.mountpoint) {
            Some(i) => {
                if parse_line(&self.lines[i]).as_ref() != Some(e) {
                    self.lines[i] = render(e);
                }
            }
            None => {
                if let Some(other) = self.entries().into_iter().find(|x| x.spec == e.spec && x.fstype != "swap") {
                    bail!("{} is already in fstab at {}", e.spec, other.mountpoint);
                }
                while self.lines.last().is_some_and(|l| l.trim().is_empty()) {
                    self.lines.pop();
                }
                self.lines.push(render(e));
            }
        }
        Ok(())
    }

    pub fn remove(&mut self, mountpoint: &str) -> Result<()> {
        let Some(i) = self.index_of(mountpoint) else { bail!("{mountpoint} is not in fstab") };
        self.lines.remove(i);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# /etc/fstab: static file system information.
UUID=1111-AAAA  /boot/efi  vfat  umask=0077  0  1
/dev/disk/by-uuid/abcd /  ext4  defaults  0  1
/swap.img\tnone\tswap\tsw\t0\t0

# data
UUID=deadbeef   /tank      ext4  defaults,nofail  0  2
";

    #[test]
    fn edits() {
        let mut f = Fstab::parse(SAMPLE);
        assert_eq!(f.entries().len(), 4);
        let mut tank = f.entries()[3].clone();
        f.upsert(&tank).unwrap();
        assert_eq!(f.text(), SAMPLE, "unchanged entry keeps its formatting");

        tank.options = "defaults,nofail,noatime".into();
        f.upsert(&tank).unwrap();
        assert!(f.text().ends_with("# data\nUUID=deadbeef /tank ext4 defaults,nofail,noatime 0 2\n"));

        let new = Entry { spec: "UUID=feed".into(), mountpoint: "/mnt/new disk".into(), fstype: "xfs".into(), options: "defaults,nofail".into(), dump: "0".into(), pass: "0".into() };
        f.upsert(&new).unwrap();
        assert!(f.text().ends_with("UUID=feed /mnt/new\\040disk xfs defaults,nofail 0 0\n"));
        assert_eq!(Fstab::parse(&f.text()).entries()[4].mountpoint, "/mnt/new disk");
        assert!(f.upsert(&Entry { mountpoint: "/other".into(), ..new.clone() }).is_err(), "same device twice");
        assert!(f.upsert(&Entry { options: "rw x".into(), ..new.clone() }).is_err());

        f.remove("/tank").unwrap();
        assert!(!f.text().contains("deadbeef"));
        assert!(f.text().starts_with("# /etc/fstab: static file system information.\nUUID=1111-AAAA  /boot/efi  vfat"));
    }
}
