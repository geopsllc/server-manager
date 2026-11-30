//! Minimal /etc/passwd and /etc/group lookups (no NSS; this is a local NAS).

pub struct User {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
}

pub fn lookup_user(name: &str) -> Option<User> {
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let f: Vec<&str> = line.split(':').collect();
        if f.len() < 4 || f[0] != name {
            return None;
        }
        Some(User { name: f[0].to_string(), uid: f[2].parse().ok()?, gid: f[3].parse().ok()? })
    })
}

/// Name for a uid (or the number when unknown).
pub fn user_name(uid: u32) -> String {
    name_by_id("/etc/passwd", uid)
}

/// Name for a gid (or the number when unknown).
pub fn group_name(gid: u32) -> String {
    name_by_id("/etc/group", gid)
}

fn name_by_id(file: &str, id: u32) -> String {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|t| t.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() > 2 && f[2].parse::<u32>().ok() == Some(id)).then(|| f[0].to_string())
        }))
        .unwrap_or_else(|| id.to_string())
}

/// Names of all groups the user belongs to (primary + supplementary).
pub fn groups_of(user: &User) -> Vec<String> {
    let Ok(group) = std::fs::read_to_string("/etc/group") else { return vec![] };
    group_names(&group, &user.name, user.gid)
}

fn group_names(group_file: &str, user: &str, primary_gid: u32) -> Vec<String> {
    group_file
        .lines()
        .filter_map(|line| {
            let f: Vec<&str> = line.split(':').collect();
            if f.len() < 4 {
                return None;
            }
            let primary = f[2].parse::<u32>().ok() == Some(primary_gid);
            let member = f[3].split(',').any(|m| m == user);
            (primary || member).then(|| f[0].to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn groups() {
        let g = "root:x:0:\nsudo:x:27:alice,bob\nalice:x:1000:\ndocker:x:999:bob\n";
        assert_eq!(super::group_names(g, "alice", 1000), vec!["sudo", "alice"]);
        assert_eq!(super::group_names(g, "bob", 1001), vec!["sudo", "docker"]);
    }
}
