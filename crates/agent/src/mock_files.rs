//! Sample files for the mock file manager: a small NAS layout with documents,
//! photos (real little PNGs) and a few big sparse "movies" for transfer testing.

use std::fs;
use std::path::Path;

use anyhow::Result;

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// An uncompressed (stored-deflate) RGB PNG with a colour gradient.
pub fn png(w: u32, h: u32, hue: u8) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((w * 3 + 1) * h) as usize);
    for y in 0..h {
        raw.push(0);
        for x in 0..w {
            let fx = x * 255 / w.max(1);
            let fy = y * 255 / h.max(1);
            raw.extend_from_slice(&[((fx as u16 + hue as u16) % 256) as u8, (fy as u8).wrapping_add(hue / 2), 255 - (fx as u8 / 2)]);
        }
    }
    let mut z = vec![0x78, 0x01];
    for (i, chunk) in raw.chunks(65535).enumerate() {
        let last = (i + 1) * 65535 >= raw.len();
        z.push(last as u8);
        let n = chunk.len() as u16;
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&(!n).to_le_bytes());
        z.extend_from_slice(chunk);
    }
    z.extend_from_slice(&adler32(&raw).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = kind.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    };
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

pub fn seed(root: &Path) -> Result<()> {
    let dirs = [
        "etc", "root", "var/log", "home/alice/Documents", "home/bob", "srv", "fast/vm", "fast/scratch",
        "tank/backup/macbook", "tank/media/Movies", "tank/media/Music/Miles Davis/Kind of Blue", "tank/media/Photos/2024/Iceland",
        "tank/media/Photos/2025/Lisbon", "tank/public", "tank/timemachine",
    ];
    for d in dirs {
        fs::create_dir_all(root.join(d))?;
    }
    let text = [
        ("etc/hostname", "nas\n"),
        ("etc/fstab", crate::mock::FSTAB),
        ("var/log/syslog", "Nov 30 03:00:01 nas CRON[1234]: (root) CMD (test -x /usr/sbin/anacron)\n"),
        ("home/alice/Documents/shopping.txt", "milk\neggs\ncoffee\n"),
        ("home/alice/Documents/notes.md", "# Notes\n\n- renew the domain\n- back up the photos\n"),
        ("home/alice/.bashrc", "export EDITOR=nano\n"),
        ("tank/public/README.txt", "Anyone on the LAN can read this share.\n"),
        ("tank/media/Music/Miles Davis/Kind of Blue/tracks.txt", "1. So What\n2. Freddie Freeloader\n3. Blue in Green\n"),
    ];
    for (p, t) in text {
        fs::write(root.join(p), t)?;
    }
    for (i, name) in ["glacier.png", "black-beach.png", "aurora.png", "waterfall.png"].iter().enumerate() {
        fs::write(root.join("tank/media/Photos/2024/Iceland").join(name), png(480, 320, i as u8 * 60))?;
    }
    for (i, name) in ["tram-28.png", "alfama.png", "sunset.png"].iter().enumerate() {
        fs::write(root.join("tank/media/Photos/2025/Lisbon").join(name), png(400, 300, 30 + i as u8 * 70))?;
    }
    // Sparse files: big on paper, cheap on disk, real bytes to copy.
    for (p, size) in [("tank/media/Movies/Dune (2021).mkv", 900u64 << 20), ("tank/media/Movies/Arrival (2016).mkv", 600 << 20), ("tank/backup/macbook/home.tar", 300 << 20), ("fast/vm/ubuntu.qcow2", 200 << 20)] {
        fs::File::create(root.join(p))?.set_len(size)?;
    }
    for i in 1..=40 {
        fs::write(root.join(format!("tank/media/Music/Miles Davis/track-{i:02}.flac")), vec![0u8; 64 * 1024])?;
    }
    std::os::unix::fs::symlink("../../tank/media", root.join("home/alice/media")).ok();
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn png_header() {
        let p = super::png(4, 3, 0);
        assert_eq!(&p[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(super::crc32(b"IEND"), 0xAE42_6082);
    }
}
