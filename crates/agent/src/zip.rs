//! Folder downloads as a zip, streamed while it's written. Entries are stored
//! (no compression: photos and videos don't shrink, and it runs at disk
//! speed), ZIP64 where sizes or offsets pass 4 GiB, with CRCs in data
//! descriptors so nothing is read twice. Every length is fixed up front, so the
//! browser gets an exact Content-Length; a file that changes size meanwhile is
//! cut or zero-padded to the size it had when the download started.

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

const Z32: u64 = 0xFFFF_FFFF;

pub struct Entry {
    name: Vec<u8>,
    real: PathBuf,
    size: u64,
    mtime: i64,
    mode: u32,
    dir: bool,
    offset: u64,
}

pub struct Plan {
    entries: Vec<Entry>,
    pub total: u64,
}

impl Entry {
    /// Needs ZIP64 sizes (local header extra and 64-bit data descriptor).
    fn big(&self) -> bool {
        self.size >= Z32
    }
    fn local_len(&self) -> u64 {
        30 + self.name.len() as u64 + 9 + if self.big() { 20 } else { 0 }
    }
    fn tail_len(&self) -> u64 {
        if self.dir { 0 } else if self.big() { 24 } else { 16 }
    }
    fn z64_fields(&self) -> u64 {
        2 * u64::from(self.big()) + u64::from(self.offset >= Z32)
    }
    fn central_len(&self) -> u64 {
        let f = self.z64_fields();
        46 + self.name.len() as u64 + 9 + if f > 0 { 4 + 8 * f } else { 0 }
    }
}

/// Everything under `items` (real paths), named relative to each item's parent.
pub fn plan(items: &[(PathBuf, String)]) -> Result<Plan> {
    let mut entries = vec![];
    for (real, name) in items {
        // Picked items must exist; things vanishing deeper down are just left out.
        std::fs::symlink_metadata(real).with_context(|| format!("{name} no longer exists"))?;
        add(&mut entries, real, name)?;
    }
    let mut offset = 0u64;
    for e in &mut entries {
        e.offset = offset;
        offset += e.local_len() + e.size + e.tail_len();
    }
    let cd: u64 = entries.iter().map(Entry::central_len).sum();
    let z64_end = entries.len() > 0xFFFF || offset >= Z32 || cd >= Z32;
    Ok(Plan { total: offset + cd + 22 + if z64_end { 56 + 20 } else { 0 }, entries })
}

fn add(out: &mut Vec<Entry>, real: &Path, name: &str) -> Result<()> {
    let Ok(lm) = std::fs::symlink_metadata(real) else { return Ok(()) };
    // Links to files are followed; links to folders are left out (no loops).
    let m = if lm.file_type().is_symlink() {
        match std::fs::metadata(real) {
            Ok(m) if m.is_file() => m,
            _ => return Ok(()),
        }
    } else {
        lm
    };
    if m.is_dir() {
        out.push(Entry { name: format!("{name}/").into_bytes(), real: real.into(), size: 0, mtime: m.mtime(), mode: m.mode(), dir: true, offset: 0 });
        let mut kids: Vec<_> = std::fs::read_dir(real).into_iter().flatten().flatten().collect();
        kids.sort_by_key(|e| e.file_name());
        for k in kids {
            add(out, &k.path(), &format!("{name}/{}", k.file_name().to_string_lossy()))?;
        }
    } else if m.is_file() {
        out.push(Entry { name: name.as_bytes().to_vec(), real: real.into(), size: m.len(), mtime: m.mtime(), mode: m.mode(), dir: false, offset: 0 });
    }
    if out.len() > 2_000_000 {
        bail!("too many files for one download");
    }
    Ok(())
}

/// (time, date) in MS-DOS format, UTC.
fn dos(t: i64) -> (u16, u16) {
    let t = t.max(315_532_800); // 1980-01-01, the earliest DOS date
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let time = ((secs / 3600) << 11 | (secs % 3600 / 60) << 5 | (secs % 60) / 2) as u16;
    let date = (((y - 1980).clamp(0, 127)) << 9 | m << 5 | d) as u16;
    (time, date)
}

struct W<F: FnMut(&[u8]) -> bool> {
    sink: F,
    buf: Vec<u8>,
    ok: bool,
}

impl<F: FnMut(&[u8]) -> bool> W<F> {
    fn put(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 256 * 1024 {
            self.flush();
        }
    }
    fn u16(&mut self, v: u16) {
        self.put(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.put(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.put(&v.to_le_bytes());
    }
    fn flush(&mut self) {
        if self.ok && !self.buf.is_empty() {
            self.ok = (self.sink)(&self.buf);
        }
        self.buf.clear();
    }
}

/// Write the whole zip to `sink`; stops early when `sink` returns false (download cancelled).
pub fn write(plan: &Plan, sink: impl FnMut(&[u8]) -> bool) {
    let mut w = W { sink, buf: Vec::with_capacity(512 * 1024), ok: true };
    let mut crcs = Vec::with_capacity(plan.entries.len());
    let mut chunk = vec![0u8; 256 * 1024];
    for e in &plan.entries {
        if !w.ok {
            return;
        }
        let (time, date) = dos(e.mtime);
        let flags: u16 = if e.dir { 0x0800 } else { 0x0808 };
        w.u32(0x0403_4b50);
        w.u16(if e.big() { 45 } else { 20 });
        w.u16(flags);
        w.u16(0);
        w.u16(time);
        w.u16(date);
        w.u32(0);
        let s = if e.big() { Z32 as u32 } else { 0 };
        w.u32(s);
        w.u32(s);
        w.u16(e.name.len() as u16);
        w.u16(9 + if e.big() { 20 } else { 0 });
        w.put(&e.name);
        w.put(&[0x55, 0x54, 5, 0, 1]);
        w.u32(e.mtime.clamp(0, u32::MAX as i64) as u32);
        if e.big() {
            w.put(&[1, 0, 16, 0]);
            w.u64(0);
            w.u64(0);
        }
        if e.dir {
            crcs.push(0);
            continue;
        }
        let mut h = crc32fast::Hasher::new();
        let mut left = e.size;
        if let Ok(mut f) = File::open(&e.real) {
            while left > 0 && w.ok {
                let want = chunk.len().min(left as usize);
                match f.read(&mut chunk[..want]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        h.update(&chunk[..n]);
                        w.put(&chunk[..n]);
                        left -= n as u64;
                    }
                }
            }
        }
        // Shrunk or unreadable: pad so every length stays as announced.
        while left > 0 && w.ok {
            let n = chunk.len().min(left as usize);
            chunk[..n].fill(0);
            h.update(&chunk[..n]);
            w.put(&chunk[..n]);
            left -= n as u64;
        }
        let crc = h.finalize();
        crcs.push(crc);
        w.u32(0x0807_4b50);
        w.u32(crc);
        if e.big() {
            w.u64(e.size);
            w.u64(e.size);
        } else {
            w.u32(e.size as u32);
            w.u32(e.size as u32);
        }
    }
    let cd_start = plan.entries.last().map(|e| e.offset + e.local_len() + e.size + e.tail_len()).unwrap_or(0);
    let mut cd_len = 0u64;
    for (e, crc) in plan.entries.iter().zip(&crcs) {
        let (time, date) = dos(e.mtime);
        let f = e.z64_fields();
        w.u32(0x0201_4b50);
        w.u16(3 << 8 | 45);
        w.u16(if f > 0 { 45 } else { 20 });
        w.u16(if e.dir { 0x0800 } else { 0x0808 });
        w.u16(0);
        w.u16(time);
        w.u16(date);
        w.u32(*crc);
        let s = if e.big() { Z32 as u32 } else { e.size as u32 };
        w.u32(s);
        w.u32(s);
        w.u16(e.name.len() as u16);
        w.u16(9 + if f > 0 { 4 + 8 * f as u16 } else { 0 });
        w.u16(0);
        w.u16(0);
        w.u16(0);
        let kind = if e.dir { 0o040000 } else { 0o100000 };
        w.u32(((kind | (e.mode & 0o7777)) << 16) | u32::from(e.dir) * 0x10);
        w.u32(if e.offset >= Z32 { Z32 as u32 } else { e.offset as u32 });
        w.put(&e.name);
        w.put(&[0x55, 0x54, 5, 0, 1]);
        w.u32(e.mtime.clamp(0, u32::MAX as i64) as u32);
        if f > 0 {
            w.u16(1);
            w.u16(8 * f as u16);
            if e.big() {
                w.u64(e.size);
                w.u64(e.size);
            }
            if e.offset >= Z32 {
                w.u64(e.offset);
            }
        }
        cd_len += e.central_len();
    }
    let n = plan.entries.len() as u64;
    let z64_end = n > 0xFFFF || cd_start >= Z32 || cd_len >= Z32;
    if z64_end {
        let at = cd_start + cd_len;
        w.u32(0x0606_4b50);
        w.u64(44);
        w.u16(3 << 8 | 45);
        w.u16(45);
        w.u32(0);
        w.u32(0);
        w.u64(n);
        w.u64(n);
        w.u64(cd_len);
        w.u64(cd_start);
        w.u32(0x0706_4b50);
        w.u32(0);
        w.u64(at);
        w.u32(1);
    }
    w.u32(0x0605_4b50);
    w.u16(0);
    w.u16(0);
    let c16 = if z64_end { 0xFFFF } else { n as u16 };
    w.u16(c16);
    w.u16(c16);
    w.u32(if z64_end { Z32 as u32 } else { cd_len as u32 });
    w.u32(if z64_end { Z32 as u32 } else { cd_start as u32 });
    w.u16(0);
    w.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_length_and_unzips() {
        let d = std::env::temp_dir().join(format!("sm-zip-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Photos/2024/empty")).unwrap();
        std::fs::write(d.join("Photos/a.txt"), "hello").unwrap();
        std::fs::write(d.join("Photos/2024/ü b.bin"), vec![7u8; 300_000]).unwrap();
        let p = plan(&[(d.join("Photos"), "Photos".into())]).unwrap();
        let mut out = vec![];
        write(&p, |b| {
            out.extend_from_slice(b);
            true
        });
        assert_eq!(out.len() as u64, p.total);
        let z = d.join("t.zip");
        std::fs::write(&z, &out).unwrap();
        // The system unzip must accept it and see every entry with the right CRC.
        if let Ok(o) = std::process::Command::new("unzip").arg("-t").arg(&z).output() {
            let s = String::from_utf8_lossy(&o.stdout);
            assert!(o.status.success(), "{s}");
            assert!(s.contains("No errors"), "{s}");
        }
        // macOS: extract with ditto (Archive Utility's engine) and compare.
        let x = d.join("x");
        if let Ok(o) = std::process::Command::new("ditto").args(["-x", "-k"]).arg(&z).arg(&x).output() {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            assert_eq!(std::fs::read(x.join("Photos/a.txt")).unwrap(), b"hello");
            assert_eq!(std::fs::read(x.join("Photos/2024/ü b.bin")).unwrap().len(), 300_000);
            assert!(x.join("Photos/2024/empty").is_dir());
        }
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn dos_dates() {
        assert_eq!(dos(315_532_800), (0, 1 << 5 | 1));
        let (t, d) = dos(1_796_006_674); // 2026-11-30 02:44:34 UTC
        assert_eq!((d >> 9, (d >> 5) & 15, d & 31), (46, 11, 30));
        assert_eq!((t >> 11, (t >> 5) & 63, (t & 31) * 2), (2, 44, 34));
    }

    /// ZIP64: a 4.5 GiB (sparse) file. Slow, so run with --ignored.
    #[test]
    #[ignore]
    fn zip64_big_file() {
        let d = std::env::temp_dir().join(format!("sm-zip64-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Movies")).unwrap();
        std::fs::File::create(d.join("Movies/big.mkv")).unwrap().set_len(4_500_000_000).unwrap();
        std::fs::write(d.join("Movies/small.txt"), "x").unwrap();
        let p = plan(&[(d.join("Movies"), "Movies".into())]).unwrap();
        let z = d.join("t.zip");
        let mut f = std::io::BufWriter::new(std::fs::File::create(&z).unwrap());
        write(&p, |b| std::io::Write::write_all(&mut f, b).is_ok());
        drop(f);
        assert_eq!(std::fs::metadata(&z).unwrap().len(), p.total);
        let o = std::process::Command::new("unzip").arg("-t").arg(&z).output().unwrap();
        let s = String::from_utf8_lossy(&o.stdout);
        std::fs::remove_dir_all(&d).unwrap();
        assert!(o.status.success() && s.contains("No errors"), "{s}");
    }
}
