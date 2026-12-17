# Server Manager

A web interface for an Ubuntu 26.04 server or NAS. It shows the whole machine at a glance and manages software RAID (mdadm), disks and SMART, volumes and shares (SMB/NFS), users, systemd services, processes, apt updates, Docker and Podman containers, Incus VMs, files, a web terminal, login attacks with fail2ban, and WireGuard VPN tunnels. It is meant for your LAN or VPN, not the open internet.

The sidebar can be tailored per server: an admin can hide pages that server doesn't need (they stay reachable by their address) and reorder the rest with the pencil button at the bottom of the sidebar. The layout is kept on the server, so everyone signing in to it sees the same menu.

## Install

On the Ubuntu server (x86_64 or arm64):

```bash
curl -fsSL https://raw.githubusercontent.com/geopsllc/server-manager/main/tools/get.sh | sudo bash
```

Then open `https://<server-ip>:9443` and sign in with a sudoer account. To update, run the same command again, or click the pill that appears in the Overview header when a newer release is out (an install from a release checks GitHub at most every 10 minutes while the Overview is open; a source build doesn't). Options go after `sudo bash -s --`:

| Option | What |
|---|---|
| `--version v0.1.0` | a specific release instead of the latest |
| `--tls /etc/ssl/site.pem [--tls-key /etc/ssl/key.pem]` | your own certificate instead of a self-signed one (see [Using your own certificate](#using-your-own-certificate)) |
| `--uninstall [--purge]` | remove it; `--purge` also removes `/etc/server-manager`, its state and its service user and groups |

The script downloads the release for your CPU from GitHub, checks its SHA-256, and installs it the same way a source build does (below). Release archives also carry a build provenance attestation: `gh attestation verify server-manager-linux-x86_64.tar.gz --repo geopsllc/server-manager`.

By default it listens on port 9443 on every address, IPv4 and IPv6 (`SM_LISTEN=[::]:9443`). To keep it off other interfaces, list your LAN or VPN addresses in `/etc/server-manager/web.env`, comma separated (`SM_LISTEN=192.168.1.10:9443,[2001:db8::10]:9443`), then `sudo systemctl restart server-manager-web`.

## How it's built

```
Browser ──HTTPS/WSS──▶ server-manager-web    (user "server-manager", heavily sandboxed)
                         │  UI (embedded), JSON API, live metrics over WebSocket
                         ▼  /run/server-manager/agent.sock   (root + server-manager group only)
                       server-manager-agent  (root)
                            typed RPC from crates/proto: no "run a command" request exists
                            ├─ PAM login, sessions, sudo-mode re-auth
                            ├─ systemd over D-Bus, journalctl with fixed arguments (low priority, read in the background)
                            ├─ /proc/mdstat + sysfs (RAID)
                            └─ smartctl --json (disk health, self-tests)
```

| Path | What |
|---|---|
| `crates/proto` | The complete RPC surface between web and agent, plus input validation |
| `crates/agent` | Root daemon: `auth` + `pam` (own libpam binding), `sessions`, `systemd`, `journal`, `mdstat`, `disks` (SMART), `mock` |
| `crates/web` | axum server: `api` (routes, cookies, CSRF), `metrics` (CPU, memory, network, filesystems, temperatures; 1 h history), `static_files` (embedded UI) |
| `ui` | Svelte 5 + TypeScript, dark grey with `#73BFFF` accents |
| `packaging` | systemd units, PAM service, default `web.env` |
| `packaging` | also `install-root.sh`, the root half of every install (shared by `install.sh` and `get.sh`) |
| `tools` | `get.sh` (install from a release), `dev.sh` (local mock), `install.sh` (build and install on the server), `deploy.sh` (from your Mac) |
| `.github/workflows` | CI (tests, type checks) and releases (tag `vX.Y.Z` → Linux x86_64 + aarch64 archives) |

### Login and privileges

- You sign in with your normal Linux account. The agent checks the password with PAM (`/etc/pam.d/server-manager` → `common-auth` + `common-account`), so expired or locked accounts are refused too.
- Members of `sudo` or `server-manager-admin` get full access; members of `server-manager-viewer` get a read-only view. Everyone else, and root, is refused.
- The agent owns the session table. The web process only forwards an opaque token, so if the web process is compromised it still can't do anything without a real login.
- Disruptive actions (stopping or restarting services, containers and VMs; enabling or disabling services; starting systemd's own units and targets such as `reboot.target`; RAID member changes and repair; disk timeout fixes; terminals; anything that creates users, shares, containers or VMs) ask for the password again unless you entered it in the last 5 minutes.
- The file manager runs as root, so it follows the same rule: browsing and changing plain data (homes, `/mnt`, `/media`, `/srv`, other top-level data folders) needs only an admin session, but writing to the top level, system folders or any dot-file (`~/.ssh`, `~/.bashrc`…), and reading secrets (`/etc/shadow`, `/root`, `/etc/ssh`, `~/.ssh`, TLS keys…, or zipping and copying folders that hold them), asks for the password. A stolen session cookie alone can't turn into root.
- Writes the agent makes in a user's home (rootless Podman's Quadlet files) run as that user, and file-manager writes never follow a symlink at the target, so files a user controls can't steer a root write.
- Failed logins within 5 minutes lock out: 5 for one account from one address, 10 from one address for any accounts, or 30 for one account from anywhere (high enough that others can't lock you out with a few wrong guesses). Every attempt counts as it starts, so parallel guesses can't slip past, and at most 4 password checks run at once. Sessions expire after 30 minutes idle or 12 hours total.
- The cookie is `HttpOnly; SameSite=Strict; Secure`. State-changing requests must carry `X-SM-Request: 1` from the same origin, and WebSockets check `Origin`.

### Disk health (SMART)

The agent reads every physical disk with `smartctl --json --all --nocheck=standby` every 15 minutes, or when you click **Refresh now**, at most every 30 s. A sleeping disk is never woken; its last reading is kept and marked *asleep*. The verdict doesn't rely only on the drive's own PASSED/FAILED, which often flips late:

| Signal | Level |
|---|---|
| Overall SMART check failed, attribute below threshold, last self-test failed | failing |
| Pending or uncorrectable sectors | failing |
| Reallocated sectors | warning; failing if ≥ 100 or still rising |
| Rising interface CRC errors (cable/backplane) | warning |
| NVMe critical warning, spare at or below threshold | failing |
| NVMe endurance used ≥ 80% (≥ 100% failing), media errors | warning |
| Temperature: HDD ≥ 48 °C / ≥ 55 °C, SSD ≥ 65 °C / ≥ 75 °C | warning / failing |

Key counters are stored hourly for 90 days in `/var/lib/server-manager/smart-history.json`. That's what drives the trend charts and messages like "+16 in the last 30 days". Admins can start short and long self-tests, or abort them, after confirming their password.

## Development (on the Mac)

```bash
./tools/dev.sh
```

Then open http://127.0.0.1:9443. The mock agent serves sample RAID, services and journal data, with real metrics from your Mac. Any username with any non-empty password logs in; the username `viewer` gets the read-only role. For hot-reloading UI work, also run `npm run dev` in `ui/` and use http://localhost:5173.

```bash
cargo test
```

```bash
cd ui && npm run check
```

## Building from source

For development, or for a server you change often. From your Mac (or any machine with SSH access):

```bash
tools/deploy.sh nas --deps
```

`nas` is any SSH host, either from `~/.ssh/config` or as `user@host`. This copies the source to `~/server-manager-src` on the server, installs the build tools (build-essential, libpam0g-dev, and Rust through rustup; a pinned Node.js LTS for building the UI is downloaded into `~/.local/share/server-manager/node`), builds, and installs:

- binaries in `/usr/lib/server-manager/`
- the `server-manager-agent` and `server-manager-web` systemd units, enabled and started
- the `server-manager` system user, plus the `server-manager-admin` and `server-manager-viewer` groups
- a self-signed certificate in `/etc/server-manager/tls/`, unless you pass your own (below)
- `/etc/server-manager/web.env` for the listen addresses; default `[::]:9443` (IPv4 and IPv6), set it to your LAN or VPN addresses. An untouched old default (`0.0.0.0:9443`, IPv4 only) is switched to `[::]:9443` on update

Then open `https://<server-ip>:9443` and sign in with your sudoer account.

### Using your own certificate

```bash
tools/deploy.sh nas --tls /etc/ssl/ssl.pem
```

The path is on the server. It can be a combined file (certificate chain, leaf first, plus the private key) or a certificate with `--tls-key /path/to/key.pem`. The install checks that the key matches the certificate, then links `/etc/server-manager/tls/cert.pem` and `key.pem` to your files. The choice is remembered, so plain `tools/deploy.sh nas` keeps using it.

- **Permissions:** your files can stay root-only. systemd reads them as root and gives the web service a private copy (`LoadCredential=`).
- **Renewals:** `server-manager-web-tls.path` watches the files and restarts the web service when they change. Logins survive the restart.
- **Back to self-signed:** `--tls self-signed`. The generated pair is kept as `self-signed-*.pem`.

Open the UI using a hostname the certificate covers, or the browser will still warn.

## Updating after changes

```bash
tools/deploy.sh nas
```

That one command handles every update:

1. rsync sends only the changed files, including uncommitted edits.
2. The server rebuilds incrementally. It keeps its own `target/` and `node_modules`, and runs `npm ci` again only when `package-lock.json` changes.
3. Binaries are swapped atomically. Only services whose binary or unit file actually changed are restarted.
4. UI-only and web-server changes restart just `server-manager-web`. Logins survive, because sessions live in the agent. Agent changes restart the agent, which signs everyone out.

If you'd rather build from git on the server itself: `git pull && ./tools/install.sh`.

## Releasing

Bump `version` in `Cargo.toml`, commit, then tag and push:

```bash
git tag v0.1.0 && git push origin main v0.1.0
```

The Release workflow checks the tag matches `Cargo.toml`, runs the tests, builds the UI and both Linux binaries on native x86_64 and arm64 runners, and publishes `server-manager-linux-{x86_64,aarch64}.tar.gz` with checksums, which `get.sh` installs.

## Security

Please report vulnerabilities privately through GitHub's **Security → Report a vulnerability** on this repository rather than in a public issue.

## Roadmap

1. **Foundation:** auth, overview dashboard, services and journal, read-only RAID, network status *(scaffolded)*
2. **Storage:** disk health and SMART self-tests *(done)*; RAID scrub, fail/remove/re-add/add/replace and drop-out diagnostics *(done)*; SMB and NFS shares, edited in place in `smb.conf` and `/etc/exports` with backup/history, `testparm` validation, reload, and automatic rollback *(done)*; RAID create (from blank disks, each given one GPT Linux RAID partition, or from existing empty partitions used as is), grow onto spares or to full member size, stop leftover arrays, wipe disks (typed confirmation); filesystems: create ext4/xfs, mount/unmount through an in-place `/etc/fstab` edit (validated with `findmnt --verify`, backed up, rolled back on failure), mount options, expand *(done)*
3. **Software:** Docker (install from the UI, containers, logs, in-place updates with rollback, images, volumes, Watchtower setup and management), exec terminals; Podman page for the system Podman and every user's rootless one (through Podman's Docker-compatible API, whose socket unit the agent starts when needed): containers, details, logs, start/stop/restart/remove, shells, images; New container (form or pasted podman run) writes a Quadlet file (/etc/containers/systemd or ~/.config/containers/systemd) and starts its service, so it starts at boot; Update pulls the image and restarts a Quadlet service (other containers are recreated with the same settings); Podman's own auto-update: a per-container switch (AutoUpdate=registry in the Quadlet) and each Podman's daily podman-auto-update.timer, plus Check now; the Overview's Containers tile lists Docker and Podman together; apt updates (pick packages or install all, autoremove, reboot-required, history; jobs run in their own systemd unit so a restart never interrupts dpkg)
4. **System:** users and groups: create users (file-sharing-only or shell login) with an optional Samba account, edit groups, set login/Samba passwords, disable (lock + expire), delete (home removed only under /home), groups and members; checks you can't remove your own admin access *(done)*. Networking stays read-only; netplan and ufw are managed by hand.
5. **VMs:** Incus (installed from the UI from Zabbly's repository, current release with QEMU, pinned above Ubuntu's own incus and Ubuntu Pro's ESM build; storage pool in a folder you pick). No NAT and no bridge: VMs join the LAN through macvlan on a wired adapter (own MAC addresses, DHCP from the LAN; the server itself can't reach them), and the host's network setup is never touched. New VMs from cloud images on images.linuxcontainers.org (Ubuntu, Debian, Fedora, Alma, Rocky, Arch…) with a cloud-init login (password and/or SSH keys), CPU/memory/disk, autostart, and addresses set on first boot (IPv4 DHCP or manual; IPv6 automatic, manual or off; DNS servers) through cloud-init's network config, matched to a MAC the agent picks; start/stop/restart/force stop, resize, snapshots (take/restore/delete), delete; root shell (guest agent) and serial console in xterm *(done)*. Graphical (VGA) console later.
6. **Files:** dual-pane file manager in the browser, in the spirit of GFinder but without a sidebar: two folder panes, each with its own navigation bar (back/forward/up, breadcrumbs you can click or type a path into, a places menu with favorites, home, drives with free space and shares), the active one framed in light blue. ⌘X/⌘C/⌘V, drag to move (⌥ to copy), Return to rename, Space for Quick Look (images, video, audio, text), ⌘I for Get Info (folder sizes, owner, group, permissions, optionally recursive), right-click menu for everything. Copies and moves run in the agent as background jobs with progress cards (pause/resume/stop, 10 s average speed and time left, progress on the destination row), a name-conflict dialog (Keep Both / Replace / Skip / Merge, apply to all) and identical files skipped; jobs survive closing the browser and resume after an agent restart from `.smpart` files. Uploads (files or whole folders, dropped or picked) resume where they broke off; single-file downloads resume; folders or several items download as one zip (streamed, so it starts at once and works in every browser). There is no trash: Delete is permanent and asks for your password. New files and copies take the owner and group of the folder they land in; system folders and mount points can't be deleted or moved *(done)*
7. **Processes:** live process manager, one line per program: everything in the same service, container (Docker or Podman, named from Docker or from conmon), Incus VM or login session, taken from the process's cgroup; nothing is lumped under an account: a user's own services (`systemctl --user`, e.g. a node run by a lingering user), rootless containers and scopes (tmux, systemd-run) are lines of their own, and only `systemd --user` itself is the account's "user manager" line (a user manager started by a system service is listed under that service, so UniFi OS's uosserver.service, its rootless Podman stack and the container are one line), so a service's helpers, daemons that detached themselves and a whole container with its own systemd inside (UniFi OS under Podman) add up in one place; processes that belong to none of those group by process tree, and kernel threads are one line. Each line shows the main process's PID, user, process count, combined CPU, real memory use (PSS from smaps_rollup, so shared pages count once), disk I/O, start time and kind. Numbers refresh every 2 s; rows change places at most every 10 s (never while the pointer is over them). The drawer lists every process in the group plus the main process's details (command line, program, working dir, cgroup, open files, TCP/UDP sockets). End all / Kill all / Pause / Resume act on the whole group: the agent freezes the program's cgroups (cgroup.freeze) so nothing respawns or slips out, signals every process in them and thaws them; Kill uses cgroup.kill. HUP and renice go to the main process. The agent refuses to signal the cgroup it runs in; Overview tile with the top processes *(done)*
8. **Terminal:** a shell on the server in the browser (xterm.js), logged in as you exactly as over SSH: the agent runs `login -f <you>` on a PTY, so PAM sets up the session (logind, limits, environment, umask), you get the motd and your own login shell, `who` lists you, and `sudo` works as usual. Tabs for several sessions that keep running while you use other pages; resizing, full-screen programs, colors and clickable links; ⌘C/⌘V (Ctrl+Shift+C/V off a Mac). Opening one asks for your password like other powerful actions; closing the tab, reloading or signing out hangs the session up like a dropped SSH connection *(done)*
9. **Security:** a page that reads the logs of the usual ways in (SSH, Server Manager's own login, sudo/su, nginx and Apache access logs, ufw blocks) for the last hour, day or week: totals per source, attempts over time, the addresses knocking (attempts, user names tried, whether they ever got in), recent activity and successful logins, with a flag on any login that came within an hour of failed attempts from its address (counted per login, back to that address's previous login). Checks for risky settings (SSH passwords or root login, fail2ban missing, Server Manager on every network, ufw off) that you can ignore one by one. fail2ban: install or start it, sshd (in aggressive mode, so bots that hang up before a password try are counted too), Server Manager, recidive and nginx/Apache jails in their own file in jail.d (validated with `fail2ban-client --test`, rolled back on failure), per-jail limits, ban and unban, ban history, and a never-ban list seeded with the server's own networks (LAN and IPv6 prefixes, link-local) *(done)*
10. **WireGuard:** install wireguard-tools, create a tunnel (keys, IPv4 address with optional NAT out of the uplink, optional routed IPv6 prefix, forwarding switched on by its own PostUp/PostDown so nothing else changes), or manage tunnels already in `/etc/wireguard`. Start/stop/restart, start at boot, endpoint/port/DNS/address pools. Clients: live status (last handshake, where from, traffic), add (new keys and preshared key, the next free address in each pool with the same host number in IPv4 and IPv6, full or split tunnel) with a config and QR code, show the config again, remove. Config files are edited in place (comments and hand-made lines kept), backed up and applied with `wg syncconf` without dropping other clients; client configs are kept root-only in `/etc/wireguard/server-manager`, and hand-made ones can be imported from a folder. When the tunnel has IPv6, stored client configs without it get an IPv6 address (the one the server routes to that client, else the pool address matching the IPv4 address's last octet), on import or with one button. New keys: per client (new private and preshared keys, same addresses and settings), or for the server, which updates every stored client config, optionally giving every client new keys too; clients whose config changed are marked until their new config has been opened *(done)*

## License

MIT
