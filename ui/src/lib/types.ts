export type Role = 'admin' | 'viewer';

export interface Me {
  username: string;
  role: Role;
  elevated_secs: number;
}

export interface SystemInfo {
  hostname: string;
  os: string;
  version?: string;
  kernel: string;
  arch: string;
  cpu_model: string;
  cpu_cores: number;
  cpu_sockets?: number;
  memory_total: number;
  boot_time: number;
}

export interface NetIf {
  name: string;
  rx_bps: number;
  tx_bps: number;
  rx_total: number;
  tx_total: number;
  rx_errors: number;
  tx_errors: number;
  mac: string;
  addrs: string[];
  link?: Link | null;
}

export interface Filesystem {
  mount: string;
  device: string;
  fs: string;
  total: number;
  available: number;
}

export interface Snapshot {
  t: number;
  uptime: number;
  load: [number, number, number];
  cpu: number;
  cores: number[];
  mem_used: number;
  mem_total: number;
  swap_used: number;
  swap_total: number;
  net: NetIf[];
  rx_bps: number;
  tx_bps: number;
  filesystems: Filesystem[];
  cpu_temps: CpuTemp[];
  temps: { label: string; celsius: number }[];
}

export interface CpuTemp {
  label: string;
  package: number | null;
  core_min: number | null;
  core_max: number | null;
  cores: number;
}

export interface Point {
  t: number;
  cpu: number;
  mem: number;
  rx: number;
  tx: number;
}

export interface Unit {
  name: string;
  description: string;
  load_state: string;
  active_state: string;
  sub_state: string;
  file_state: string | null;
  failure?: string | null;
}

export interface JournalLine {
  timestamp_ms: number;
  unit: string | null;
  priority: number;
  message: string;
}

export interface MdArray {
  name: string;
  level: string;
  state: string;
  size_bytes: number;
  raid_disks: number;
  degraded: number;
  members: { device: string; slot: number; state: string }[];
  sync: { action: string; percent: number; speed_kib_s: number | null; finish_minutes: number | null } | null;
  /** Sectors that differed in the last check/repair (sysfs mismatch_cnt). */
  mismatch_cnt?: number | null;
  last_sync_action?: string | null;
  /** Members have unused space (after upgrading every disk). */
  can_grow_size?: boolean;
}

export type Health = 'ok' | 'unknown' | 'warn' | 'bad';

export interface Smart {
  updated_ms: number;
  passed: boolean | null;
  temperature_c: number | null;
  power_on_hours: number | null;
  power_cycles: number | null;
  reallocated: number | null;
  pending: number | null;
  offline_uncorrectable: number | null;
  crc_errors: number | null;
  nvme_percentage_used: number | null;
  nvme_data_written?: number | null;
  nvme_wear_suspect?: boolean;
  nvme_media_errors: number | null;
  nvme_available_spare: number | null;
  nvme_spare_threshold: number | null;
  nvme_critical_warning: number | null;
  nvme_unsafe_shutdowns: number | null;
  attributes: { id: number; name: string; value: number; worst: number; thresh: number; raw: string; failed: string | null }[];
  test_running: { kind: string; remaining_percent: number | null } | null;
  tests: { kind: string; status: string; passed: boolean; lifetime_hours: number | null }[];
}

export interface Disk {
  name: string;
  model: string;
  serial: string;
  size_bytes: number;
  transport: string;
  rotational: boolean;
  arrays: string[];
  standby: boolean;
  health: Health;
  issues: { level: Health; text: string }[];
  smart: Smart | null;
}

export interface SmartSample {
  t_ms: number;
  temperature_c: number | null;
  reallocated: number | null;
  pending: number | null;
  offline_uncorrectable: number | null;
  crc_errors: number | null;
  nvme_percentage_used: number | null;
  nvme_media_errors: number | null;
}

export interface Link {
  kind: string;
  state: string;
  speed_mbps: number | null;
  duplex: string | null;
  media: string | null;
  driver: string | null;
}

export type MemberOp = 'fail' | 'remove' | 're-add' | 'add' | 'replace';

export interface RaidCandidate {
  device: string;
  disk: string;
  size_bytes: number;
  model: string;
  serial: string;
  /** Holds this array's superblock: it dropped out or was removed. */
  former_member: boolean;
  /** Blank disk: its partition table is copied from this member disk first. */
  partition_from: string | null;
  health: Health | null;
  blocked: string | null;
}

export interface DiskStability {
  disk: string;
  model: string;
  arrays: string[];
  md_failures: number;
  link_resets: number;
  last_event_ms: number | null;
  crc_errors: number | null;
  erc: 'enabled' | 'disabled' | 'unsupported' | 'unknown' | 'n/a';
  erc_read_ds: number | null;
  timeout_s: number | null;
  issues: { level: Health; text: string }[];
  fix: string | null;
}

export interface PathInfo {
  exists: boolean;
  owner: string;
  group: string;
  mode: number;
}

export interface SmbShare {
  name: string;
  path: string;
  comment: string;
  read_only: boolean;
  browseable: boolean;
  guest_ok: boolean;
  valid_users: string;
  write_list: string;
  extra: [string, string][];
  special?: boolean;
  path_info?: PathInfo | null;
}

export interface NfsClient {
  host: string;
  options: string;
}

export interface NfsExport {
  path: string;
  clients: NfsClient[];
  path_info?: PathInfo | null;
}

export interface SharesInfo {
  smb: { etag: string; running: boolean; global: [string, string][]; shares: SmbShare[] } | null;
  nfs: { etag: string; running: boolean; exports: NfsExport[] } | null;
}

export interface ConfigBackup {
  id: string;
  time_ms: number;
  size: number;
  note: string;
}

export interface FstabEntry {
  spec: string;
  mountpoint: string;
  fstype: string;
  options: string;
}

export interface Volume {
  device: string;
  kind: string;
  size_bytes: number;
  fstype: string | null;
  label: string | null;
  uuid: string | null;
  mountpoint: string | null;
  fs_size: number | null;
  fs_used: number | null;
  fstab: FstabEntry | null;
  system: boolean;
  can_expand: boolean;
}

// ---------------- Docker ----------------

export interface PortMap {
  ip: string;
  host: number;
  container: number;
  proto: string;
}

export interface Container {
  id: string;
  name: string;
  image: string;
  image_id: string;
  state: string;
  status: string;
  health: string | null;
  created: number;
  ports: PortMap[];
  restart: string;
  networks: string[];
  cpu_pct: number | null;
  mem_bytes: number | null;
  update_ready: boolean;
  pinned: boolean;
  auto_update: boolean | null;
  is_watchtower: boolean;
  compose_project: string | null;
  veths?: string[];
  /** Podman: the systemd service (Quadlet) that runs it. */
  unit?: string | null;
}

export interface WatchtowerSettings {
  schedule: string | null;
  interval_secs: number;
  cleanup: boolean;
  monitor_only: boolean;
  label_enable: boolean;
  include_stopped: boolean;
}

export interface Watchtower {
  container: string;
  running: boolean;
  image: string;
  settings: WatchtowerSettings;
  only: string[];
  notifications: boolean;
  runs: { time: string; scanned: number; updated: number; failed: number }[];
  updates: { time: string; container: string; image: string }[];
  run_now_active: boolean;
}

/** Every Podman on the server: the system one and each user's rootless one. */
export interface PodmanOverview {
  installed: boolean;
  engines: PodmanEngine[];
}

export interface PodmanEngine {
  /** "podman" or "podman:<user>"; sent back as `?engine=`. */
  id: string;
  /** The account it runs as; null for the system one. */
  user: string | null;
  overview: DockerOverview;
  /** podman-auto-update.timer enabled (null: unknown). */
  auto_update_timer: boolean | null;
  /** The user's services start at boot without a login. */
  linger: boolean;
  /** Lowest port a rootless container may publish (0 for the system one). */
  low_port: number;
}

export interface DockerOverview {
  engine: { version: string; api_version: string; storage_driver: string; root_dir: string; images: number } | null;
  error: string | null;
  installed: boolean;
  install: SoftwareJob | null;
  containers: Container[];
  watchtower: Watchtower | null;
  bridges?: Record<string, string>;
}

export interface ContainerDetail {
  container: Container;
  cmd: string[];
  entrypoint: string[];
  env: string[];
  mounts: { kind: string; source: string; destination: string; rw: boolean }[];
  labels: [string, string][];
  ips: [string, string][];
  started_at: string;
  restart_count: number;
  run_command: string;
}

export interface LogLine {
  ts: string;
  err: boolean;
  text: string;
}

export interface DockerImage {
  id: string;
  tags: string[];
  size: number;
  created: number;
  used_by: string[];
  dangling: boolean;
}

export interface DockerVolume {
  name: string;
  driver: string;
  mountpoint: string;
  size: number | null;
  used_by: string[];
  created: string;
  anonymous: boolean;
}

// ---------------- Software (apt) ----------------

export interface AptUpgrade {
  name: string;
  from: string;
  to: string;
  origin: string;
  security: boolean;
  held: boolean;
  deferred: string | null;
}

export interface AptHistory {
  date: string;
  command: string;
  user: string | null;
  upgraded: string[];
  installed: string[];
  removed: string[];
  error: string | null;
}

export interface AptStatus {
  last_refresh: number | null;
  upgrades: AptUpgrade[];
  autoremove: string[];
  unattended: { installed: boolean; enabled: boolean; last_run: number | null };
  history: AptHistory[];
  error: string | null;
}

export interface SoftwareJob {
  title: string;
  running: boolean;
  ok: boolean | null;
  started: number;
  log: string[];
}

export interface SoftwareOverview {
  os: string;
  kernel: string;
  apt: AptStatus;
  reboot: { packages: string[]; since: number | null } | null;
  job: SoftwareJob | null;
}

export interface UserAccount {
  name: string;
  uid: number;
  gid: number;
  primary_group: string;
  full_name: string;
  home: string;
  shell: string;
  login: boolean;
  groups: string[];
  has_password: boolean;
  disabled: boolean;
  samba: boolean | null;
  sm_role: 'admin' | 'viewer' | null;
  system: boolean;
}

export interface GroupInfo {
  name: string;
  gid: number;
  members: string[];
  primary_of: string[];
  system: boolean;
}

export interface UsersOverview {
  users: UserAccount[];
  groups: GroupInfo[];
  samba: boolean;
  me: string;
}

// ---------------- VMs (Incus) ----------------

export interface VmSnapshot {
  name: string;
  created: string;
}

export interface Vm {
  name: string;
  status: string;
  kind: string;
  description: string;
  image: string;
  cpus: string;
  memory: string;
  disk: string;
  memory_used: number;
  disk_used: number;
  addresses: string[];
  network: string;
  autostart: boolean;
  agent: boolean;
  created: string;
  snapshots: VmSnapshot[];
  pool: string;
}

export interface VmCreating {
  name: string;
  image: string;
  progress: string;
  error: string | null;
  started: number;
}

export interface VmPool {
  name: string;
  driver: string;
  source: string;
  total: number;
  used: number;
}

export interface VmNetwork {
  id: string;
  label: string;
  note: string;
}

export interface VmImage {
  alias: string;
  os: string;
  release: string;
  description: string;
  size: number;
}

export interface VmOverview {
  installed: boolean;
  running: boolean;
  initialized: boolean;
  kvm: boolean;
  version: string;
  job: SoftwareJob | null;
  instances: Vm[];
  creating: VmCreating[];
  pools: VmPool[];
  networks: VmNetwork[];
  docker: boolean;
  host_cpus: number;
  host_memory: number;
  error: string | null;
}

export interface Proc {
  pid: number;
  ppid: number;
  user: string;
  name: string;
  cmd: string;
  state: string;
  threads: number;
  nice: number;
  /** Share of the whole machine, 0–100. */
  cpu: number;
  /** Resident memory: every shared page counted in full. */
  mem: number;
  /** Real usage: shared pages split between the processes using them (0 = unknown). */
  pss: number;
  read_bps: number;
  write_bps: number;
  started: number;
  start_time: number;
  kernel: boolean;
  group: string;
  group_kind: '' | 'service' | 'container' | 'vm' | 'session' | 'user';
  /** The cgroup of what it belongs to; empty when it belongs to nothing. */
  unit: string;
  /** What it is listed under (usually `unit`; a user manager can be listed under the service that started it). */
  owner: string;
}

export interface ProcOverview {
  procs: Proc[];
  cpus: number;
  mem_total: number;
  threads: number;
  load: [number, number, number];
}

export interface ProcSocket {
  proto: string;
  local: string;
  remote: string;
  state: string;
  /** The process holding it. */
  pid: number;
  name: string;
}

export interface ProcDetail {
  proc: Proc;
  cmdline: string[];
  exe: string;
  cwd: string;
  cgroup: string;
  virt: number;
  swap: number;
  read_total: number;
  write_total: number;
  fd_count: number;
  files: string[];
  sockets: ProcSocket[];
  other_fds: number;
  children: number;
}

export interface FsEntry {
  name: string;
  type: 'dir' | 'file' | 'link' | 'other';
  size: number;
  mtime: number;
  mode: number;
  user: string;
  group: string;
  target: string;
  target_dir: boolean;
}

export interface FsListing {
  path: string;
  entries: FsEntry[];
  truncated: number;
  mount: string;
}

export interface FsPlace {
  type: 'mount' | 'share' | 'home';
  name: string;
  path: string;
  detail: string;
  total: number;
  free: number;
}

export interface FsInfo {
  path: string;
  entry: FsEntry;
  uid: number;
  gid: number;
  files: number;
  dirs: number;
  total: number;
  partial: boolean;
  mount: string;
}

export interface FsConflict {
  source: string;
  dest: string;
  src_dir: boolean;
  src_size: number;
  src_mtime: number;
  dst_dir: boolean;
  dst_size: number;
  dst_mtime: number;
}

export interface FsJob {
  id: number;
  op: 'copy' | 'move';
  sources: string[];
  dest: string;
  skip_identical: boolean;
  state: 'planning' | 'running' | 'paused' | 'conflict' | 'done' | 'failed' | 'stopped' | 'interrupted';
  total_bytes: number;
  done_bytes: number;
  total_files: number;
  done_files: number;
  skipped: number;
  current: string;
  current_top: string;
  top_done: number;
  top_total: number;
  errors: string[];
  conflict: FsConflict | null;
  started: number;
  finished: number;
}

/** A master process and everything it started, shown as one line (built in the UI). */
export interface ProcGroup {
  /** "u:<cgroup>", "t:<pid of the tree's root>" or "kernel". */
  key: string;
  /** The main process. */
  p: Proc;
  /** The cgroups the group's actions apply to (none: act on the process tree). */
  units: string[];
  title: string;
  /** Everything under the master, busiest first. `mem` is the real combined usage. */
  members: Proc[];
  count: number;
  cpu: number;
  mem: number;
  io: number;
  read_bps: number;
  write_bps: number;
  group: string;
  group_kind: string;
  kernel: boolean;
}

// ---------- security ----------

export interface SecSource {
  id: string;
  label: string;
  present: boolean;
  failures: number;
  ips: number;
  note: string | null;
}

export interface SecEvent {
  t: number;
  source: string;
  kind: 'fail' | 'invalid_user' | 'probe' | 'success' | 'blocked' | 'ban' | 'unban';
  ip: string | null;
  user: string | null;
  detail: string;
  /** On a login: failed attempts from its address in the hour before it. */
  failures?: number;
}

export interface Offender {
  ip: string;
  failures: number;
  sources: string[];
  users: string[];
  first: number;
  last: number;
  succeeded: boolean;
  local: boolean;
  banned: string[];
}

export interface SecCheck {
  id: string;
  level: 'ok' | 'warn' | 'bad';
  title: string;
  detail: string;
}

export interface Jail {
  name: string;
  description: string;
  managed: boolean;
  failed_now: number;
  failed_total: number;
  banned_now: number;
  banned_total: number;
  banned: string[];
  maxretry: number;
  findtime: number;
  bantime: number;
}

export interface Fail2ban {
  installed: boolean;
  running: boolean;
  version: string | null;
  jails: Jail[];
  available: { name: string; description: string }[];
  ignore: string[];
  networks: string[];
  history: SecEvent[];
  error: string | null;
  job: SoftwareJob | null;
}

export interface SecurityOverview {
  hours: number;
  scanned: number;
  sources: SecSource[];
  buckets: { t: number; counts: number[] }[];
  bucket_secs: number;
  offenders: Offender[];
  events: SecEvent[];
  logins: SecEvent[];
  checks: SecCheck[];
  fail2ban: Fail2ban;
}

export interface WgTunnelSettings {
  endpoint: string;
  port: number;
  dns: string[];
  lan: string[];
  pool_v4: string;
  pool_v6: string;
}

export interface WgPeer {
  public_key: string;
  name: string | null;
  allowed_ips: string[];
  endpoint: string | null;
  handshake: number;
  rx: number;
  tx: number;
  keepalive: number | null;
  has_config: boolean;
  full_tunnel: boolean | null;
  config_changed: boolean;
}

export interface WgTunnel {
  name: string;
  up: boolean;
  enabled: boolean;
  public_key: string;
  listen_port: number | null;
  addresses: string[];
  nat_v4: boolean;
  nat_v6: boolean;
  settings: WgTunnelSettings;
  peers: WgPeer[];
  warnings: string[];
  v4_only_configs: number;
}

export interface WgNewTunnel {
  name: string;
  port: number;
  address_v4: string;
  address_v6: string;
  out_iface: string;
  nat_v4: boolean;
  endpoint: string;
  dns: string[];
}

export interface WgOverview {
  installed: boolean;
  tunnels: WgTunnel[];
  new_tunnel: WgNewTunnel;
  forward_v4: boolean;
  forward_v6: boolean;
  job: SoftwareJob | null;
}

export interface WgClientConfig {
  name: string;
  config: string;
  qr_svg: string;
}

export interface IceUnit {
  role: string;
  unit: string;
  active: string;
  sub: string;
  since: number;
  restarts: number;
  enabled: string;
}

export interface IceChain {
  height: number;
  target: number;
  stage: string;
  synced: boolean;
  finalized: number;
  round: number;
  seats: number;
  chain_id: number;
  genesis_ok: boolean;
  block_time: number;
  software_version: string;
  protocol_version: number;
  /** An activation this Heartwood doesn't know; upgrade_required = the relay holds until it's updated. */
  unknown_activation?: { height: number; protocol_version: number; seats: number; of: number; quorum: number; upgrade_required: boolean } | null;
}

export interface IceValidator {
  name: string;
  status: string;
  rank: number;
  seated: boolean;
  eligible: boolean | null;
  jailed: string | null;
  vote_weight: string;
  voters: number;
  registration_height: number;
  consensus_key: string;
  key_match: boolean | null;
  produced_30d: number | null;
  missed_30d: number | null;
  reliability_note: string;
}

export interface IceDoctor {
  at: number;
  code: number;
  summary: string;
  lines: string[];
}

export interface IceNode {
  user: string;
  network: string;
  role: string;
  address: string;
  binary: boolean;
  version: string;
  linger: boolean;
  node_key: boolean;
  consensus_key: boolean;
  forger_config: boolean;
  signing_record: string;
  /** The forger's unit: '' (not installed) | 'never-signed' (from a first start) | 'installed'. */
  forger_service?: string;
  units: IceUnit[];
  chain: IceChain | null;
  chain_error: string;
  peers_in: number;
  peers_out: number;
  cpu: number;
  mem: number;
  data_size: number | null;
  disk_free: number;
  disk_total: number;
  validator: IceValidator | null;
  validator_error: string;
  doctor: IceDoctor | null;
  forger_relays: string[];
  /** P2P port in ufw: open | closed | inactive | none. */
  firewall: string;
  p2p_port: number;
  /** root-control's version for the account ("" = not installed). */
  tool?: string;
  /** That root-control has `restart safe`. */
  safe_restart?: boolean;
  /** `root-control update`, checked in the background. */
  updates?: IceUpdates | null;
  /** Parts whose last values are too old to judge: doctor. */
  updating: string[];
}

export interface IceStep {
  title: string;
  /** running | done | warn | failed */
  state: string;
}

export interface IceJob {
  user: string;
  network: string;
  title: string;
  args: string[];
  running: boolean;
  ok: boolean | null;
  exit: number | null;
  started: number;
  steps: IceStep[];
  log: string[];
}

export interface IceLogLine {
  t: number;
  role: string;
  msg: string;
}

export interface IceOverview {
  networks: string[];
  accounts: string[];
  missing_tools: string[];
  nodes: IceNode[];
  job: SoftwareJob | null;
  /** Accounts with root-control installed (~/root-control). */
  tool_users?: string[];
  jobs: IceJob[];
  tbw?: IceTbw[];
}

/** root-tbw under one account. Amounts are base-unit strings (18 decimals), times unix ms. */
export interface IceTbw {
  user: string;
  service: string;
  active: string;
  since: number;
  restarts: number;
  error: string;
  read_at: number;
  /** The status is too old to judge: a new read is on its way. */
  updating: boolean;
  status: IceTbwStatus | null;
  version: string;
  latest: string;
  update: boolean;
  update_at: number;
  update_error: string;
  config: IceTbwSettings | null;
}

export interface IceTbwSettings {
  api: string;
  name: string;
  enabled: boolean;
  memo: string;
  keep_address: string;
  /** Sweep the validator account to the keep address on every payout (root-tbw 0.1.4+). */
  sweep: boolean;
  /** Extra minutes after the interval's last block is final (root-tbw 0.1.5+). */
  delay_minutes: number;
  min_amount: string;
  max_fee: string;
  /** The secret file holds a phrase (never sent). */
  phrase: boolean;
}

export interface IceTbwStatus {
  version: string;
  validator: { name: string; address: string; network: string; chain_id: number };
  live: boolean;
  running: boolean;
  indexed: { height: number | null; at: number | null };
  terms: { share_bp: number; days: number; payout: string; interval_start: number; interval_end: number; window_end: number } | null;
  pending_terms: { share_bp: number; days: number; payout: string; effective: number } | null;
  last_check: { at: number; changes: number } | null;
  settling: number;
  short_or_late: number;
  in_flight: number;
  blocks: { count: number; scanned_height: number | null; since_height?: number | null; in_interval: number; interval_payout: string; recent: { height: number; at: number; round: number; reward: string; fee: string; payout: string; share_bp?: number; voters?: string | null; kept?: string | null }[] };
  intervals: { start: number; end: number; share_bp: number; days: number; status: string; pool: string; owed: string; expected: string; credited: string; voters: number; rounds: number; note: string | null }[];
  paid: { count: number; total: string; fees: string; failed: number; pending: number };
  payouts: { id: number; at: number; mode: string; status: string; intervals: number[]; total: string; fees: string; voters: number }[];
  last_payout?: { at: number; height: number | null } | null;
  /** root-tbw 0.1.8 on: sweep applies; sweep_now is all that would go to the keep address, keep included. */
  sweep?: boolean | null;
  sweep_now?: string | null;
  sweep_now_at?: number | null;
}

export interface IceVersion {
  installed: string;
  available: string;
  /** current | update | unknown | other (then note says why) */
  state: string;
  note: string;
}

export interface IceUpdates {
  at: number;
  tool: IceVersion;
  heartwood: IceVersion;
  error: string;
}

/** Server Manager itself: running version and, for a GitHub release install, the newest release. */
export interface SelfUpdate {
  version: string;
  /** The release tag it was built as ("" = a source build). */
  release: string;
  channel: string;
  latest: string;
  latest_url: string;
  published: number;
  available: boolean;
  checked: number;
  error: string;
  job: SoftwareJob | null;
  /** A release the last install put in place that isn't the one running (agent not restarted). */
  installed_not_running?: string;
}

// ---------- Mainsail (core-control, ark-tbw) ----------

export interface MsOverview {
  accounts: string[];
  nodes: MsNode[];
  jobs: IceJob[];
  tbw: MsTbw[];
  job: SoftwareJob | null;
  /** null where ark-gateway isn't installed for Mainsail. */
  gateway: MsGateway | null;
}

export interface MsGateway {
  status: MsGatewayStatus | null;
  error: string;
  /** The status is too old to judge: a new read is on its way. */
  updating: boolean;
  latest: string;
  update: boolean;
  update_at: number;
  update_error: string;
}

/** `ark-gateway status --json`: times are Unix ms, null is what it doesn't know. */
export interface MsGatewayStatus {
  ok: boolean;
  problems: string[];
  version: string | null;
  installed: string;
  listen: string;
  service: { state: string; started: number | null; restarts: number | null; memory_bytes: number | null };
  block: { number: number | null; age_s: number | null; lag_ms: number | null; round: number | null };
  source: { last: string | null; pushed: number | null; polled: number | null };
  history: { from: number | null; since: number | null; keep_days: number | null; db_bytes: number | null };
  streams: { open: number | null; peak: number | null; max: number | null };
  recent: { number: number | null; at: number | null; proposer: string | null; username: string | null; transactions: number | null }[];
}

export interface MsConsensus {
  round: number;
  round_block: number;
  round_size?: number;
  blocks: number;
  first_try: number;
  missed: number;
  block_time_ms: number;
  in_round: boolean | null;
  produced: number;
  error: string;
}

export interface MsNode {
  user: string;
  network: string;
  chain_id: number;
  tool: boolean;
  tool_version: string;
  tool_branch: string;
  pm2: boolean;
  process: { status: string; pid: number; since: number; restarts: number; memory: number; cpu: number; version: string } | null;
  /** pm2's first list hasn't come back yet. */
  checking?: boolean;
  height: number | null;
  height_error: string;
  net_height: number | null;
  p2p_port: number;
  txpool_port?: number;
  peer_shortage?: number;
  peers_in: number;
  peers_out: number;
  secret: boolean;
  node_key: string;
  tbw_mismatch: string;
  consensus: MsConsensus | null;
  data_size: number | null;
  disk_free: number;
  disk_total: number;
  validator_name: string;
  validator_source: string;
  validator: MsValidator | null;
  validator_error: string;
  updates: { tool: IceVersion; core: IceVersion; at: number; error: string } | null;
  checks: { level: string; text: string }[];
  /** Parts whose last values are too old to judge: process, sync, validator, consensus. */
  updating: string[];
}

export interface MsValidator {
  name: string;
  address: string;
  public_key: string;
  rank: number | null;
  resigned: boolean;
  votes: string;
  balance: string;
  forged: string;
  voters: number;
  produced: number;
  last_block: number | null;
  last_block_at: number | null;
  active: number;
}

export interface MsTbw {
  user: string;
  service: string;
  active: string;
  since: number;
  restarts: number;
  error: string;
  read_at: number;
  /** The status is too old to judge: a new read is on its way. */
  updating: boolean;
  status: ArkTbwStatus | null;
  version: string;
  latest: string;
  latest_tag: string;
  update: boolean;
  update_at: number;
  update_error: string;
  config: ArkTbwSettings | null;
}

export interface ArkTbwSettings {
  api: string;
  name: string;
  enabled: boolean;
  memo: string;
  keep_address: string;
  every_blocks: number;
  min_amount: string;
  max_fee: string;
  share: string;
  passphrase: boolean;
  /** [payout] sweep: live payouts also send the validator wallet's surplus to the keep address. */
  sweep: boolean;
  /** [share] include_self (read only): sweep can't go with it. */
  include_self: boolean;
  /** The installed ark-tbw has the sweep option (read only). */
  can_sweep: boolean;
}

export interface ArkTbwStatus {
  version: string;
  chain: string;
  symbol: string;
  decimals: number;
  validator: { name: string; address: string; network: string; chain_id: number };
  live: boolean;
  running: boolean;
  indexed: { height: number | null; at: number | null };
  terms: { share_bp: number; keep_bp: number; keep_address: string | null; share_fees: boolean; every_blocks: number | null; at: string[]; min_amount: string; sweep?: boolean | null; sweep_now?: string | null; sweep_now_at?: number | null } | null;
  pending_terms: { share_bp: number; from_height: number }[];
  next_payout: { own_blocks: number; blocks_left: number | null; at: number | null } | null;
  last_payout: { height: number; at: number } | null;
  last_check: { at: number; changes: number } | null;
  settling: number;
  in_flight: number;
  voters: number;
  blocked: number;
  unpaid: { voters: string; keep: string } | null;
  blocks: { count: number; since_height: number | null; recent: { height: number; at: number; reward: string; fee: string; share_bp: number; voters: number; payout: string; kept: string }[] };
  periods: { status: string; from_height: number; to_height: number | null; start: number | null; end: number | null; mode: string | null; payout_id: number | null; blocks: number; expected: string; own?: string | null; paid: string; voters: number }[];
  paid: { count: number; total: string; fees: string; failed: number; pending: number };
  payouts: { id: number; at: number; height: number; mode: string; status: string; reason: string; voters: number; total: string; to_voters: string; own?: string | null; fees: string; sweep?: string | null }[];
}

// ---------- ARK Core v3 (core-control, core3-tbw) ----------

export interface ArkOverview {
  accounts: string[];
  nodes: ArkNode[];
  jobs: IceJob[];
  tbw: C3Tbw[];
  /** An ark-gateway command that runs or just ran. */
  job: SoftwareJob | null;
  /** null where ark-gateway isn't installed for Core. */
  gateway: MsGateway | null;
}

export interface ArkNode {
  user: string;
  network: string;
  tool: boolean;
  tool_version: string;
  tool_branch: string;
  core_version: string;
  pm2: boolean;
  relay: MsProcess | null;
  forger: MsProcess | null;
  checking: boolean;
  height: number | null;
  synced: boolean | null;
  height_error: string;
  net_height: number | null;
  p2p_port: number;
  api_port: number;
  peers_in: number;
  peers_out: number;
  secret: boolean;
  node_key: string;
  data_size: number | null;
  disk_free: number;
  disk_total: number;
  validator_name: string;
  /** node | core3-tbw | page | '' */
  validator_source: string;
  /** Amounts in arktoshi. */
  validator: MsValidator | null;
  validator_error: string;
  updates: MsUpdates | null;
  tbw_mismatch: string;
  /** missed = empty slots; first_try = blocks forged in the slot after the one before. */
  consensus: MsConsensus | null;
  checks: MsCheck[];
  /** Parts whose last values are too old to judge: process, sync, validator, consensus. */
  updating: string[];
}

export interface C3Tbw {
  user: string;
  dir: string;
  tbw: MsProcess | null;
  pay: MsProcess | null;
  config: C3TbwConfig | null;
  status: C3TbwStatus | null;
  /** Payouts as sent on the chain (tbw.db keeps only part of them). */
  paid: C3Paid | null;
  paid_error: string;
  read_at: number;
  /** The status is too old to judge: a new read is on its way. */
  updating: boolean;
  paid_updating: boolean;
  error: string;
}

export interface C3Paid {
  runs: C3TbwStatus['runs'];
  days: number;
  run_count: number;
  to_voters: string;
  kept: string;
  voters_last: number;
  top: { address: string; last: string; period: string }[];
}

export interface C3TbwConfig {
  network: string;
  delegate: string;
  message: string;
  voter_share: string;
  voter_cap: string;
  voter_min: string;
  whitelist: boolean;
  blacklist: boolean;
  interval: number;
  multi: boolean;
  /** [percent of the reward, address]; the first also gets the fees. */
  keep: [string, string][];
  donate: string | null;
  exchange: boolean;
  start_block: number;
  passphrase: boolean;
}

/** Amounts are arktoshi strings, times unix ms. */
export interface C3TbwStatus {
  stored: number;
  processed: number;
  since_height: number | null;
  last_height: number | null;
  last_at: number | null;
  recent: { height: number; at: number; reward: string; fee: string; processed: boolean }[];
  voters: number;
  voters_unpaid: number;
  unpaid: string;
  paid: string;
  keep_unpaid: string;
  keep_paid: string;
  top: { address: string; unpaid: string; paid: string; share: number }[];
  staged: number;
  staged_total: string;
  runs: { at: number; payments: number; txs: number; total: string; kept: string }[];
  run_count: number;
  tx_total: string;
}

export type MsProcess = NonNullable<MsNode['process']>;
export type MsUpdates = NonNullable<MsNode['updates']>;
export type MsCheck = MsNode['checks'][number];
