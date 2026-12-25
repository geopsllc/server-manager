//! The complete RPC surface between `server-manager-web` (unprivileged) and
//! `server-manager-agent` (root). Every privileged capability the system has
//! is a variant of [`Request`]; there is deliberately no "run command" request.
//!
//! Wire format: 4-byte big-endian length prefix + JSON body, one request and one
//! response per frame, over a Unix socket.

use serde::{Deserialize, Serialize};

pub mod framing;
pub mod validate;

pub const DEFAULT_AGENT_SOCKET: &str = "/run/server-manager/agent.sock";
/// Max frame size; keeps a misbehaving peer from making us allocate unbounded memory.
pub const MAX_FRAME: usize = 8 * 1024 * 1024;

/// Opaque session token issued by the agent on successful PAM login.
/// The web process only forwards it; the agent owns the session table, so a
/// compromised web process still cannot act without a real user's login.
pub type SessionToken = String;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    /// PAM-authenticate a Linux user and open a session.
    Login { username: String, password: String, remote_addr: Option<String> },
    /// Re-confirm the password ("sudo mode") before destructive actions.
    Reauth { session: SessionToken, password: String },
    /// Check a session and refresh its idle timer.
    Session { session: SessionToken },
    Logout { session: SessionToken },

    // --- systemd ---
    ListUnits { session: SessionToken },
    UnitAction { session: SessionToken, unit: String, action: UnitAction },
    /// `systemctl reset-failed` for every unit.
    ResetAllFailed { session: SessionToken },
    Journal { session: SessionToken, unit: Option<String>, lines: u32 },

    // --- storage ---
    RaidStatus { session: SessionToken },
    /// Physical disks with cached SMART data. `refresh` re-reads SMART now
    /// (still without waking disks in standby).
    Disks { session: SessionToken, refresh: bool },
    /// Stored SMART counter history for one disk.
    DiskHistory { session: SessionToken, disk: String },
    /// Start or abort a SMART self-test.
    SmartTest { session: SessionToken, disk: String, kind: SmartTestKind },
    RaidAction { session: SessionToken, array: String, action: RaidAction },
    /// Fail / remove / re-add / add / replace one member device.
    /// `with` is the new device for `Replace`.
    RaidMember { session: SessionToken, array: String, device: String, member_op: MemberOp, with: Option<String> },
    /// Devices that could be added to `array` (and why others can't).
    RaidCandidates { session: SessionToken, array: String },
    /// Why array disks drop out: md failures and link resets in the kernel log,
    /// error recovery control (ERC) and kernel command timeouts.
    RaidStability { session: SessionToken },
    /// Make a disk's error handling md-friendly: enable ERC at 7 s, or (if the drive
    /// has none) raise the kernel timeout to 180 s. Applied now and via a udev rule.
    FixTimeouts { session: SessionToken, disk: String },

    // --- shares (smb.conf and /etc/exports, edited in place) ---
    Shares { session: SessionToken },
    /// Create (`original` None) or update/rename an SMB share. `etag` is the
    /// smb.conf version the edit was based on; a changed file is refused.
    SaveSmbShare { session: SessionToken, etag: String, original: Option<String>, share: SmbShare },
    DeleteSmbShare { session: SessionToken, etag: String, name: String },
    SaveNfsExport { session: SessionToken, etag: String, original: Option<String>, export: NfsExport },
    DeleteNfsExport { session: SessionToken, etag: String, path: String },
    /// Earlier versions of a share config file, newest first.
    ShareBackups { session: SessionToken, file: ShareFile },
    RestoreShareBackup { session: SessionToken, file: ShareFile, id: String },
    /// Subdirectories of `path`, for picking a share's folder.
    ListDirs { session: SessionToken, path: String },

    // --- arrays and volumes ---
    /// New array from blank whole disks (each gets one GPT "Linux RAID" partition).
    CreateRaid { session: SessionToken, level: String, disks: Vec<String>, name: String },
    GrowRaid { session: SessionToken, array: String, kind: GrowKind },
    /// `mdadm --stop`: for inactive leftovers or arrays nothing uses.
    StopRaid { session: SessionToken, array: String },
    /// Erase partition table and signatures of an unused disk. `confirm` must repeat its name.
    WipeDisk { session: SessionToken, disk: String, confirm: String },
    Volumes { session: SessionToken },
    MakeFs { session: SessionToken, device: String, fstype: String, label: String },
    /// Add or update the fstab entry and mount (or remount with new options).
    Mount { session: SessionToken, etag: String, device: String, mountpoint: String, options: String },
    Unmount { session: SessionToken, etag: String, mountpoint: String, remove_entry: bool },
    /// Grow the filesystem to fill its device.
    ExpandFs { session: SessionToken, device: String },

    // ---- Docker ----
    /// Engine summary, containers (with live CPU/RAM) and Watchtower, if any.
    Docker { session: SessionToken },
    /// Podman: the system one and every user's rootless one, each through its
    /// Docker-compatible API.
    Podman { session: SessionToken },
    /// Security: login attacks found in the logs of the last `hours`, exposure checks
    /// and fail2ban's state.
    Security { session: SessionToken, hours: u32 },
    /// Install fail2ban (as a software job) with Server Manager's jails, or start it.
    Fail2banSetup { session: SessionToken },
    /// Ban `ip` in `jail` now.
    Fail2banBan { session: SessionToken, jail: String, ip: String },
    /// Lift a ban: in `jail`, or in every jail when it's empty.
    Fail2banUnban { session: SessionToken, jail: String, ip: String },
    /// Turn a jail on or off and set its limits (written to Server Manager's own jail file).
    Fail2banJail { session: SessionToken, jail: JailSettings },
    /// Addresses and networks fail2ban never bans.
    Fail2banIgnore { session: SessionToken, ips: Vec<String> },
    /// WireGuard: every tunnel in /etc/wireguard with its peers and live state.
    WireGuard { session: SessionToken },
    /// Install wireguard-tools (a software job).
    WgInstall { session: SessionToken },
    /// Create a new tunnel (server side) and bring it up.
    WgCreate { session: SessionToken, spec: WgNewTunnel },
    /// Tunnel settings used for client configs (public endpoint, DNS) and the tunnel's own port.
    WgSettings { session: SessionToken, iface: String, settings: WgTunnelSettings },
    /// up, down, restart, enable (start at boot) or disable.
    WgAction { session: SessionToken, iface: String, action: String },
    /// Add a client: new keys, next free addresses; returns its config.
    WgAddPeer { session: SessionToken, iface: String, name: String, full_tunnel: bool },
    /// Remove a peer by its public key (and its stored client config).
    WgRemovePeer { session: SessionToken, iface: String, public_key: String },
    /// A stored client config (has the client's private key).
    WgPeerConfig { session: SessionToken, iface: String, public_key: String },
    /// Take client configs (*.conf) for this tunnel's peers from a folder into Server
    /// Manager's store, matched by key; names come from the file names.
    WgImport { session: SessionToken, iface: String, dir: String },
    /// Give stored client configs that lack IPv6 an IPv6 address (the server's for that
    /// peer, else the pool address with the IPv4 host digits) when the tunnel has IPv6.
    WgAddV6 { session: SessionToken, iface: String },
    /// New private and preshared keys for one client; returns its new config.
    WgRotatePeer { session: SessionToken, iface: String, public_key: String },
    /// A new server key, updating every stored client config; with `clients`, every client
    /// gets new keys too.
    WgRotateServer { session: SessionToken, iface: String, clients: bool },
    /// The sidebar layout chosen for this server (every user sees it).
    UiLayout { session: SessionToken },
    /// Save the sidebar layout (admins).
    SetUiLayout { session: SessionToken, layout: UiLayout },
    ContainerDetail {
        session: SessionToken,
        id: String,
        /// "" = Docker; "podman" or "podman:<user>" (see `Podman`).
        #[serde(default)]
        engine: String,
    },
    ContainerLogs {
        session: SessionToken,
        id: String,
        tail: u32,
        #[serde(default)]
        engine: String,
    },
    ContainerAction {
        session: SessionToken,
        id: String,
        action: ContainerOp,
        #[serde(default)]
        engine: String,
    },
    /// Pull the image of every container (not pinned by digest) so updates show up.
    CheckUpdates { session: SessionToken },
    /// Recreate a container with identical settings from its image tag (pulling it
    /// first when `pull`), optionally changing its Watchtower opt-in label.
    /// Rolls back to the old container if the new one fails to start.
    RecreateContainer {
        session: SessionToken,
        id: String,
        pull: bool,
        watchtower: Option<bool>,
        #[serde(default)]
        engine: String,
    },
    Images {
        session: SessionToken,
        #[serde(default)]
        engine: String,
    },
    RemoveImage {
        session: SessionToken,
        id: String,
        #[serde(default)]
        engine: String,
    },
    /// Remove dangling images, or every image no container uses when `all`.
    PruneImages {
        session: SessionToken,
        all: bool,
        #[serde(default)]
        engine: String,
    },
    DockerVolumes { session: SessionToken },
    RemoveDockerVolume { session: SessionToken, name: String },
    /// Remove anonymous volumes no container uses (named ones are kept).
    PruneDockerVolumes { session: SessionToken },
    /// Start a one-off Watchtower run with the same settings.
    WatchtowerRunNow { session: SessionToken },
    /// Recreate the Watchtower container with new settings.
    ConfigureWatchtower { session: SessionToken, settings: WatchtowerSettings },
    /// Create and start a Watchtower container (none exists yet).
    SetupWatchtower { session: SessionToken, image: String, settings: WatchtowerSettings },
    /// Install Docker from Ubuntu's archive (docker.io), or start it if it's installed but stopped.
    SetupDocker { session: SessionToken },
    /// Per-container Watchtower opt-in/out (a label, so the container is recreated).
    /// Docker: the Watchtower label. Podman: the Quadlet's AutoUpdate= setting.
    SetAutoUpdate {
        session: SessionToken,
        id: String,
        on: bool,
        #[serde(default)]
        engine: String,
    },
    /// A Podman's podman-auto-update.timer: "on", "off", or "run" (check now).
    PodmanAutoUpdate { session: SessionToken, engine: String, action: String },
    /// Succeeds when the session may do Elevated things (lets the UI ask for the
    /// password before opening a WebSocket, which can't do that itself).
    Elevate { session: SessionToken },
    /// Open a shell in a running container. After an `Ok` reply the connection
    /// switches to raw frames, see [`framing::EXEC_DATA`].
    ExecAttach {
        session: SessionToken,
        id: String,
        cols: u16,
        rows: u16,
        #[serde(default)]
        engine: String,
    },
    /// Pull an image and create + start a container from it.
    /// On a Podman, the container becomes a systemd service (a Quadlet file).
    CreateContainer {
        session: SessionToken,
        spec: NewContainer,
        #[serde(default)]
        engine: String,
    },
    /// apt state: pending updates, reboot-required, recent activity.
    Software { session: SessionToken },
    /// `apt-get update`, in the background.
    AptRefresh { session: SessionToken },
    /// Install pending apt updates (all when `packages` is empty), in the background.
    AptUpgrade { session: SessionToken, packages: Vec<String> },
    /// `apt-get autoremove`, in the background.
    AptAutoremove { session: SessionToken },
    /// Reboot the server (a few seconds after replying).
    Reboot { session: SessionToken },
    /// Server Manager's own version, and for a GitHub release install the newest
    /// release on its channel (`check`: ask GitHub now instead of using the last answer).
    SelfUpdate { session: SessionToken, check: bool },
    /// Install that release (a GitHub release install only), in the background.
    SelfUpdateInstall { session: SessionToken, tag: String },
    /// Local users and groups, with Samba accounts.
    Users { session: SessionToken },
    CreateUser { session: SessionToken, user: NewUser },
    /// Change a user's full name, login shell and supplementary groups (`groups` is the whole new set).
    UpdateUser { session: SessionToken, name: String, full_name: String, login: bool, groups: Vec<String> },
    /// Set the login password and/or the Samba password.
    SetPassword { session: SessionToken, name: String, password: Secret, unix: bool, samba: bool },
    /// Disable (lock + expire) or re-enable an account, including its Samba account.
    SetUserEnabled { session: SessionToken, name: String, enabled: bool },
    DeleteUser { session: SessionToken, name: String, remove_home: bool },
    /// Add a Samba account (needs `password`) or remove it.
    SetSambaUser { session: SessionToken, name: String, enabled: bool, password: Option<Secret> },
    CreateGroup { session: SessionToken, name: String },
    DeleteGroup { session: SessionToken, name: String },
    /// Replace a group's member list.
    SetGroupMembers { session: SessionToken, name: String, members: Vec<String> },
    /// Incus: install state, instances, pools and network choices.
    Vms { session: SessionToken },
    /// VM images available online (cloud-init variants), cached.
    VmImages { session: SessionToken, refresh: bool },
    /// Install Incus (Zabbly's repository) and/or initialize it, in the background.
    SetupIncus { session: SessionToken, storage: Option<String> },
    CreateVm { session: SessionToken, spec: NewVm },
    VmAction { session: SessionToken, name: String, action: VmAction },
    DeleteVm { session: SessionToken, name: String },
    /// Snapshot ops: create (`snapshot` = new name), restore, delete.
    VmSnapshot { session: SessionToken, name: String, snap_op: VmSnapshotOp, snapshot: String },
    /// CPU / memory / root disk size / autostart.
    SetVmLimits { session: SessionToken, name: String, limits: VmLimits },
    /// Forget a failed "creating" entry.
    DismissVmCreate { session: SessionToken, name: String },
    /// Open a shell (incus exec) or the serial console. After `Ok` the connection
    /// switches to raw frames, like [`Request::ExecAttach`].
    VmAttach { session: SessionToken, name: String, kind: VmTerm, cols: u16, rows: u16 },
    /// The Terminal page: the signed-in user's login shell on the host, as if they
    /// had connected over SSH. After `Ok` the connection switches to raw frames,
    /// like [`Request::ExecAttach`].
    HostShell { session: SessionToken, cols: u16, rows: u16 },
    /// A background job's output, from its start and then live. `kind` is "software", or a
    /// page's own job of `user` (on `network`). After `Ok` the connection switches to raw
    /// frames like [`Request::ExecAttach`]; only the agent sends.
    JobOutput {
        session: SessionToken,
        kind: String,
        #[serde(default)]
        user: String,
        #[serde(default)]
        network: String,
    },
    /// Every process with CPU/memory/I/O rates (sampled against the previous call).
    Processes { session: SessionToken },
    /// Heartwood nodes on this host: live status of each.
    IceOverview { session: SessionToken },
    /// Change root-tbw's settings (~/.root-tbw/config.toml of `user`); then run
    /// `tbw apply` as a job to check and reload them.
    IceTbwSettings { session: SessionToken, user: String, settings: IceTbwSettings },
    /// Write the payout address's recovery phrase to root-tbw's secret file (replacing
    /// any there). It is never read back.
    IceTbwPhrase { session: SessionToken, user: String, phrase: Secret },
    /// Run one of root-control's commands as the node's account (its own copy in
    /// ~/root-control; `tool-install` clones it first), in the background (its own
    /// systemd unit). `passphrase`, for `pass_kind` "node" or
    /// "consensus": written to that passphrase file first (else the tool makes one).
    /// Also root-tbw: `tbw-install NAME API|- KEEP|-` (rootless, from GitHub) and
    /// `tbw start|stop|restart|reload|check|settle-now|status|logs|upgrade|apply`.
    IceJob {
        session: SessionToken,
        user: String,
        network: String,
        args: Vec<String>,
        #[serde(default)]
        passphrase: Option<Secret>,
        #[serde(default)]
        pass_kind: String,
    },
    /// Stop the node's running job.
    IceCancel { session: SessionToken, user: String, network: String },
    /// Forget the node's finished job.
    IceDismiss { session: SessionToken, user: String, network: String },
    /// The node's service logs: the newest `lines`, or what came after `cursor`.
    IceLogs {
        session: SessionToken,
        user: String,
        network: String,
        roles: Vec<String>,
        #[serde(default)]
        cursor: String,
        lines: u32,
    },
    /// Install the tools the node tool needs (curl, jq, gnupg) as a software job.
    IceInstallTools { session: SessionToken },
    /// Mainsail nodes (core-control) and ark-tbw on this server.
    MsOverview { session: SessionToken },
    /// Run a core-control or ark-tbw command for an account, as a job.
    MsJob { session: SessionToken, user: String, args: Vec<String> },
    /// Set the validator's BIP39 mnemonic (`ccontrol secret set -`); it restarts Mainsail.
    MsSecret { session: SessionToken, user: String, phrase: Secret },
    /// The validator name this page shows for an account when ark-tbw doesn't say ("" = none).
    MsValidatorName { session: SessionToken, user: String, name: String },
    /// Save ark-tbw's settings, then check and reload it.
    MsTbwSettings { session: SessionToken, user: String, settings: ArkTbwSettings },
    /// Write the validator wallet's passphrase into ark-tbw's secret file.
    MsTbwPhrase { session: SessionToken, user: String, phrase: Secret },
    /// Mainsail's pm2 logs and ark-tbw's journal, newest `lines`, or what came after `cursor`.
    MsLogs {
        session: SessionToken,
        user: String,
        /// mainsail | errors | ark-tbw
        sources: Vec<String>,
        #[serde(default)]
        cursor: String,
        lines: u32,
    },
    MsCancel { session: SessionToken, user: String },
    MsDismiss { session: SessionToken, user: String },
    /// ARK Core v3 nodes (core-control) and core3-tbw on this server.
    ArkOverview { session: SessionToken },
    /// Run a core-control command (or core3-tbw's pm2 start/stop/restart) for an account, as a job.
    ArkJob { session: SessionToken, user: String, args: Vec<String> },
    /// Set the forging passphrase (`ccontrol secret set -`); Core isn't restarted.
    ArkSecret { session: SessionToken, user: String, phrase: Secret },
    /// The validator this page shows for an account when neither the node nor core3-tbw says.
    ArkValidatorName { session: SessionToken, user: String, name: String },
    /// Core's and core3-tbw's pm2 logs, newest `lines`, or what came after `cursor`.
    ArkLogs {
        session: SessionToken,
        user: String,
        /// relay | forger | errors | tbw | pay
        sources: Vec<String>,
        #[serde(default)]
        cursor: String,
        lines: u32,
    },
    ArkCancel { session: SessionToken, user: String },
    ArkDismiss { session: SessionToken, user: String },
    /// Command line, open files, sockets and more for one process.
    /// `with`: the other processes of the same program, whose sockets are listed too.
    ProcessDetail {
        session: SessionToken,
        pid: u32,
        #[serde(default)]
        with: Vec<u32>,
    },
    /// `started` (from the list) guards against the PID having been reused since.
    /// With `tree`, every descendant gets the signal too (frozen first, so none
    /// can respawn or slip away in between).
    SignalProcess {
        session: SessionToken,
        pid: u32,
        started: u64,
        signal: ProcSignal,
        #[serde(default)]
        tree: bool,
    },
    /// Signal everything in one program: the cgroups ([`Proc::unit`]) of its
    /// service, container, VM, session or user manager. They are frozen
    /// meanwhile, so nothing respawns or forks away; SIGKILL uses cgroup.kill.
    SignalUnit { session: SessionToken, units: Vec<String>, signal: ProcSignal },
    /// Set the nice value (-20 … 19) of every thread of the process.
    ReniceProcess { session: SessionToken, pid: u32, started: u64, nice: i32 },
    /// Mounted filesystems, shares and home for the file manager.
    FsPlaces { session: SessionToken },
    FsList { session: SessionToken, path: String },
    /// One item with its total size (folders are walked, for a few seconds at most).
    FsStat { session: SessionToken, path: String },
    FsMkdir { session: SessionToken, path: String },
    FsNewFile { session: SessionToken, path: String },
    FsRename { session: SessionToken, path: String, name: String },
    /// Delete for good (there is no trash).
    FsDelete { session: SessionToken, paths: Vec<String> },
    FsSetAttrs { session: SessionToken, paths: Vec<String>, owner: Option<String>, group: Option<String>, mode: Option<u32>, recursive: bool },
    /// Start a background copy or move; answer comes back as `FsJobStarted`.
    FsTransfer { session: SessionToken, kind: FsOp, sources: Vec<String>, dest: String, skip_identical: bool },
    FsJobs { session: SessionToken },
    /// Checks the rights that writing `write` / reading `read` would need (writes to system
    /// folders and dot-files, and reads of secrets, need a fresh password), so the browser
    /// can ask for the password before an upload or download starts.
    FsAccess { session: SessionToken, write: Vec<String>, read: Vec<String>, recursive: bool },
    FsJobControl { session: SessionToken, id: u64, action: FsJobAction },
    /// Answer a job's name conflict.
    FsResolve { session: SessionToken, id: u64, choice: FsChoice, apply_all: bool },
    /// Size of an unfinished upload of `name` into `dir` (0 if none), to resume it.
    FsPartial { session: SessionToken, dir: String, name: String },
    /// Download: after `FsStream` the agent sends raw frames (STREAM_DATA …, then
    /// STREAM_END, or STREAM_ERROR with a message). Files only.
    FsRead { session: SessionToken, path: String, offset: u64 },
    /// Several items (folders included) as one stored zip, streamed like `FsRead`;
    /// `FsStream.size` is the exact length of the whole zip.
    FsZip { session: SessionToken, paths: Vec<String> },
    /// Upload: after `Ok` the web server sends STREAM_DATA frames then STREAM_END;
    /// the agent answers with `Done` or `Error`. Data lands in `.<name>.smpart`
    /// first, so a broken upload resumes from `offset`.
    FsWrite { session: SessionToken, dir: String, name: String, offset: u64, replace: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Session(SessionInfo),
    Units { units: Vec<Unit> },
    Journal { lines: Vec<JournalLine> },
    Raid { arrays: Vec<MdArray> },
    Disks { disks: Vec<Disk> },
    DiskHistory { samples: Vec<SmartSample> },
    /// Success with a short human-readable note (e.g. "re-added; resyncing changed blocks").
    Done { message: String },
    RaidCandidates { candidates: Vec<RaidCandidate> },
    RaidStability { disks: Vec<DiskStability> },
    Shares(SharesInfo),
    ShareBackups { backups: Vec<ConfigBackup> },
    Dirs { path: String, dirs: Vec<String> },
    Volumes { volumes: Vec<Volume>, fstab_etag: String },
    Docker(DockerOverview),
    Podman(PodmanOverview),
    Security(SecurityOverview),
    WireGuard(WgOverview),
    WgClient(WgClientConfig),
    UiLayout(UiLayout),
    ContainerDetail(ContainerDetail),
    ContainerLogs { lines: Vec<LogLine> },
    Images { images: Vec<DockerImage> },
    DockerVolumes { volumes: Vec<DockerVolume> },
    Software(SoftwareOverview),
    SelfUpdate(SelfUpdate),
    Users(UsersOverview),
    Vms(VmOverview),
    VmImages { images: Vec<VmImage>, error: Option<String> },
    Processes(ProcOverview),
    IceOverview(IceOverview),
    MsOverview(MsOverview),
    ArkOverview(ArkOverview),
    IceLogs { lines: Vec<IceLogLine>, cursor: String },
    ProcessDetail(ProcDetail),
    FsPlaces { places: Vec<FsPlace> },
    FsListing(FsListing),
    FsInfo(FsInfo),
    FsJobs { jobs: Vec<FsJob> },
    FsJobStarted { id: u64 },
    FsPartial { size: u64 },
    FsStream { name: String, size: u64, mtime: i64 },
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Bad credentials or unknown/expired session.
    Unauthenticated,
    /// Authenticated, but not in an admin group.
    Forbidden,
    /// Destructive action needs a recent password re-confirm.
    ReauthRequired,
    /// Request failed validation (bad unit name, unknown device, …).
    Invalid,
    /// Too many failed logins.
    RateLimited,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub token: SessionToken,
    pub username: String,
    pub role: Role,
    /// Seconds remaining in the re-auth ("sudo mode") window; 0 when closed.
    pub elevated_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Member of `sudo` or `server-manager-admin`.
    Admin,
    /// Member of `server-manager-viewer`: read-only dashboard.
    Viewer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitAction {
    Start,
    Stop,
    Restart,
    Reload,
    Enable,
    Disable,
    /// Clear the failed state (`systemctl reset-failed <unit>`).
    ResetFailed,
}

impl UnitAction {
    /// Actions that interrupt a running service need a recent re-auth.
    pub fn is_disruptive(self) -> bool {
        matches!(self, UnitAction::Stop | UnitAction::Restart | UnitAction::Disable)
    }

    /// Whether this action on `unit` needs a recent re-auth. Enabling changes what runs
    /// at every boot; starting a target or one of systemd's own units can do what the
    /// Reboot button does (reboot.target, poweroff.target, rescue.target…) or open a
    /// root console (debug-shell.service), so those need it too.
    pub fn needs_reauth(self, unit: &str) -> bool {
        let system = unit.ends_with(".target") || unit.starts_with("systemd-") || unit.starts_with("debug-shell") || unit.starts_with("emergency.") || unit.starts_with("rescue.");
        self.is_disruptive() || self == UnitAction::Enable || (self == UnitAction::Start && system)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unit {
    pub name: String,
    pub description: String,
    /// loaded / not-found / masked …
    pub load_state: String,
    /// active / inactive / failed / activating …
    pub active_state: String,
    /// running / exited / dead …
    pub sub_state: String,
    /// enabled / disabled / static / masked … (unit file state)
    pub file_state: Option<String>,
    /// For failed units: the most telling journal line from the last run.
    #[serde(default)]
    pub failure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JournalLine {
    /// Unix epoch milliseconds.
    pub timestamp_ms: u64,
    pub unit: Option<String>,
    pub priority: u8,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MdArray {
    /// e.g. "md0"
    pub name: String,
    /// raid1, raid5, raid6, raid10 …
    pub level: String,
    /// active, inactive, clean, degraded … from sysfs array_state
    pub state: String,
    pub size_bytes: u64,
    pub raid_disks: u32,
    pub degraded: u32,
    pub members: Vec<MdMember>,
    pub sync: Option<MdSync>,
    /// Sectors found inconsistent by the last check/repair (sysfs mismatch_cnt).
    #[serde(default)]
    pub mismatch_cnt: Option<u64>,
    /// What the array last finished: check / repair / resync / recover (sysfs last_sync_action).
    #[serde(default)]
    pub last_sync_action: Option<String>,
    /// Members are noticeably larger than the space the array uses (after
    /// replacing every disk with a bigger one): `mdadm --grow --size=max` helps.
    #[serde(default)]
    pub can_grow_size: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrowKind {
    /// Turn spares into active members (raid-devices += spares).
    AddSpares,
    /// Use all of each member's space.
    MaxSize,
}

/// A block device that holds (or could hold) a filesystem, with its fstab entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Volume {
    /// Kernel name ("md0", "sdb1"); empty for an fstab entry whose device is missing.
    pub device: String,
    /// raid1 / raid5 / part / disk …
    pub kind: String,
    pub size_bytes: u64,
    pub fstype: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
    pub mountpoint: Option<String>,
    pub fs_size: Option<u64>,
    pub fs_used: Option<u64>,
    pub fstab: Option<FstabEntry>,
    /// Root, boot, swap …: shown, never changed here.
    pub system: bool,
    /// The filesystem is smaller than its device (e.g. after growing the array).
    pub can_expand: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FstabEntry {
    pub spec: String,
    pub mountpoint: String,
    pub fstype: String,
    pub options: String,
}

/// Scrub control for an array (`/sys/block/mdX/md/sync_action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RaidAction {
    /// Read every stripe and count inconsistencies; changes nothing.
    Check,
    /// Like check, but rewrites inconsistent parity/mirrors.
    Repair,
    /// Stop a running check or repair.
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberOp {
    /// Mark an active member faulty (`mdadm --fail`).
    Fail,
    /// Take a faulty or spare member out of the array (`mdadm --remove`).
    Remove,
    /// Put a former member back (`--re-add`, falling back to `--add`).
    ReAdd,
    /// Add a new device: rebuilds a degraded array, else becomes a spare.
    Add,
    /// Copy a member onto a new device while it stays in the array (`--replace`).
    Replace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RaidCandidate {
    /// Device that would join the array, e.g. "sdf1" or "sdf".
    pub device: String,
    /// Its whole disk.
    pub disk: String,
    pub size_bytes: u64,
    pub model: String,
    pub serial: String,
    /// Carries this array's superblock (it dropped out or was removed): re-add.
    pub former_member: bool,
    /// Blank disk for an array built on partitions: its partition table is copied
    /// from this member disk first, and `device` is the partition that results.
    pub partition_from: Option<String>,
    pub health: Option<Health>,
    /// Why it can't be used; None when it can.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskStability {
    pub disk: String,
    pub model: String,
    pub arrays: Vec<String>,
    /// "md: Disk failure on …" in the kernel log (journal retention, up to 90 days).
    pub md_failures: u32,
    /// SATA link resets ("ataN: hard resetting link").
    pub link_resets: u32,
    pub last_event_ms: Option<u64>,
    pub crc_errors: Option<u64>,
    /// enabled / disabled / unsupported / unknown (asleep) / n/a (NVMe, SAS)
    pub erc: String,
    /// ERC read limit in deciseconds when enabled.
    pub erc_read_ds: Option<u32>,
    /// /sys/block/X/device/timeout
    pub timeout_s: Option<u32>,
    pub issues: Vec<Issue>,
    /// What FixTimeouts would do, when it would help.
    pub fix: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MdMember {
    /// e.g. "sda1"
    pub device: String,
    /// Device number within the array (mdstat `[n]`); not the same as its role/slot.
    pub slot: u32,
    /// in_sync / faulty / spare / write_mostly …
    pub state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MdSync {
    /// resync / recovery / check / repair / reshape
    pub action: String,
    pub percent: f32,
    pub speed_kib_s: Option<u64>,
    pub finish_minutes: Option<f32>,
}

// ---------- disks / SMART ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartTestKind {
    Short,
    Long,
    Abort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Ok,
    Unknown,
    Warn,
    Bad,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Disk {
    /// Kernel name, e.g. "sda", "nvme0n1".
    pub name: String,
    pub model: String,
    pub serial: String,
    pub size_bytes: u64,
    /// sata / sas / nvme / usb / unknown
    pub transport: String,
    pub rotational: bool,
    /// md arrays this disk (or one of its partitions) belongs to.
    pub arrays: Vec<String>,
    /// The disk was asleep at the last check, so SMART wasn't read (to avoid spinning it up).
    pub standby: bool,
    pub health: Health,
    /// Human-readable reasons behind `health`, most severe first.
    pub issues: Vec<Issue>,
    pub smart: Option<Smart>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub level: Health,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Smart {
    /// When this SMART data was read (Unix ms).
    pub updated_ms: u64,
    /// Drive's own overall verdict; None if it didn't report one.
    pub passed: Option<bool>,
    pub temperature_c: Option<i64>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    // ATA / SCSI counters
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub offline_uncorrectable: Option<u64>,
    pub crc_errors: Option<u64>,
    // NVMe health log
    pub nvme_percentage_used: Option<u64>,
    pub nvme_media_errors: Option<u64>,
    pub nvme_available_spare: Option<u64>,
    pub nvme_spare_threshold: Option<u64>,
    pub nvme_critical_warning: Option<u64>,
    pub nvme_unsafe_shutdowns: Option<u64>,
    /// Total host writes in bytes (NVMe "Data Units Written").
    #[serde(default)]
    pub nvme_data_written: Option<u64>,
    /// "Percentage used" is far ahead of what was actually written (a firmware
    /// counter bug), so it isn't treated as wear.
    #[serde(default)]
    pub nvme_wear_suspect: bool,
    /// ATA attribute table (empty for NVMe).
    pub attributes: Vec<SmartAttribute>,
    /// A self-test currently running.
    pub test_running: Option<RunningTest>,
    /// Most recent self-tests, newest first.
    pub tests: Vec<SelfTest>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartAttribute {
    pub id: u32,
    pub name: String,
    pub value: u32,
    pub worst: u32,
    pub thresh: u32,
    pub raw: String,
    /// "now" / "past" if the attribute has crossed its threshold.
    pub failed: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningTest {
    pub kind: String,
    pub remaining_percent: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelfTest {
    pub kind: String,
    pub status: String,
    pub passed: bool,
    pub lifetime_hours: Option<u64>,
}

/// One point of stored history for trend charts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmartSample {
    pub t_ms: u64,
    pub temperature_c: Option<i64>,
    pub reallocated: Option<u64>,
    pub pending: Option<u64>,
    pub offline_uncorrectable: Option<u64>,
    pub crc_errors: Option<u64>,
    pub nvme_percentage_used: Option<u64>,
    pub nvme_media_errors: Option<u64>,
}

// ---------- shares ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareFile {
    Samba,
    Exports,
    /// /etc/fstab (same safe-edit machinery as the share files).
    Fstab,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SharesInfo {
    /// None when /etc/samba/smb.conf doesn't exist (Samba not installed).
    pub smb: Option<SmbConfig>,
    /// None when nfs-kernel-server isn't installed.
    pub nfs: Option<NfsConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmbConfig {
    pub etag: String,
    /// smbd.service active.
    pub running: bool,
    /// [global] settings, in file order.
    pub global: Vec<(String, String)>,
    pub shares: Vec<SmbShare>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SmbShare {
    pub name: String,
    pub path: String,
    pub comment: String,
    pub read_only: bool,
    pub browseable: bool,
    pub guest_ok: bool,
    /// Space/comma separated users and @groups; empty = anyone who can log in.
    pub valid_users: String,
    /// Users and @groups that may write even when read only.
    pub write_list: String,
    /// Every other parameter, as written.
    pub extra: Vec<(String, String)>,
    /// [homes], [printers], [print$]: shown, but edited by hand.
    #[serde(default)]
    pub special: bool,
    #[serde(default)]
    pub path_info: Option<PathInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NfsConfig {
    pub etag: String,
    /// nfs-server.service active.
    pub running: bool,
    pub exports: Vec<NfsExport>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NfsExport {
    pub path: String,
    pub clients: Vec<NfsClient>,
    #[serde(default)]
    pub path_info: Option<PathInfo>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NfsClient {
    /// Host, network (10.0.0.0/24), wildcard (*.lan) or @netgroup; "*" for everyone.
    pub host: String,
    /// Comma-separated options, e.g. "rw,sync,no_subtree_check".
    pub options: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PathInfo {
    pub exists: bool,
    pub owner: String,
    pub group: String,
    /// Permission bits, e.g. 0o2775.
    pub mode: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigBackup {
    pub id: String,
    pub time_ms: u64,
    pub size: u64,
    /// What changed, e.g. "Edited share media".
    pub note: String,
}

// ---------------- Docker ----------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerOp {
    Start,
    Stop,
    Restart,
    /// Remove the container (stopped first); its anonymous volumes stay.
    Remove,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerOverview {
    /// None when Docker isn't installed or not running.
    pub engine: Option<DockerEngine>,
    pub error: Option<String>,
    /// The docker binaries are present (it may still be stopped).
    pub installed: bool,
    /// Progress of an install started from the UI.
    pub install: Option<SoftwareJob>,
    pub containers: Vec<Container>,
    pub watchtower: Option<Watchtower>,
    /// Host bridge interface → Docker network name ("docker0" → "bridge", "br-5b80e3867bb0" → "immich_default").
    #[serde(default)]
    pub bridges: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PodmanOverview {
    /// The podman binary is present.
    pub installed: bool,
    pub engines: Vec<PodmanEngine>,
}

/// One Podman: the system one (as root) or a user's rootless one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PodmanEngine {
    /// "podman" or "podman:<user>"; passed back as `engine` in container requests.
    pub id: String,
    /// The account it runs as (None for the system one).
    pub user: Option<String>,
    pub overview: DockerOverview,
    /// podman-auto-update.timer is enabled (None: unknown).
    #[serde(default)]
    pub auto_update_timer: Option<bool>,
    /// A user's services start at boot without a login (systemd "linger").
    #[serde(default)]
    pub linger: bool,
    /// Lowest port a rootless container may publish.
    #[serde(default)]
    pub low_port: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerEngine {
    pub version: String,
    pub api_version: String,
    pub storage_driver: String,
    pub root_dir: String,
    pub images: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Container {
    pub id: String,
    pub name: String,
    /// The image as configured ("lscr.io/linuxserver/plex:latest").
    pub image: String,
    pub image_id: String,
    /// running / exited / restarting / paused / created / dead
    pub state: String,
    /// Docker's human status ("Up 3 days (healthy)").
    pub status: String,
    pub health: Option<String>,
    pub created: i64,
    pub ports: Vec<PortMap>,
    pub restart: String,
    pub networks: Vec<String>,
    pub cpu_pct: Option<f64>,
    pub mem_bytes: Option<u64>,
    /// A newer image for the same tag is already pulled: recreate to use it.
    pub update_ready: bool,
    /// Pinned by digest: never updated.
    pub pinned: bool,
    /// Watchtower: Some(true) watched, Some(false) excluded, None if no Watchtower.
    pub auto_update: Option<bool>,
    pub is_watchtower: bool,
    pub compose_project: Option<String>,
    /// Host-side veth interfaces of a running bridged container.
    #[serde(default)]
    pub veths: Vec<String>,
    /// Podman: the systemd service that runs it (a Quadlet), if any.
    #[serde(default)]
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PortMap {
    pub ip: String,
    pub host: u16,
    pub container: u16,
    pub proto: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerDetail {
    pub container: Container,
    pub cmd: Vec<String>,
    pub entrypoint: Vec<String>,
    pub env: Vec<String>,
    pub mounts: Vec<ContainerMount>,
    pub labels: Vec<(String, String)>,
    pub ips: Vec<(String, String)>,
    pub started_at: String,
    pub restart_count: u32,
    /// Equivalent `docker run` command (for copy / documentation).
    pub run_command: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContainerMount {
    /// bind / volume / tmpfs
    pub kind: String,
    pub source: String,
    pub destination: String,
    pub rw: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LogLine {
    pub ts: String,
    pub err: bool,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerImage {
    pub id: String,
    pub tags: Vec<String>,
    pub size: u64,
    pub created: i64,
    pub used_by: Vec<String>,
    pub dangling: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerVolume {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    pub size: Option<u64>,
    pub used_by: Vec<String>,
    pub created: String,
    /// Unnamed (64-hex) volume created from an image's VOLUME.
    pub anonymous: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Watchtower {
    pub container: String,
    pub running: bool,
    pub image: String,
    pub settings: WatchtowerSettings,
    /// Only these containers are watched (names given as arguments); empty = all.
    pub only: Vec<String>,
    pub notifications: bool,
    pub runs: Vec<WatchtowerRun>,
    pub updates: Vec<WatchtowerUpdate>,
    /// A "Run now" is in progress.
    pub run_now_active: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct WatchtowerSettings {
    /// 6-field cron ("0 0 4 * * *"); None = interval.
    pub schedule: Option<String>,
    pub interval_secs: u64,
    pub cleanup: bool,
    pub monitor_only: bool,
    pub label_enable: bool,
    pub include_stopped: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchtowerRun {
    pub time: String,
    pub scanned: u32,
    pub updated: u32,
    pub failed: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WatchtowerUpdate {
    pub time: String,
    pub container: String,
    pub image: String,
}

// ---------------- Server Manager's own updates ----------------

/// Server Manager itself: the running version and, for an install from a GitHub
/// release, the newest release on its channel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SelfUpdate {
    /// The running version (Cargo.toml).
    pub version: String,
    /// The release tag it was built as ("" = a source build: no update checks).
    pub release: String,
    /// "main" (vX.Y.Z releases) or "nodes" (nodes-vX.Y.Z-N pre-releases).
    pub channel: String,
    /// The newest release on the channel with a build for this machine ("" = unknown).
    pub latest: String,
    pub latest_url: String,
    /// Unix seconds it was published.
    pub published: i64,
    /// `latest` is newer than the running release.
    pub available: bool,
    /// Unix seconds of the last answer from GitHub (0 = none yet).
    pub checked: i64,
    pub error: String,
    /// The install job, while it runs or after it ran.
    pub job: Option<SoftwareJob>,
    /// A release the last install job put in place that isn't the one running (the agent
    /// wasn't restarted); "" = none.
    #[serde(default)]
    pub installed_not_running: String,
}

// ---------------- Software (apt) ----------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SoftwareOverview {
    /// PRETTY_NAME from /etc/os-release.
    pub os: String,
    pub kernel: String,
    pub apt: AptStatus,
    /// Set when a package asked for a reboot (/var/run/reboot-required).
    pub reboot: Option<RebootRequired>,
    /// The current or last background job (refresh, upgrade, autoremove).
    pub job: Option<SoftwareJob>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AptStatus {
    /// Unix seconds of the last successful package list refresh.
    pub last_refresh: Option<i64>,
    pub upgrades: Vec<AptUpgrade>,
    /// Packages `apt-get autoremove` would remove.
    pub autoremove: Vec<String>,
    pub unattended: UnattendedUpgrades,
    /// Recent runs from /var/log/apt/history.log, newest first.
    pub history: Vec<AptHistory>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AptUpgrade {
    pub name: String,
    pub from: String,
    pub to: String,
    /// Suites it comes from, e.g. "noble-security".
    pub origin: String,
    pub security: bool,
    /// Held with `apt-mark hold`: never upgraded from here.
    pub held: bool,
    /// Kept back (needs new or removed packages) or deferred by Ubuntu's phased rollout:
    /// "Install all" skips it; selecting it installs it anyway.
    pub deferred: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UnattendedUpgrades {
    pub installed: bool,
    /// APT::Periodic::Unattended-Upgrade is on.
    pub enabled: bool,
    /// Unix seconds the unattended-upgrades log was last written.
    pub last_run: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AptHistory {
    /// As written in the log (local time), e.g. "2026-11-20  06:25:31".
    pub date: String,
    /// "apt-get upgrade", "unattended-upgrade", …
    pub command: String,
    pub user: Option<String>,
    pub upgraded: Vec<String>,
    pub installed: Vec<String>,
    pub removed: Vec<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RebootRequired {
    /// Packages that asked for it.
    pub packages: Vec<String>,
    /// Unix seconds since it's been pending.
    pub since: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SoftwareJob {
    pub title: String,
    pub running: bool,
    pub ok: Option<bool>,
    /// Unix seconds.
    pub started: i64,
    /// The last few lines of output, as plain text (all of it: `JobOutput`).
    pub log: Vec<String>,
}

/// A container to create; lists use `docker run` syntax.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewContainer {
    pub image: String,
    pub name: String,
    /// `[ip:]host:container[/udp]`
    pub ports: Vec<String>,
    /// `/host/path:/in/container[:ro]` or `volume-name:/in/container[:ro]`
    pub volumes: Vec<String>,
    /// `KEY=value`
    pub env: Vec<String>,
    /// no, always, unless-stopped or on-failure.
    pub restart: String,
    /// Empty for the default bridge, "host", or a network name.
    pub network: String,
    pub hostname: String,
    pub user: String,
    /// `key=value`
    pub labels: Vec<String>,
    /// `/dev/x[:/dev/y]`
    pub devices: Vec<String>,
    pub cap_add: Vec<String>,
    pub privileged: bool,
    /// Arguments after the image.
    pub cmd: Vec<String>,
    /// Let Watchtower update it (only matters when Watchtower runs).
    pub auto_update: bool,
}

// ---------------- Users and groups ----------------

/// A password on the wire: never printed by `Debug`.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<secret>")
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsersOverview {
    pub users: Vec<UserAccount>,
    pub groups: Vec<GroupInfo>,
    /// smbpasswd is installed.
    pub samba: bool,
    /// The signed-in user (they can't delete or disable themselves).
    pub me: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserAccount {
    pub name: String,
    pub uid: u32,
    pub gid: u32,
    pub primary_group: String,
    pub full_name: String,
    pub home: String,
    pub shell: String,
    /// The shell allows logging in (not nologin/false).
    pub login: bool,
    /// Supplementary groups.
    pub groups: Vec<String>,
    pub has_password: bool,
    /// Locked password or expired account.
    pub disabled: bool,
    /// None: no Samba account; Some(enabled).
    pub samba: Option<bool>,
    /// "admin" / "viewer" / None: access to this web UI.
    pub sm_role: Option<Role>,
    /// Below 1000 (or nobody): created by packages.
    pub system: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GroupInfo {
    pub name: String,
    pub gid: u32,
    /// Supplementary members (from /etc/group).
    pub members: Vec<String>,
    /// Users whose primary group this is.
    pub primary_of: Vec<String>,
    pub system: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewUser {
    pub name: String,
    pub full_name: String,
    pub password: Secret,
    /// Shell login (bash) or file-sharing only (nologin).
    pub login: bool,
    pub groups: Vec<String>,
    /// Also create a Samba account with the same password.
    pub samba: bool,
}

// ---------------- VMs (Incus) ----------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmOverview {
    /// The incus binary exists.
    pub installed: bool,
    /// The daemon answered.
    pub running: bool,
    /// It has a storage pool (`incus admin init` ran).
    pub initialized: bool,
    /// /dev/kvm exists (virtualization enabled in the BIOS).
    pub kvm: bool,
    pub version: String,
    /// The software job when it is about Incus (install / init).
    pub job: Option<SoftwareJob>,
    pub instances: Vec<Vm>,
    pub creating: Vec<VmCreating>,
    pub pools: Vec<VmPool>,
    pub networks: Vec<VmNetwork>,
    /// Docker is installed (its firewall blocks NAT networks unless allowed).
    pub docker: bool,
    pub host_cpus: u32,
    pub host_memory: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Vm {
    pub name: String,
    /// Running / Stopped / Frozen / Error…
    pub status: String,
    /// "virtual-machine" or "container".
    pub kind: String,
    pub description: String,
    /// "Ubuntu 24.04 (cloud)".
    pub image: String,
    pub cpus: String,
    pub memory: String,
    /// Root disk size ("20GiB"), empty when unlimited.
    pub disk: String,
    pub memory_used: u64,
    pub disk_used: u64,
    /// Global addresses inside the VM.
    pub addresses: Vec<String>,
    /// "LAN via enp1s0", "bridge br0", "NAT incusbr0".
    pub network: String,
    pub autostart: bool,
    /// The guest agent answers (shell works).
    pub agent: bool,
    pub created: String,
    pub snapshots: Vec<VmSnapshot>,
    pub pool: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmSnapshot {
    pub name: String,
    pub created: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmCreating {
    pub name: String,
    pub image: String,
    /// Download / unpack progress or the current step.
    pub progress: String,
    pub error: Option<String>,
    /// Unix seconds.
    pub started: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmPool {
    pub name: String,
    pub driver: String,
    pub source: String,
    pub total: u64,
    pub used: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmNetwork {
    /// "macvlan:enp1s0".
    pub id: String,
    pub label: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmImage {
    /// Alias on images.linuxcontainers.org, e.g. "ubuntu/24.04/cloud".
    pub alias: String,
    pub os: String,
    pub release: String,
    pub description: String,
    pub size: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NewVm {
    pub name: String,
    pub image: String,
    pub cpus: u32,
    pub memory_gib: u32,
    pub disk_gib: u32,
    pub network: String,
    pub pool: String,
    /// Login created by cloud-init (sudo, no password prompt for sudo).
    pub user: String,
    pub password: Option<Secret>,
    /// authorized_keys lines.
    pub ssh_keys: String,
    pub autostart: bool,
    pub start: bool,
    /// Address setup inside the VM, applied by cloud-init on first boot.
    pub ipv4: VmIpMode,
    /// "192.0.2.50/24" when manual.
    pub ipv4_address: String,
    pub ipv4_gateway: String,
    pub ipv6: VmIpMode,
    /// "2001:db8::50/64" when manual.
    pub ipv6_address: String,
    pub ipv6_gateway: String,
    /// DNS servers, separated by spaces or commas; empty = from DHCP / router adverts.
    pub dns: String,
}

/// Auto = DHCP for IPv4, SLAAC/DHCPv6 for IPv6.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmIpMode {
    #[default]
    Auto,
    Manual,
    Off,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VmLimits {
    pub cpus: u32,
    pub memory_gib: u32,
    /// Grow only; 0 = leave as is.
    pub disk_gib: u32,
    pub autostart: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmAction {
    Start,
    Stop,
    Restart,
    ForceStop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmSnapshotOp {
    Create,
    Restore,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VmTerm {
    Shell,
    Console,
}

// ---------------- Processes ----------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcOverview {
    pub procs: Vec<Proc>,
    /// Logical CPUs (CPU % is a share of all of them).
    pub cpus: u32,
    pub mem_total: u64,
    pub threads: u32,
    pub load: [f64; 3],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub user: String,
    /// Short name (comm).
    pub name: String,
    /// Full command line; empty for kernel threads.
    pub cmd: String,
    /// R running, S sleeping, D disk wait, Z zombie, T stopped, I idle…
    pub state: String,
    pub threads: u32,
    pub nice: i32,
    /// Share of the whole machine, 0–100.
    pub cpu: f32,
    /// Resident memory (counts every shared page in full).
    pub mem: u64,
    /// Proportional set size: private pages plus an even share of each shared
    /// page. Adding these up never counts a shared page twice. 0 = unknown.
    #[serde(default)]
    pub pss: u64,
    pub read_bps: u64,
    pub write_bps: u64,
    /// Start time in clock ticks since boot: identifies the process with its PID.
    pub started: u64,
    /// Unix seconds.
    pub start_time: i64,
    pub kernel: bool,
    /// What it belongs to: a systemd service, a Docker container, an Incus VM, a login session.
    pub group: String,
    /// "service" | "container" | "vm" | "session" | ""
    pub group_kind: String,
    /// The cgroup of what it belongs to ("/system.slice/smbd.service", a container's
    /// scope…): everything in it is one program. Empty when it belongs to nothing.
    #[serde(default)]
    pub unit: String,
    /// What the process is listed under: usually `unit`, but a service account's
    /// user manager (a rootless Podman stack, say) is listed under the system
    /// service that started it, so the two are one program.
    #[serde(default)]
    pub owner: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProcDetail {
    pub proc: Proc,
    pub cmdline: Vec<String>,
    pub exe: String,
    pub cwd: String,
    pub cgroup: String,
    pub virt: u64,
    pub swap: u64,
    pub read_total: u64,
    pub write_total: u64,
    pub fd_count: u32,
    /// Open files (not sockets/pipes), at most a few hundred.
    pub files: Vec<String>,
    pub sockets: Vec<ProcSocket>,
    /// Pipes, anonymous inodes and such.
    pub other_fds: u32,
    pub children: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ProcSocket {
    /// tcp / tcp6 / udp / udp6
    pub proto: String,
    pub local: String,
    pub remote: String,
    /// LISTEN, ESTABLISHED…
    pub state: String,
    /// The process that holds it (sockets shared by several show once).
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcSignal {
    Term,
    Kill,
    Hup,
    Int,
    Stop,
    Cont,
}

// ---------- files ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct FsEntry {
    pub name: String,
    /// "dir", "file", "link" or "other".
    #[serde(rename = "type")]
    pub kind: String,
    pub size: u64,
    pub mtime: i64,
    pub mode: u32,
    pub user: String,
    pub group: String,
    /// Symlink target, and whether it points at a folder.
    pub target: String,
    pub target_dir: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FsListing {
    pub path: String,
    pub entries: Vec<FsEntry>,
    /// Entries left out of a huge folder.
    pub truncated: u32,
    /// Mount point this folder lives on.
    pub mount: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FsPlace {
    /// "mount", "share" or "home".
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub path: String,
    pub detail: String,
    pub total: u64,
    pub free: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FsInfo {
    pub path: String,
    pub entry: FsEntry,
    pub uid: u32,
    pub gid: u32,
    /// Recursive totals for a folder.
    pub files: u64,
    pub dirs: u64,
    pub total: u64,
    /// The walk ran out of time; totals are a lower bound.
    pub partial: bool,
    pub mount: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FsOp {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FsJobAction {
    Pause,
    Resume,
    Cancel,
    Dismiss,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FsChoice {
    KeepBoth,
    Replace,
    Skip,
    Merge,
    Stop,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FsConflict {
    pub source: String,
    pub dest: String,
    pub src_dir: bool,
    pub src_size: u64,
    pub src_mtime: i64,
    pub dst_dir: bool,
    pub dst_size: u64,
    pub dst_mtime: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsJob {
    pub id: u64,
    pub op: FsOp,
    pub sources: Vec<String>,
    pub dest: String,
    pub skip_identical: bool,
    /// "planning", "running", "paused", "conflict", "done", "failed", "stopped" or
    /// "interrupted" (the agent restarted; resume picks up where it left off).
    pub state: String,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_files: u64,
    pub done_files: u64,
    pub skipped: u64,
    /// File being copied right now.
    pub current: String,
    /// Destination of the top-level item in progress, with its own byte counts.
    pub current_top: String,
    pub top_done: u64,
    pub top_total: u64,
    pub errors: Vec<String>,
    pub conflict: Option<FsConflict>,
    pub started: i64,
    pub finished: i64,
}

// ---------- security ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecurityOverview {
    pub hours: u32,
    /// Unix seconds the scan ran.
    pub scanned: i64,
    /// One per log source that was looked at (ssh, sudo, …), in a fixed order.
    pub sources: Vec<SecSource>,
    /// Start of each time bucket (Unix seconds) and its failure counts, one per source.
    pub buckets: Vec<SecBucket>,
    pub bucket_secs: u32,
    /// Addresses with the most failed or hostile attempts, worst first.
    pub offenders: Vec<Offender>,
    /// Newest first (capped).
    pub events: Vec<SecEvent>,
    /// Successful logins (ssh, Server Manager), newest first.
    pub logins: Vec<SecEvent>,
    pub checks: Vec<SecCheck>,
    pub fail2ban: Fail2ban,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecSource {
    /// "ssh", "server-manager", "sudo", "web", "firewall".
    pub id: String,
    pub label: String,
    /// Whether this server has it (sshd installed, a web server's log present…).
    pub present: bool,
    pub failures: u32,
    pub ips: u32,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecBucket {
    pub t: i64,
    pub counts: Vec<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Offender {
    pub ip: String,
    pub failures: u32,
    /// Source ids it showed up in.
    pub sources: Vec<String>,
    /// User names it tried (most common first, capped).
    pub users: Vec<String>,
    pub first: i64,
    pub last: i64,
    /// It also logged in successfully in the window.
    pub succeeded: bool,
    /// A private or local address (LAN, VPN).
    pub local: bool,
    /// Jails that ban it right now.
    pub banned: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecEvent {
    pub t: i64,
    pub source: String,
    /// "fail", "invalid_user", "probe", "success", "blocked", "ban", "unban".
    pub kind: String,
    pub ip: Option<String>,
    pub user: Option<String>,
    pub detail: String,
    /// On a login: failed attempts from its address in the hour before it,
    /// back to that address's previous login (0 for LAN addresses).
    #[serde(default)]
    pub failures: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecCheck {
    pub id: String,
    /// "ok", "warn" or "bad".
    pub level: String,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Fail2ban {
    pub installed: bool,
    pub running: bool,
    pub version: Option<String>,
    pub jails: Vec<Jail>,
    /// Jails Server Manager knows how to set up here that aren't running.
    pub available: Vec<JailTemplate>,
    pub ignore: Vec<String>,
    /// This server's own networks (loopback, LAN, its IPv6 prefixes) that `ignore` doesn't cover yet.
    pub networks: Vec<String>,
    /// Bans and unbans from fail2ban's log, newest first.
    pub history: Vec<SecEvent>,
    pub error: Option<String>,
    pub job: Option<SoftwareJob>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Jail {
    pub name: String,
    pub description: String,
    /// Set from Server Manager's jail file (vs. only the system's own config).
    pub managed: bool,
    pub failed_now: u32,
    pub failed_total: u32,
    pub banned_now: u32,
    pub banned_total: u32,
    pub banned: Vec<String>,
    pub maxretry: u32,
    /// Seconds.
    pub findtime: i64,
    /// Seconds; negative is forever.
    pub bantime: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JailTemplate {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgOverview {
    /// wireguard-tools (`wg`, `wg-quick`) is installed.
    pub installed: bool,
    pub tunnels: Vec<WgTunnel>,
    /// Suggestions for a new tunnel.
    pub new_tunnel: WgNewTunnel,
    /// IPv4/IPv6 forwarding as the kernel has it now.
    pub forward_v4: bool,
    pub forward_v6: bool,
    pub job: Option<SoftwareJob>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgTunnel {
    pub name: String,
    pub up: bool,
    /// wg-quick@NAME starts at boot.
    pub enabled: bool,
    pub public_key: String,
    pub listen_port: Option<u16>,
    /// The tunnel's own addresses ("10.8.0.1/24", "2001:db8:1:2::1/64").
    pub addresses: Vec<String>,
    /// PostUp masquerades IPv4 / IPv6 (NAT); without it IPv6 is routed.
    pub nat_v4: bool,
    pub nat_v6: bool,
    pub settings: WgTunnelSettings,
    pub peers: Vec<WgPeer>,
    /// Things to fix by hand (a closed ufw port, forwarding off…).
    pub warnings: Vec<String>,
    /// Stored client configs without an IPv6 address while the tunnel has IPv6.
    #[serde(default)]
    pub v4_only_configs: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgTunnelSettings {
    /// Host clients connect to (DNS name or address), without the port.
    pub endpoint: String,
    pub port: u16,
    /// DNS servers handed to clients (empty: none).
    pub dns: Vec<String>,
    /// Networks split-tunnel clients route through the tunnel besides the tunnel itself.
    pub lan: Vec<String>,
    /// Address pools clients get addresses from ("10.10.10.0/24", "2001:db8:10::/64");
    /// worked out from the tunnel and its peers when not set.
    pub pool_v4: String,
    pub pool_v6: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgPeer {
    pub public_key: String,
    pub name: Option<String>,
    pub allowed_ips: Vec<String>,
    /// Where it last connected from.
    pub endpoint: Option<String>,
    /// Unix time of the last handshake, 0 = never.
    pub handshake: i64,
    pub rx: u64,
    pub tx: u64,
    pub keepalive: Option<u16>,
    /// Server Manager has this client's config (and private key).
    pub has_config: bool,
    /// Routes everything through the tunnel (from the stored config).
    pub full_tunnel: Option<bool>,
    /// Its config changed (new keys, IPv6) and hasn't been shown since: the device still
    /// has the old one.
    #[serde(default)]
    pub config_changed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgNewTunnel {
    pub name: String,
    pub port: u16,
    /// Server's tunnel address with prefix, e.g. "10.8.0.1/24".
    pub address_v4: String,
    /// Optional, e.g. "2001:db8:1:2::1/64" from a /64 routed to this server.
    pub address_v6: String,
    /// Interface towards the internet/LAN (for IPv4 NAT).
    pub out_iface: String,
    pub nat_v4: bool,
    pub endpoint: String,
    pub dns: Vec<String>,
}

/// Which pages the sidebar shows on this server, and in what order.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UiLayout {
    /// Page ids in sidebar order; pages not listed follow in their default order.
    #[serde(default)]
    pub order: Vec<String>,
    /// Page ids left out of the sidebar (still reachable by their address).
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Pages that are hidden until an admin shows them, and were shown.
    #[serde(default)]
    pub shown: Vec<String>,
}

impl UiLayout {
    /// Page ids are short lowercase words; at most 64 of each.
    pub fn valid(&self) -> bool {
        let ok = |v: &Vec<String>| v.len() <= 64 && v.iter().all(|id| (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        ok(&self.order) && ok(&self.hidden) && ok(&self.shown)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceOverview {
    pub networks: Vec<String>,
    /// Accounts a node can be installed for (regular users with a login shell).
    pub accounts: Vec<String>,
    /// Tools the node tool needs that aren't installed.
    pub missing_tools: Vec<String>,
    pub nodes: Vec<IceNode>,
    /// The software job (installing tools), if one runs or just ran.
    pub job: Option<SoftwareJob>,
    /// Accounts with root-control installed (a git clone in ~/root-control).
    #[serde(default)]
    pub tool_users: Vec<String>,
    /// Node tool jobs, running or last finished, one per account and network.
    pub jobs: Vec<IceJob>,
    /// root-tbw reward sharing, one per account that has it.
    #[serde(default)]
    pub tbw: Vec<IceTbw>,
}

/// root-tbw under one account: its service, and `root-tbw status --json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceTbw {
    pub user: String,
    /// "system" (a system unit with User=), "user" (rootless) or "" (no service).
    pub service: String,
    pub active: String,
    /// Unix seconds of the last state change.
    pub since: i64,
    pub restarts: u32,
    /// Why there's no status (an old root-tbw, or the command failed).
    pub error: String,
    /// Unix seconds when the status was read.
    pub read_at: i64,
    /// The status is too old to judge: a new read is on its way.
    #[serde(default)]
    pub updating: bool,
    pub status: Option<IceTbwStatus>,
    /// `root-tbw --version` ("" = not read yet).
    #[serde(default)]
    pub version: String,
    /// The newest release, from `root-tbw upgrade --check` ("" = not checked yet).
    #[serde(default)]
    pub latest: String,
    /// A newer release than the installed one is out.
    #[serde(default)]
    pub update: bool,
    /// Unix seconds of that check, and why it failed.
    #[serde(default)]
    pub update_at: i64,
    #[serde(default)]
    pub update_error: String,
    /// The settings this page can change, from ~/.root-tbw/config.toml.
    #[serde(default)]
    pub config: Option<IceTbwSettings>,
}

fn yes() -> bool {
    true
}

/// root-tbw's settings in ~/.root-tbw/config.toml that the page shows and changes (the
/// share, interval and payout address are on-chain terms, set from the wallet).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceTbwSettings {
    /// [network] api
    pub api: String,
    /// [validator] name
    pub name: String,
    /// [payout] enabled: false = shadow mode.
    pub enabled: bool,
    pub memo: String,
    /// "" = the rest of the pool stays with the validator account.
    pub keep_address: String,
    /// [payout] sweep (root-tbw 0.1.4 on, default true): with a keep address and the validator
    /// account as payout address, every payout also sends what the account holds beyond what
    /// voters are still owed to the keep address.
    #[serde(default = "yes")]
    pub sweep: bool,
    /// Extra minutes after the interval's last block is final (root-tbw 0.1.5 on; default 0).
    pub delay_minutes: u32,
    /// ROOT, as written in the file.
    pub min_amount: String,
    pub max_fee: String,
    /// The secret file holds a recovery phrase (never sent to the page). Ignored on save.
    #[serde(default)]
    pub phrase: bool,
}

/// `root-tbw status --json` (0.1.1 and later). Amounts are base-unit strings, times unix ms.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwStatus {
    pub version: String,
    pub validator: IceTbwValidator,
    pub live: bool,
    pub running: bool,
    pub indexed: IceTbwIndexed,
    pub terms: Option<IceTbwTerms>,
    pub pending_terms: Option<IceTbwPending>,
    pub last_check: Option<IceTbwCheck>,
    pub settling: i64,
    pub short_or_late: i64,
    pub in_flight: i64,
    pub blocks: IceTbwBlocks,
    pub intervals: Vec<IceTbwInterval>,
    pub paid: IceTbwPaid,
    pub payouts: Vec<IceTbwPayout>,
    pub last_payout: Option<IceTbwLastPayout>,
    /// The sweep is on and applies (root-tbw 0.1.8 on).
    pub sweep: Option<bool>,
    /// About what would go to the keep address now, keep included (base units, before fees).
    pub sweep_now: Option<String>,
    pub sweep_now_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwValidator {
    pub name: String,
    pub address: String,
    pub network: String,
    pub chain_id: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwIndexed {
    pub height: Option<u64>,
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwTerms {
    pub share_bp: u32,
    pub days: u32,
    pub payout: String,
    pub interval_start: i64,
    pub interval_end: i64,
    pub window_end: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwPending {
    pub share_bp: u32,
    pub days: u32,
    pub payout: String,
    pub effective: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwCheck {
    pub at: i64,
    pub changes: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwBlocks {
    pub count: i64,
    pub scanned_height: Option<i64>,
    /// The first height root-tbw scans from (0.1.6 and later).
    pub since_height: Option<i64>,
    pub in_interval: i64,
    pub interval_payout: String,
    pub recent: Vec<IceTbwBlock>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwBlock {
    pub height: i64,
    pub at: i64,
    pub round: i64,
    pub reward: String,
    pub fee: String,
    /// What the network credits the validator: reward − donations + the unburned fee share.
    pub payout: String,
    /// 0.1.6 and later: the share in force for the block, and its split of `payout`.
    pub share_bp: Option<u32>,
    pub voters: Option<String>,
    pub kept: Option<String>,
}

/// The last live payout that went through (0.1.6 and later).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwLastPayout {
    pub at: i64,
    pub height: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwInterval {
    pub start: i64,
    pub end: i64,
    pub share_bp: u32,
    pub days: u32,
    pub status: String,
    pub pool: String,
    pub owed: String,
    pub expected: String,
    pub credited: String,
    pub voters: i64,
    pub rounds: i64,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwPaid {
    pub count: i64,
    pub total: String,
    pub fees: String,
    pub failed: i64,
    pub pending: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceTbwPayout {
    pub id: i64,
    pub at: i64,
    pub mode: String,
    pub status: String,
    pub intervals: Vec<i64>,
    pub total: String,
    pub fees: String,
    pub voters: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceJob {
    pub user: String,
    pub network: String,
    pub title: String,
    pub args: Vec<String>,
    pub running: bool,
    pub ok: Option<bool>,
    pub exit: Option<i32>,
    /// Unix seconds.
    pub started: i64,
    pub steps: Vec<IceStep>,
    pub log: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceStep {
    pub title: String,
    /// running | done | warn | failed
    pub state: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceLogLine {
    /// Unix milliseconds.
    pub t: i64,
    /// relay | forger
    pub role: String,
    pub msg: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceNode {
    pub user: String,
    pub network: String,
    /// From the node tool's state: "relay", "forger" (split host) or "".
    pub role: String,
    pub address: String,
    pub binary: bool,
    pub version: String,
    pub linger: bool,
    pub node_key: bool,
    pub consensus_key: bool,
    pub forger_config: bool,
    /// none | present | signed
    pub signing_record: String,
    /// The forger's systemd unit: "" (not installed) | "never-signed" (from a first start) | "installed".
    #[serde(default)]
    pub forger_service: String,
    pub units: Vec<IceUnit>,
    pub chain: Option<IceChain>,
    pub chain_error: String,
    pub peers_in: u32,
    pub peers_out: u32,
    /// All of the node's units together.
    pub cpu: f32,
    pub mem: u64,
    pub data_size: Option<u64>,
    pub disk_free: u64,
    pub disk_total: u64,
    pub validator: Option<IceValidator>,
    pub validator_error: String,
    pub doctor: Option<IceDoctor>,
    pub forger_relays: Vec<String>,
    /// ufw and the P2P port: open | closed | inactive (ufw off) | none (no ufw).
    pub firewall: String,
    pub p2p_port: u16,
    /// The account's root-control version ("" = not installed in ~/root-control).
    #[serde(default)]
    pub tool: String,
    /// That root-control has `restart safe`.
    #[serde(default)]
    pub safe_restart: bool,
    /// `root-control update`: installed and available versions, checked in the background.
    #[serde(default)]
    pub updates: Option<IceUpdates>,
    /// Parts whose last values are too old to judge (a new read is on its way): doctor.
    #[serde(default)]
    pub updating: Vec<String>,
}

/// What `root-control update` reported for one node.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceUpdates {
    /// Unix seconds of the check.
    pub at: i64,
    pub tool: IceVersion,
    pub heartwood: IceVersion,
    /// Why there's no report (the check failed).
    pub error: String,
}

// ---------- Mainsail (core-control, ark-tbw) ----------

/// Mainsail nodes run by core-control under regular accounts, and ark-tbw.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsOverview {
    /// Regular accounts with a login shell.
    pub accounts: Vec<String>,
    pub nodes: Vec<MsNode>,
    /// Jobs, running or last finished, one per account (`network` is "mainsail").
    pub jobs: Vec<IceJob>,
    pub tbw: Vec<MsTbw>,
    /// The software job (a system ark-tbw upgrade, an ark-gateway command), if one runs or just ran.
    pub job: Option<SoftwareJob>,
    /// None where ark-gateway isn't installed for Mainsail.
    #[serde(default)]
    pub gateway: Option<MsGateway>,
}

/// ark-gateway on this server: `ark-gateway status --json`, and whether a newer one is out.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsGateway {
    pub status: Option<MsGatewayStatus>,
    /// Why there's no status.
    pub error: String,
    /// The status is too old to judge: a new read is on its way.
    pub updating: bool,
    /// The newest release ("" = not checked yet), and whether it's newer than the installed one.
    pub latest: String,
    pub update: bool,
    /// Unix seconds of that check, and why it failed.
    pub update_at: i64,
    pub update_error: String,
}

/// Its own report: times are Unix ms, None is what it doesn't know (nearly all when stopped).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MsGatewayStatus {
    /// It serves current data; `problems` can still name something to look at.
    pub ok: bool,
    pub problems: Vec<String>,
    /// The running version, and the installed one (they differ until a restart).
    pub version: Option<String>,
    pub installed: String,
    pub listen: String,
    pub service: GwService,
    pub block: GwBlock,
    pub source: GwSource,
    pub history: GwHistory,
    pub streams: GwStreams,
    /// The newest five blocks.
    pub recent: Vec<GwRecent>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwService {
    pub state: String,
    pub started: Option<i64>,
    pub restarts: Option<u32>,
    pub memory_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwBlock {
    pub number: Option<u64>,
    pub age_s: Option<i64>,
    /// Block time to arrival.
    pub lag_ms: Option<i64>,
    pub round: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwSource {
    /// webhook (pushed by the node) | rpc, poll (polled) | catch-up | rest, start (just started).
    pub last: Option<String>,
    /// Blocks since the start.
    pub pushed: Option<u64>,
    pub polled: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwHistory {
    /// The oldest block kept, and its time.
    pub from: Option<u64>,
    pub since: Option<i64>,
    pub keep_days: Option<u32>,
    pub db_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwStreams {
    pub open: Option<u32>,
    pub peak: Option<u32>,
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GwRecent {
    pub number: Option<u64>,
    pub at: Option<i64>,
    pub proposer: Option<String>,
    pub username: Option<String>,
    pub transactions: Option<u32>,
}

/// Mainsail's consensus as the public API shows it. A block is final once it's committed
/// (more than 2/3 of the round's validators sign it), so finality is the height itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsConsensus {
    /// The validator round (`round_size` blocks each), and the newest block's place in it.
    pub round: u64,
    pub round_block: u32,
    /// The network's roundValidators (53 before rc.10, 51 since); 0 = unknown.
    pub round_size: u32,
    /// The blocks looked at (the newest ones), and how many took the first proposal.
    pub blocks: u32,
    pub first_try: u32,
    /// Proposals missed in those blocks (a block's header round counts the misses before it).
    pub missed: u32,
    /// Mean time between those blocks.
    pub block_time_ms: u64,
    /// The validator shown is in this round's 53; None = no validator or not known.
    pub in_round: Option<bool>,
    /// Blocks that validator proposed among those looked at.
    pub produced: u32,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsNode {
    pub user: String,
    /// testnet | mainnet, from crypto.json.
    pub network: String,
    pub chain_id: u64,
    /// ~/core-control/ccontrol.sh exists, its version and branch.
    pub tool: bool,
    pub tool_version: String,
    pub tool_branch: String,
    /// The account's pm2 daemon runs.
    pub pm2: bool,
    /// The `mainsail` pm2 process.
    pub process: Option<MsProcess>,
    /// pm2 runs but its first list hasn't come back yet (just after the agent started).
    #[serde(default)]
    pub checking: bool,
    /// The local node's height (JSON-RPC), or why there's none.
    pub height: Option<u64>,
    pub height_error: String,
    /// The network's height (public API).
    pub net_height: Option<u64>,
    pub p2p_port: u16,
    /// The transaction pool API port: rc.10 peers check it answers from the internet too.
    #[serde(default)]
    pub txpool_port: u16,
    /// "Couldn't find enough peers" lines in the last 10 minutes of Mainsail's log.
    #[serde(default)]
    pub peer_shortage: u32,
    pub peers_in: u32,
    pub peers_out: u32,
    /// validators.json holds a mnemonic (never read out).
    pub secret: bool,
    /// The BLS public key of that mnemonic (hex), which finds the validator on chain.
    #[serde(default)]
    pub node_key: String,
    pub data_size: Option<u64>,
    pub disk_free: u64,
    pub disk_total: u64,
    /// The validator shown, and how it was found: "node" (this node's key), "ark-tbw", "page" or "".
    pub validator_name: String,
    pub validator_source: String,
    pub validator: Option<MsValidator>,
    pub validator_error: String,
    pub updates: Option<MsUpdates>,
    /// ark-tbw pays for a different validator than this node produces for.
    #[serde(default)]
    pub tbw_mismatch: String,
    /// The network's consensus over its last blocks (public API); None = not read yet.
    #[serde(default)]
    pub consensus: Option<MsConsensus>,
    /// Health checks, worst first; empty = nothing wrong so far, but still reading.
    pub checks: Vec<MsCheck>,
    /// Parts whose last values are too old to judge (a new read is on its way): process, sync, validator, consensus.
    #[serde(default)]
    pub updating: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsProcess {
    /// online | stopped | errored | launching ...
    pub status: String,
    pub pid: u32,
    /// Unix seconds it started.
    pub since: i64,
    pub restarts: u32,
    pub memory: u64,
    pub cpu: f32,
    pub version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsValidator {
    pub name: String,
    pub address: String,
    pub public_key: String,
    /// None = not a validator.
    pub rank: Option<u32>,
    pub resigned: bool,
    /// Wei strings.
    pub votes: String,
    pub balance: String,
    pub forged: String,
    pub voters: u64,
    pub produced: u64,
    pub last_block: Option<u64>,
    /// Unix ms.
    pub last_block_at: Option<i64>,
    /// Active validators on the network (rank <= this produces blocks).
    pub active: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsUpdates {
    /// core-control: installed = "v5.1 (2942a11)", state current | update.
    pub tool: IceVersion,
    pub core: IceVersion,
    /// Unix seconds of `ccontrol update check`, and why it failed.
    pub at: i64,
    pub error: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsCheck {
    /// ok | warn | fail
    pub level: String,
    pub text: String,
}

/// ark-tbw under one account.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MsTbw {
    pub user: String,
    /// "system" | "user" | "".
    pub service: String,
    pub active: String,
    pub since: i64,
    pub restarts: u32,
    pub error: String,
    pub read_at: i64,
    /// The status is too old to judge: a new read is on its way.
    #[serde(default)]
    pub updating: bool,
    pub status: Option<ArkTbwStatus>,
    pub version: String,
    pub latest: String,
    /// The release tag of `latest` (mainsail-v0.1.5).
    pub latest_tag: String,
    pub update: bool,
    pub update_at: i64,
    pub update_error: String,
    pub config: Option<ArkTbwSettings>,
}

/// ark-tbw's settings that the page shows and changes.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArkTbwSettings {
    /// [network] api
    pub api: String,
    /// [validator] name
    pub name: String,
    /// [payout] enabled: false = shadow mode.
    pub enabled: bool,
    pub memo: String,
    /// [share] keep_address: "" = the keep stays in the validator wallet.
    pub keep_address: String,
    /// [payout] every_blocks: own blocks between payouts (0 = only at set times).
    pub every_blocks: u64,
    /// Coin amounts as written in the file.
    pub min_amount: String,
    pub max_fee: String,
    /// The voter share in percent ("50", "85.5"): the current one from the schedule.
    /// A change is made with `ark-tbw share set`, from the next block on.
    pub share: String,
    /// The secret file holds a passphrase (never sent to the page). Ignored on save.
    #[serde(default)]
    pub passphrase: bool,
    /// [payout] sweep: every live payout also sends what the validator wallet holds beyond
    /// what is owed to the keep address (ark-tbw 0.1.10 / mainsail 0.1.13 on).
    #[serde(default)]
    pub sweep: bool,
    /// [share] include_self, which sweep can't go with. Ignored on save.
    #[serde(default)]
    pub include_self: bool,
    /// The installed ark-tbw knows `sweep` (its status has terms.sweep). Ignored on save.
    #[serde(default)]
    pub can_sweep: bool,
}

/// `ark-tbw status --json` (0.1.5 and later). Amounts are base-unit strings, times unix ms.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwStatus {
    pub version: String,
    pub chain: String,
    pub symbol: String,
    pub decimals: u32,
    pub validator: IceTbwValidator,
    pub live: bool,
    pub running: bool,
    pub indexed: IceTbwIndexed,
    pub terms: Option<ArkTbwTerms>,
    pub pending_terms: Vec<ArkTbwPending>,
    pub next_payout: Option<ArkTbwNext>,
    pub last_payout: Option<ArkTbwLast>,
    pub last_check: Option<IceTbwCheck>,
    pub settling: i64,
    pub in_flight: i64,
    pub voters: i64,
    pub blocked: i64,
    pub unpaid: Option<ArkTbwUnpaid>,
    pub blocks: ArkTbwBlocks,
    pub periods: Vec<ArkTbwPeriod>,
    pub paid: IceTbwPaid,
    pub payouts: Vec<ArkTbwPayout>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwTerms {
    pub share_bp: u32,
    pub keep_bp: u32,
    pub keep_address: Option<String>,
    pub share_fees: bool,
    pub every_blocks: Option<u64>,
    pub at: Vec<String>,
    pub min_amount: String,
    /// The sweep is on and applies; None = an ark-tbw without the option.
    pub sweep: Option<bool>,
    /// About what a payout would sweep now, on top of the unpaid keep (base units, before fees).
    pub sweep_now: Option<String>,
    /// When `sweep_now` was worked out (unix ms).
    pub sweep_now_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwPending {
    pub share_bp: u32,
    pub from_height: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwNext {
    pub own_blocks: i64,
    pub blocks_left: Option<i64>,
    pub at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwLast {
    pub height: i64,
    pub at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwUnpaid {
    pub voters: String,
    pub keep: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwBlocks {
    pub count: i64,
    pub since_height: Option<i64>,
    pub recent: Vec<ArkTbwBlock>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwBlock {
    pub height: i64,
    pub at: i64,
    pub reward: String,
    pub fee: String,
    pub share_bp: u32,
    pub voters: i64,
    pub payout: String,
    pub kept: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwPeriod {
    /// open | pending | done
    pub status: String,
    pub from_height: i64,
    pub to_height: Option<i64>,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub mode: Option<String>,
    pub payout_id: Option<i64>,
    pub blocks: i64,
    pub expected: String,
    /// The part of `expected` (and of `paid`, once done) earned by the operator's own voting
    /// wallets: the validator's, a voting keep address (ark-tbw 0.1.7 / mainsail 0.1.8 on).
    #[serde(default)]
    pub own: Option<String>,
    pub paid: String,
    pub voters: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ArkTbwPayout {
    pub id: i64,
    pub at: i64,
    pub height: i64,
    pub mode: String,
    pub status: String,
    pub reason: String,
    pub voters: i64,
    pub total: String,
    /// Voter shares and own voting wallets' shares (`own`) paid out.
    pub to_voters: String,
    #[serde(default)]
    pub own: Option<String>,
    pub fees: String,
    /// The swept part of the keep payment, before fees (already in `total`).
    #[serde(default)]
    pub sweep: Option<String>,
}

// ---------- ARK Core v3 (core-control, core3-tbw) ----------

/// ARK Core v3 nodes run by core-control under regular accounts, and core3-tbw.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArkOverview {
    pub accounts: Vec<String>,
    pub nodes: Vec<ArkNode>,
    /// Jobs, running or last finished, one per account (`network` is "ark").
    pub jobs: Vec<IceJob>,
    pub tbw: Vec<C3Tbw>,
    /// The software job, when it's an ark-gateway command that runs or just ran.
    #[serde(default)]
    pub job: Option<SoftwareJob>,
    /// None where ark-gateway isn't installed for Core.
    #[serde(default)]
    pub gateway: Option<MsGateway>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ArkNode {
    pub user: String,
    /// mainnet | devnet, from core-control's project.conf.
    pub network: String,
    /// ~/core-control/ccontrol.sh exists, its version and branch.
    pub tool: bool,
    pub tool_version: String,
    pub tool_branch: String,
    /// Core's version (its package.json).
    pub core_version: String,
    pub pm2: bool,
    /// The `ark-relay` and `ark-forger` pm2 processes.
    pub relay: Option<MsProcess>,
    pub forger: Option<MsProcess>,
    #[serde(default)]
    pub checking: bool,
    /// The relay's height (its own API), whether it says it's synced, or why there's none.
    pub height: Option<u64>,
    pub synced: Option<bool>,
    pub height_error: String,
    /// The network's height (api.ark.io).
    pub net_height: Option<u64>,
    pub p2p_port: u16,
    pub api_port: u16,
    pub peers_in: u32,
    pub peers_out: u32,
    /// delegates.json holds a passphrase (never read out), and its public key.
    pub secret: bool,
    pub node_key: String,
    /// Core's PostgreSQL database.
    pub data_size: Option<u64>,
    pub disk_free: u64,
    pub disk_total: u64,
    /// The validator shown, and how it was found: "node" | "core3-tbw" | "page" | "".
    pub validator_name: String,
    pub validator_source: String,
    /// Amounts in arktoshi (8 decimals).
    pub validator: Option<MsValidator>,
    pub validator_error: String,
    pub updates: Option<MsUpdates>,
    /// core3-tbw pays for a different validator than this node forges for.
    pub tbw_mismatch: String,
    /// `missed` counts empty slots, `first_try` blocks forged in the slot right after the last.
    pub consensus: Option<MsConsensus>,
    pub checks: Vec<MsCheck>,
    /// Parts whose last values are too old to judge (a new read is on its way): process, sync, validator, consensus.
    #[serde(default)]
    pub updating: Vec<String>,
}

/// core3-tbw under one account: ~/core3-tbw, its pm2 processes `tbw` and `pay`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct C3Tbw {
    pub user: String,
    pub dir: String,
    pub tbw: Option<MsProcess>,
    pub pay: Option<MsProcess>,
    pub config: Option<C3TbwConfig>,
    pub status: Option<C3TbwStatus>,
    /// What the validator's wallet actually sent (its payouts, from the chain): tbw.db keeps
    /// only the last transaction of a multipayment run, and lifetime balances.
    pub paid: Option<C3Paid>,
    pub paid_error: String,
    pub read_at: i64,
    /// The status is too old to judge: a new read is on its way.
    #[serde(default)]
    pub updating: bool,
    /// The same for `paid`.
    #[serde(default)]
    pub paid_updating: bool,
    pub error: String,
}

/// Payouts read from the chain: the wallet's multipayments, and transfers carrying
/// core3-tbw's message. Amounts are arktoshi strings, times unix ms.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3Paid {
    /// Newest first, at most five.
    pub runs: Vec<C3Run>,
    /// Over the last `days` days: runs, and what went to voters and to the keep addresses.
    pub days: i64,
    pub run_count: i64,
    pub to_voters: String,
    pub kept: String,
    /// Voters paid in the newest run, and the five it paid most.
    pub voters_last: i64,
    pub top: Vec<C3Payee>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3Payee {
    pub address: String,
    /// Paid in the newest run, and over the last `days` days.
    pub last: String,
    pub period: String,
}

/// config.ini, as far as the page shows it: the passphrases are never read out.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct C3TbwConfig {
    pub network: String,
    pub delegate: String,
    pub message: String,
    /// Percent, as written ("90").
    pub voter_share: String,
    pub voter_cap: String,
    pub voter_min: String,
    pub whitelist: bool,
    pub blacklist: bool,
    /// Processed blocks between payouts.
    pub interval: u64,
    pub multi: bool,
    /// The keep: (percent of the reward, address); the first one also gets the fees.
    pub keep: Vec<(String, String)>,
    pub donate: Option<String>,
    pub exchange: bool,
    pub start_block: u64,
    pub passphrase: bool,
}

/// What tbw.db holds, read-only. Amounts are arktoshi strings, times unix ms.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3TbwStatus {
    /// Blocks stored and processed (shared out); the first and newest stored heights.
    pub stored: i64,
    pub processed: i64,
    pub since_height: Option<i64>,
    pub last_height: Option<i64>,
    pub last_at: Option<i64>,
    pub recent: Vec<C3Block>,
    pub voters: i64,
    pub voters_unpaid: i64,
    pub unpaid: String,
    pub paid: String,
    pub keep_unpaid: String,
    pub keep_paid: String,
    pub top: Vec<C3Voter>,
    /// Payments waiting for pay.py, and their total.
    pub staged: i64,
    pub staged_total: String,
    /// Payout runs (transactions grouped by when they were sent), newest first.
    pub runs: Vec<C3Run>,
    pub run_count: i64,
    pub tx_total: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3Block {
    pub height: i64,
    pub at: i64,
    pub reward: String,
    pub fee: String,
    pub processed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3Voter {
    pub address: String,
    pub unpaid: String,
    pub paid: String,
    pub share: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct C3Run {
    pub at: i64,
    pub payments: i64,
    pub txs: i64,
    /// Everything sent, and the part of it paid to the keep addresses.
    pub total: String,
    pub kept: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceVersion {
    pub installed: String,
    pub available: String,
    /// current | update | unknown | unsupported (Heartwood older than root-control's oldest
    /// supported release: upgrade it by hand once) | other (then `note` says why)
    pub state: String,
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceUnit {
    /// relay | forger
    pub role: String,
    pub unit: String,
    pub active: String,
    pub sub: String,
    /// Unix seconds it entered its current state (0 = unknown).
    pub since: i64,
    pub restarts: u32,
    pub enabled: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceChain {
    pub height: u64,
    pub target: u64,
    pub stage: String,
    pub synced: bool,
    pub finalized: u64,
    pub round: u64,
    pub seats: u32,
    pub chain_id: u64,
    pub genesis_ok: bool,
    /// Unix seconds of the newest block.
    pub block_time: i64,
    pub software_version: String,
    pub protocol_version: u32,
    /// An activation that seated validators announce and this Heartwood doesn't know (0.2.1 on).
    #[serde(default)]
    pub unknown_activation: Option<IceActivation>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct IceActivation {
    pub height: u64,
    pub protocol_version: u32,
    /// Seats that announce it, of all seats; at `quorum` the relay holds below `height`.
    pub seats: u32,
    pub of: u32,
    pub quorum: u32,
    /// The relay holds: it applies no blocks and its forgers sign nothing until it's updated.
    pub upgrade_required: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceValidator {
    pub name: String,
    pub status: String,
    pub rank: u32,
    pub seated: bool,
    pub eligible: Option<bool>,
    pub jailed: Option<String>,
    pub vote_weight: String,
    pub voters: u32,
    pub registration_height: u64,
    pub consensus_key: String,
    /// The configured consensus key matches the registered one (None: unknown).
    pub key_match: Option<bool>,
    pub produced_30d: Option<u64>,
    pub missed_30d: Option<u64>,
    pub reliability_note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IceDoctor {
    /// Unix seconds of the run.
    pub at: i64,
    /// 0 ok, 1 warnings, 2+ failures.
    pub code: i32,
    pub summary: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WgClientConfig {
    pub name: String,
    pub config: String,
    /// The config as a QR code (SVG), for the WireGuard phone apps.
    pub qr_svg: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct JailSettings {
    pub name: String,
    pub enabled: bool,
    pub maxretry: u32,
    pub findtime: i64,
    pub bantime: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_actions_that_need_reauth() {
        use UnitAction::*;
        assert!(!Start.needs_reauth("nginx.service") && !Reload.needs_reauth("nginx.service"));
        assert!(Stop.needs_reauth("nginx.service") && Enable.needs_reauth("nginx.service"));
        for u in ["reboot.target", "poweroff.target", "rescue.target", "debug-shell.service", "systemd-poweroff.service", "emergency.service"] {
            assert!(Start.needs_reauth(u), "{u}");
        }
    }
}
