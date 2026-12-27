//! A file's contents from one disk to another: one thread reads while the other writes, so
//! a copy runs at the speed of the slower disk instead of the two taking turns.
//!
//! Between solid-state disks it goes past the kernel's cache (O_DIRECT): copying through it
//! costs an older CPU more time than a fast NVMe drive needs. Hard disks and file systems
//! without a plain disk of their own (network, btrfs, ZFS) are read and written through the
//! cache, a little ahead of the disk.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::sync::mpsc::sync_channel;

/// Direct I/O wants offsets, lengths and memory in whole blocks.
const BLOCK: usize = 4096;
const CHUNK: usize = 4 << 20;
/// Chunks read ahead of the writer.
const AHEAD: usize = 4;
/// Shorter than this, a second thread isn't worth it.
const SMALL: u64 = 8 << 20;

pub enum Error<E> {
    Io(io::Error),
    /// What `on` returned.
    Stopped(E),
}

impl<E> From<io::Error> for Error<E> {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

/// Memory that starts on a block.
struct Buf {
    mem: Vec<u8>,
    at: usize,
    len: usize,
}

impl Buf {
    fn new(size: usize) -> Self {
        let mem = vec![0u8; size + BLOCK];
        let at = mem.as_ptr().align_offset(BLOCK).min(BLOCK);
        Buf { mem, at, len: 0 }
    }
    fn space(&mut self) -> &mut [u8] {
        let end = self.mem.len() - BLOCK + self.at;
        &mut self.mem[self.at..end]
    }
    fn data(&self) -> &[u8] {
        &self.mem[self.at..self.at + self.len]
    }
}

/// Is it on a disk without moving parts? Not known (no disk of its own) counts as no.
#[cfg(target_os = "linux")]
fn solid(f: &File) -> bool {
    let Ok(dev) = f.metadata().map(|m| m.dev()) else { return false };
    let dir = format!("/sys/dev/block/{}:{}", libc::major(dev), libc::minor(dev));
    // A partition's settings are its disk's.
    ["queue/rotational", "../queue/rotational"].iter().find_map(|p| std::fs::read_to_string(format!("{dir}/{p}")).ok()).is_some_and(|s| s.trim() == "0")
}
#[cfg(not(target_os = "linux"))]
fn solid(f: &File) -> bool {
    f.metadata().is_ok_and(|m| m.dev() == u64::MAX)
}

/// Turn the cache off or on for a file; false when its file system can't.
#[cfg(target_os = "linux")]
fn set_direct(f: &File, on: bool) -> bool {
    unsafe {
        let fl = libc::fcntl(f.as_raw_fd(), libc::F_GETFL);
        fl >= 0 && libc::fcntl(f.as_raw_fd(), libc::F_SETFL, if on { fl | libc::O_DIRECT } else { fl & !libc::O_DIRECT }) == 0
    }
}
#[cfg(not(target_os = "linux"))]
fn set_direct(f: &File, on: bool) -> bool {
    f.as_raw_fd() >= 0 && !on
}

fn refused(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::EINVAL)
}

/// Fill as much of `buf` as one read gives; `direct` is cleared where it can't go on.
fn read(mut f: &File, buf: &mut Buf, direct: &mut bool) -> io::Result<()> {
    loop {
        match f.read(buf.space()) {
            Ok(n) => {
                buf.len = n;
                // The end, unless the file grows: the next read wouldn't start on a block.
                if *direct && n % BLOCK != 0 {
                    *direct = false;
                    set_direct(f, false);
                }
                return Ok(());
            }
            Err(e) if *direct && refused(&e) => {
                *direct = false;
                set_direct(f, false);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn write(mut f: &File, mut data: &[u8], direct: &mut bool) -> io::Result<()> {
    while !data.is_empty() {
        if *direct && data.len() % BLOCK != 0 {
            *direct = false;
            set_direct(f, false);
        }
        match f.write(data) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => data = &data[n..],
            Err(e) if *direct && refused(&e) => {
                *direct = false;
                set_direct(f, false);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Copy `input` from `start` to its end into `out`, which holds what comes before. `on` is
/// called with the bytes just written (0 before the first): it may wait (a pause), and its
/// error ends the copy. The caller syncs `out`.
pub fn copy<E>(input: &File, out: &File, start: u64, on: impl FnMut(u64) -> Result<(), E>) -> Result<(), Error<E>> {
    copy_with(input, out, start, solid(input), solid(out), on)
}

fn copy_with<E>(input: &File, out: &File, start: u64, direct_in: bool, direct_out: bool, mut on: impl FnMut(u64) -> Result<(), E>) -> Result<(), Error<E>> {
    (&*input).seek(SeekFrom::Start(start))?;
    (&*out).seek(SeekFrom::Start(start))?;
    let left = input.metadata()?.len().saturating_sub(start);
    let whole = start % BLOCK as u64 == 0 && left >= SMALL;
    let mut direct_in = whole && direct_in && set_direct(input, true);
    let mut direct_out = whole && direct_out && set_direct(out, true);
    let mut wb = Writeback::new(start);
    on(0).map_err(Error::Stopped)?;
    let mut put = |b: &Buf| -> Result<(), Error<E>> {
        let n = b.data().len() as u64;
        write(out, b.data(), &mut direct_out)?;
        if direct_out {
            wb.skip(n);
        } else {
            wb.wrote(out, n);
        }
        on(n).map_err(Error::Stopped)
    };
    if left < SMALL {
        let mut b = Buf::new(1 << 20);
        loop {
            read(input, &mut b, &mut direct_in)?;
            if b.len == 0 {
                return Ok(());
            }
            put(&b)?;
        }
    }
    std::thread::scope(|s| {
        let (full, next) = sync_channel::<io::Result<Buf>>(AHEAD);
        let (back, free) = sync_channel::<Buf>(AHEAD);
        for _ in 0..AHEAD {
            back.send(Buf::new(CHUNK)).ok();
        }
        // It ends at the end of the file, on an error, or when the writer is gone.
        s.spawn(move || {
            while let Ok(mut b) = free.recv() {
                let r = read(input, &mut b, &mut direct_in);
                let last = r.is_err() || b.len == 0;
                if full.send(r.map(|_| b)).is_err() || last {
                    return;
                }
            }
        });
        // Moved in here, so that leaving drops them and the reader stops.
        let (next, back) = (next, back);
        loop {
            let b = next.recv().map_err(|_| io::Error::other("the reader stopped"))??;
            if b.len == 0 {
                return Ok(());
            }
            put(&b)?;
            back.send(b).ok();
        }
    })
}

/// Keeps a cached copy at most two windows ahead of the destination disk. Without it the
/// kernel takes gigabytes into its cache at the source's speed, the bar reaches 100%, and the
/// final sync then sits there while a slower disk (an HDD array, say) catches up.
/// Pushing each window to disk as it fills and waiting for the one before it makes the
/// progress, speed and ETA the disk's own, and the closing sync near instant.
struct Writeback {
    /// Bytes before this offset are on disk (or were already, when resuming).
    synced: u64,
    /// Writeback of `synced..queued` has been started.
    queued: u64,
    pos: u64,
}

impl Writeback {
    const WINDOW: u64 = 32 << 20;

    fn new(start: u64) -> Self {
        Writeback { synced: start, queued: start, pos: start }
    }

    /// Written past the cache: nothing to push.
    fn skip(&mut self, n: u64) {
        *self = Self::new(self.pos + n);
    }

    fn wrote(&mut self, f: &File, n: u64) {
        self.pos += n;
        if self.pos - self.queued < Self::WINDOW {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            let fd = f.as_raw_fd();
            // Errors are left to the caller's sync, which reports them.
            unsafe {
                libc::sync_file_range(fd, self.queued as i64, (self.pos - self.queued) as i64, libc::SYNC_FILE_RANGE_WRITE);
                if self.queued > self.synced {
                    let all = libc::SYNC_FILE_RANGE_WAIT_BEFORE | libc::SYNC_FILE_RANGE_WRITE | libc::SYNC_FILE_RANGE_WAIT_AFTER;
                    libc::sync_file_range(fd, self.synced as i64, (self.queued - self.synced) as i64, all);
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        let _ = f;
        self.synced = self.queued;
        self.queued = self.pos;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn bytes(n: usize) -> Vec<u8> {
        let mut x = 0x9e37_79b9u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    /// SM_COPY_DIR: a folder on a real disk, where direct I/O works.
    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::var_os("SM_COPY_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir).join(format!(".sm-copy-test-{name}-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn copies_every_length() {
        let d = dir("len");
        let mb = 1 << 20;
        for direct in [false, true] {
            for n in [0, 1, 4096, 5000, mb, 8 * mb - 1, 8 * mb, 8 * mb + 1, 12 * mb, 33 * mb + 4097] {
                let data = bytes(n);
                fs::write(d.join("a"), &data).unwrap();
                // Fresh, and resumed at a block, between blocks, and at the end.
                for start in [0, 4096, 4097, n] {
                    let start = start.min(n);
                    fs::write(d.join("b"), &data[..start]).unwrap();
                    let (i, o) = (File::open(d.join("a")).unwrap(), fs::OpenOptions::new().write(true).open(d.join("b")).unwrap());
                    let mut sum = 0;
                    let r = copy_with(&i, &o, start as u64, direct, direct, |k| {
                        sum += k;
                        Ok::<_, ()>(())
                    });
                    assert!(r.is_ok());
                    assert_eq!(sum as usize, n - start);
                    assert!(fs::read(d.join("b")).unwrap() == data, "{n} bytes from {start}, direct {direct}");
                }
            }
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn stops_and_reports_errors() {
        let d = dir("stop");
        fs::write(d.join("a"), bytes(40 << 20)).unwrap();
        let (i, o) = (File::open(d.join("a")).unwrap(), File::create(d.join("b")).unwrap());
        let mut sum = 0;
        let r = copy(&i, &o, 0, |k| {
            sum += k;
            if sum > 6 << 20 { Err("stop") } else { Ok(()) }
        });
        assert!(matches!(r, Err(Error::Stopped("stop"))));
        assert!(sum < 40 << 20 && o.metadata().unwrap().len() == sum);
        // Not open for reading, not open for writing.
        assert!(matches!(copy(&o, &o, 0, |_| Ok::<_, ()>(())), Err(Error::Io(_))));
        assert!(matches!(copy(&i, &i, 0, |_| Ok::<_, ()>(())), Err(Error::Io(_))));
        fs::remove_dir_all(d).unwrap();
    }

    /// SM_COPY_FROM=file SM_COPY_DIR=folder: the speed of a real copy, synced.
    #[test]
    #[ignore]
    fn speed() {
        let from = File::open(std::env::var_os("SM_COPY_FROM").unwrap()).unwrap();
        let d = dir("speed");
        let to = File::create(d.join("b")).unwrap();
        let (t, mut sum) = (std::time::Instant::now(), 0);
        println!("solid: from {} to {}", solid(&from), solid(&to));
        let r = copy(&from, &to, 0, |k| {
            sum += k;
            if sum >= 3 << 30 { Err(()) } else { Ok(()) }
        });
        let ok = !matches!(r, Err(Error::Io(_)));
        to.sync_data().unwrap();
        println!("{:.0} MB/s", sum as f64 / t.elapsed().as_secs_f64() / 1e6);
        fs::remove_dir_all(d).unwrap();
        assert!(ok);
    }
}
