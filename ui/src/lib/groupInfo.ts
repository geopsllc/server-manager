/** What membership in well-known groups means, shown next to the checkboxes. */
export const GROUP_NOTES: Record<string, string> = {
  sudo: 'Administrator: can run anything as root, and manage this server here',
  'server-manager-admin': 'Can manage this server here (without sudo on the shell)',
  'server-manager-viewer': 'Can view this dashboard, read-only',
  docker: 'Can control Docker (effectively root)',
  sambashare: 'Can create Samba usershares',
  render: 'GPU access (transcoding)',
  video: 'Video devices and GPU',
  adm: 'Can read system logs',
  lpadmin: 'Can manage printers',
  plugdev: 'Removable devices',
  users: 'Common users group',
  libvirt: 'Can manage virtual machines',
  kvm: 'Can use KVM',
};

/** Groups worth offering even though they're system groups (GID < 1000). */
export const USEFUL_SYSTEM = new Set(Object.keys(GROUP_NOTES));
