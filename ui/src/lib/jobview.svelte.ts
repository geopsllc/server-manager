/** A background job shown in a pop-up (JobPopup) with a button to reopen it (JobChip),
 * in place of a tile on the page. */

/** What the pages' jobs have in common (SoftwareJob, the Docker install). */
export interface JobLike {
  title?: string;
  running: boolean;
  ok: boolean | null;
  /** Unix seconds. */
  started?: number;
  log: string[];
}

export class JobView {
  /** The pop-up is open. */
  open = $state(false);
  /** A start is on its way: an older job isn't shown in its place. */
  pending = $state(false);
  /** A job was started from this page. */
  mine = $state(false);
  /** The finished job last closed (its start time), so its button goes away. */
  seen = $state<number | null>(null);

  /** Before posting an action that starts a job. */
  starting() {
    this.open = true;
    this.pending = true;
    this.mine = true;
  }
  /** The action was accepted (and the page reloaded). */
  started() {
    this.pending = false;
  }
  /** The action was refused: nothing to show. */
  refused() {
    this.open = false;
    this.pending = false;
  }
  show() {
    this.open = true;
    this.pending = false;
  }
  close(job: JobLike | null | undefined) {
    if (job && !job.running) this.seen = job.started ?? 0;
    this.open = false;
  }
  /** The job the pop-up shows. */
  shown<J extends JobLike>(job: J | null | undefined): J | undefined {
    return this.pending ? undefined : (job ?? undefined);
  }
  /** Whether the reopen button shows: while it runs, and after it ends until it's been seen
   * (a failure from before this visit too). */
  chip(job: JobLike | null | undefined): boolean {
    if (!job) return false;
    if (job.running) return true;
    return this.seen !== (job.started ?? 0) && (job.ok === false || this.mine);
  }
}
