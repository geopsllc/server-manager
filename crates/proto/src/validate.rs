//! Input validation shared by both sides. The agent always re-validates; the
//! web side validates only to give nicer errors earlier.

const UNIT_SUFFIXES: &[&str] = &[
    ".service", ".socket", ".timer", ".target", ".mount", ".automount", ".path", ".swap", ".slice",
    ".scope", ".device",
];

/// Debian package names, optionally with an architecture (`libc6:i386`).
pub fn deb_package(n: &str) -> bool {
    let (name, arch) = n.split_once(':').unwrap_or((n, "amd64"));
    name.len() >= 2
        && name.len() <= 128
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "+.-".contains(c))
        && !arch.is_empty()
        && arch.len() <= 16
        && arch.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// systemd unit names: `[A-Za-z0-9:_.\\@-]`, a known suffix, max 255 chars,
/// never starting with '-' (so it can't be read as a CLI flag).
pub fn unit_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with('-')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || ":_.\\@-".contains(c))
        && UNIT_SUFFIXES.iter().any(|s| name.ends_with(s) && name.len() > s.len())
}

/// Linux usernames as accepted by Ubuntu's `adduser` defaults.
pub fn username(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase() || c == '_')
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c))
}

/// Incus instance / snapshot names: letters, digits and '-', starting with a
/// letter, not ending with '-', 63 characters at most.
pub fn vm_name(n: &str) -> bool {
    n.len() <= 63
        && n.starts_with(|c: char| c.is_ascii_alphabetic())
        && !n.ends_with('-')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Image aliases like "ubuntu/24.04/cloud" or "debian/13/cloud".
pub fn image_alias(a: &str) -> bool {
    !a.is_empty() && a.len() <= 100 && !a.starts_with(['/', '-']) && !a.contains("..") && a.chars().all(|c| c.is_ascii_alphanumeric() || "./-_".contains(c))
}

/// Group names: same rules as usernames.
pub fn group_name(name: &str) -> bool {
    username(name)
}

/// The GECOS full-name field: printable, no ':' ',' '=' or newlines (chfn's rules).
pub fn full_name(s: &str) -> bool {
    s.len() <= 64 && s.chars().all(|c| !c.is_control() && !":,=\\".contains(c))
}

/// Passwords: 1–256 characters, no newlines or NULs (chpasswd and smbpasswd read lines).
pub fn password(s: &str) -> bool {
    !s.is_empty() && s.len() <= 256 && !s.contains(['\n', '\r', '\0'])
}

/// Whole-disk kernel names we manage: sdX, nvmeXnY, vdX, xvdX (no partitions, no paths).
pub fn disk_name(name: &str) -> bool {
    let ok_chars = name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let nvme = name.strip_prefix("nvme").is_some_and(|r| {
        let mut it = r.splitn(2, 'n');
        let (a, b) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
        !a.is_empty() && !b.is_empty() && a.chars().chain(b.chars()).all(|c| c.is_ascii_digit())
    });
    let letters = |p: &str| {
        name.strip_prefix(p).is_some_and(|r| !r.is_empty() && r.len() <= 3 && r.chars().all(|c| c.is_ascii_lowercase()))
    };
    ok_chars && name.len() <= 16 && (nvme || letters("sd") || letters("vd") || letters("xvd"))
}

/// A whole disk or one of its partitions: sda, sda1, nvme0n1, nvme0n1p2.
pub fn block_name(name: &str) -> bool {
    disk_name(name) || parent_disk(name).is_some()
}

/// "sda1" → "sda", "nvme0n1p2" → "nvme0n1"; None for anything that isn't a partition of a disk_name.
pub fn parent_disk(part: &str) -> Option<&str> {
    let digits = part.len() - part.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || digits > 3 {
        return None;
    }
    let base = &part[..part.len() - digits];
    let base = if base.ends_with('p') && base[..base.len() - 1].ends_with(|c: char| c.is_ascii_digit()) {
        &base[..base.len() - 1]
    } else if base.ends_with(|c: char| c.is_ascii_digit()) {
        return None; // nvme0n1 itself is a disk, nvme0n12 isn't a partition name
    } else {
        base
    };
    disk_name(base).then_some(base)
}

/// Partition `n` of `disk`: sdb + 1 → sdb1, nvme0n1 + 1 → nvme0n1p1.
pub fn partition_of(disk: &str, n: &str) -> String {
    if disk.ends_with(|c: char| c.is_ascii_digit()) { format!("{disk}p{n}") } else { format!("{disk}{n}") }
}

/// Drive serials as written into udev rules: no quotes, spaces or globs.
pub fn serial(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Absolute path usable in smb.conf and /etc/exports: no control characters,
/// quotes or backslashes, no `..` components.
pub fn share_path(p: &str) -> bool {
    p.starts_with('/')
        && p.len() <= 1024
        && !p.chars().any(|c| c.is_control() || c == '"' || c == '\\')
        && !p.split('/').any(|c| c == "..")
}

/// SMB share names: letters, digits, space and `_.$-`; not a reserved section.
pub fn smb_share_name(n: &str) -> bool {
    let t = n.trim();
    !t.is_empty()
        && t == n
        && n.len() <= 80
        && n.chars().all(|c| c.is_ascii_alphanumeric() || " _.$-".contains(c))
        && !["global", "homes", "printers", "print$"].contains(&n.to_ascii_lowercase().as_str())
}

/// A value on one smb.conf line.
pub fn smb_value(v: &str) -> bool {
    v.len() <= 2048 && !v.chars().any(|c| c.is_control()) && !v.trim_end().ends_with('\\')
}

/// An smb.conf parameter name.
pub fn smb_key(k: &str) -> bool {
    !k.trim().is_empty() && k.len() <= 64 && k.chars().all(|c| c.is_ascii_alphanumeric() || " _:-".contains(c))
}

/// NFS client spec: host, IP/CIDR, wildcard, @netgroup, or `*`.
pub fn nfs_host(h: &str) -> bool {
    !h.is_empty() && h.len() <= 255 && h.chars().all(|c| c.is_ascii_alphanumeric() || ".*?:/-_@[]".contains(c))
}

/// NFS option list: `rw,sync,anonuid=1000,sec=sys:krb5`.
pub fn nfs_options(o: &str) -> bool {
    o.len() <= 512 && o.chars().all(|c| c.is_ascii_alphanumeric() || "_=,:/.-".contains(c))
}

/// An array or filesystem label: 1–16 of letters, digits, `_` and `-`.
pub fn label(n: &str) -> bool {
    !n.is_empty() && n.len() <= 16 && n.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
}

/// Where data volumes may be mounted: an absolute path outside the system tree.
pub fn data_mountpoint(p: &str) -> bool {
    const SYSTEM: &[&str] = &["/bin", "/boot", "/dev", "/etc", "/lib", "/lib32", "/lib64", "/proc", "/root", "/run", "/sbin", "/snap", "/sys", "/tmp", "/usr", "/var"];
    share_path(p)
        && p != "/"
        && !p.ends_with('/')
        && !p.contains("//")
        && !SYSTEM.iter().any(|s| p == *s || p.starts_with(&format!("{s}/")))
}

/// md array kernel names: md0 … md9999.
/// Docker container name or (short/full) ID.
/// Container engine id: "" (Docker), "podman" or "podman:<user>".
pub fn engine_id(n: &str) -> bool {
    n.is_empty() || n == "podman" || n.strip_prefix("podman:").is_some_and(|u| !u.is_empty() && u.len() <= 32 && u.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) && !u.starts_with('-'))
}

pub fn container_ref(n: &str) -> bool {
    !n.is_empty() && n.len() <= 128 && n.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && n.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// Docker image ID: "sha256:<hex>" or hex.
pub fn image_id(n: &str) -> bool {
    let h = n.strip_prefix("sha256:").unwrap_or(n);
    (12..=64).contains(&h.len()) && h.chars().all(|c| c.is_ascii_hexdigit())
}

/// Image reference to pull: [registry[:port]/]repo[:tag], lowercase path.
pub fn image_ref(r: &str) -> bool {
    !r.is_empty() && r.len() <= 255 && !r.starts_with(['-', '/', ':']) && r.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-/:".contains(c) || c.is_ascii_uppercase() && r.rfind(':').is_some_and(|i| r[i..].contains(c)))
}

/// Docker volume name.
pub fn docker_volume(n: &str) -> bool {
    container_ref(n)
}

/// Watchtower 6-field cron: seconds minutes hours day month weekday.
pub fn cron6(s: &str) -> bool {
    let f: Vec<&str> = s.split_whitespace().collect();
    f.len() == 6 && f.iter().all(|x| x.len() <= 32 && x.chars().all(|c| c.is_ascii_alphanumeric() || "*/,-?".contains(c)))
}

/// A fail2ban jail name.
pub fn jail_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 64 && !n.starts_with('-') && n.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
}

/// A WireGuard interface name as wg-quick accepts it (also the config file's name).
pub fn wg_iface(n: &str) -> bool {
    (1..=15).contains(&n.len()) && n.chars().all(|c| c.is_ascii_alphanumeric() || "_=+.-".contains(c)) && !n.starts_with(['-', '.'])
}

/// A WireGuard key: 32 bytes in base64 (44 characters ending in '=').
pub fn wg_key(k: &str) -> bool {
    k.len() == 44 && k.ends_with('=') && k[..43].chars().all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
}

/// A client's display name: kept on one comment line and in a file name.
pub fn wg_peer_name(n: &str) -> bool {
    let n = n.trim();
    !n.is_empty() && n.len() <= 40 && n.chars().all(|c| c.is_ascii_alphanumeric() || " _.-'".contains(c)) && !n.starts_with(['.', '-'])
}

/// A host clients connect to: a DNS name or an IP address (no port).
pub fn endpoint_host(h: &str) -> bool {
    if ip(h) {
        return true;
    }
    !h.is_empty() && h.len() <= 253 && h.split('.').all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
}

/// One IPv4/IPv6 address.
pub fn ip(s: &str) -> bool {
    s.len() <= 64 && s.parse::<std::net::IpAddr>().is_ok()
}

/// An address or network ("192.168.1.0/24", "fd00::/8").
pub fn ip_or_cidr(s: &str) -> bool {
    match s.split_once('/') {
        None => ip(s),
        Some((a, n)) => match a.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(_)) => n.parse::<u8>().is_ok_and(|n| n <= 32),
            Ok(std::net::IpAddr::V6(_)) => n.parse::<u8>().is_ok_and(|n| n <= 128),
            Err(_) => false,
        },
    }
}

pub fn md_name(name: &str) -> bool {
    name.strip_prefix("md").is_some_and(|n| !n.is_empty() && n.len() <= 4 && n.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn wireguard_inputs() {
        assert!(wg_iface("wg0") && wg_iface("wg-home") && !wg_iface("") && !wg_iface("averyveryverylong0") && !wg_iface("wg0;rm") && !wg_iface("../x"));
        assert!(wg_key("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=") && !wg_key("short=") && !wg_key("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBm\n="));
        assert!(wg_peer_name("Georgi's phone") && wg_peer_name("laptop-2") && !wg_peer_name("") && !wg_peer_name("a\nb") && !wg_peer_name("x/y"));
        assert!(endpoint_host("vpn.example.com") && endpoint_host("203.0.113.5") && endpoint_host("2001:db8::1") && !endpoint_host("a b") && !endpoint_host("x:51820"));
    }

    #[test]
    fn security_inputs() {
        use super::*;
        assert!(jail_name("sshd") && jail_name("server-manager") && !jail_name("a b") && !jail_name("-x") && !jail_name(""));
        assert!(ip("1.2.3.4") && ip("2001:db8::1") && !ip("1.2.3") && !ip("1.2.3.4; rm"));
        assert!(ip_or_cidr("10.0.0.0/8") && ip_or_cidr("fd00::/8") && ip_or_cidr("::1") && !ip_or_cidr("10.0.0.0/33") && !ip_or_cidr("host.lan"));
    }

    #[test]
    fn md_names() {
        assert!(super::md_name("md0") && super::md_name("md127"));
        assert!(!super::md_name("md") && !super::md_name("md0p1") && !super::md_name("../md0") && !super::md_name("sda"));
    }

    use super::*;

    #[test]
    fn package_names() {
        assert!(deb_package("libc6") && deb_package("libc6:i386") && deb_package("g++-14") && deb_package("libstdc++6") && deb_package("linux-image-7.0.0-15-generic"));
        assert!(!deb_package("-y") && !deb_package("a") && !deb_package("Bash") && !deb_package("x;rm") && !deb_package("libc6:") && !deb_package("a b"));
    }

    #[test]
    fn mount_inputs() {
        assert!(data_mountpoint("/tank") && data_mountpoint("/mnt/media") && data_mountpoint("/srv/nas"));
        assert!(!data_mountpoint("/") && !data_mountpoint("/usr/x") && !data_mountpoint("/boot") && !data_mountpoint("/tank/") && !data_mountpoint("tank"));
        assert!(label("tank") && label("fast_1") && !label("") && !label("a b") && !label("seventeen-chars-x"));
    }

    #[test]
    fn share_inputs() {
        assert!(share_path("/srv/media files") && !share_path("srv") && !share_path("/a/../etc") && !share_path("/a\nb") && !share_path("/a\"b"));
        assert!(smb_share_name("Media") && smb_share_name("backup$") && !smb_share_name("global") && !smb_share_name("a]b") && !smb_share_name(" x"));
        assert!(smb_value("@staff, alice") && !smb_value("a\nb") && !smb_value("x \\"));
        assert!(nfs_host("10.0.0.0/24") && nfs_host("*") && nfs_host("@trusted") && !nfs_host("a b") && !nfs_host("a(rw)"));
        assert!(nfs_options("rw,sync,no_subtree_check,anonuid=1000") && !nfs_options("rw) *(rw"));
    }

    #[test]
    fn partitions() {
        assert_eq!(parent_disk("sda1"), Some("sda"));
        assert_eq!(parent_disk("sdab12"), Some("sdab"));
        assert_eq!(parent_disk("nvme0n1p2"), Some("nvme0n1"));
        assert_eq!(parent_disk("nvme0n1"), None);
        assert_eq!(parent_disk("sda"), None);
        assert_eq!(parent_disk("md0p1"), None);
        assert!(block_name("sda") && block_name("sdb1") && block_name("nvme1n1p1"));
        assert!(!block_name("../sda") && !block_name("sda1;x") && !block_name("loop0"));
        assert_eq!(partition_of("sdf", "1"), "sdf1");
        assert_eq!(partition_of("nvme2n1", "1"), "nvme2n1p1");
        assert!(serial("WD-CA1B2C3D") && !serial("a\"b") && !serial("x*"));
    }

    #[test]
    fn units() {
        assert!(unit_name("ssh.service"));
        assert!(unit_name("getty@tty1.service"));
        assert!(unit_name("dev-md0.device"));
        assert!(!unit_name("-H.service"));
        assert!(!unit_name(".service"));
        assert!(!unit_name("ssh"));
        assert!(!unit_name("a b.service"));
        assert!(!unit_name("x;rm.service"));
    }

    #[test]
    fn disks() {
        for ok in ["sda", "sdab", "nvme0n1", "nvme10n2", "vdb", "xvda"] {
            assert!(disk_name(ok), "{ok}");
        }
        for bad in ["sda1", "nvme0n1p1", "nvme0", "../sda", "md0", "sd", "loop0", "-sda", "dm-0"] {
            assert!(!disk_name(bad), "{bad}");
        }
    }

    #[test]
    fn usernames() {
        assert!(username("georgi"));
        assert!(username("_apt"));
        assert!(!username("Root"));
        assert!(!username("-x"));
        assert!(!username(""));
    }
}
