/**
 * Asks the Terminal page for a new tab from elsewhere (e.g. a VM's Shell
 * button). The page takes the requests when it is shown.
 */
export type TermRequest = { vm: string };

export const termRequests: TermRequest[] = $state([]);

/** Open a root shell in a VM as a new Terminal tab, and go there. */
export function openVmShell(vm: string) {
  termRequests.push({ vm });
  location.hash = '#/terminal';
}
