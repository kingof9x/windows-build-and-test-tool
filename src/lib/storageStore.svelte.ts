// Build artifacts stored on GitHub, per repo. Kept here so the list survives switching screens.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type RepoUsage = {
  repo: string;
  count: number;
  size_bytes: number;
  oldest_secs: number;
  newest_secs: number;
  error: string | null;
};
export type Artifact = {
  id: number;
  name: string;
  size_bytes: number;
  created_secs: number;
  expired: boolean;
  branch: string | null;
};
export type DeleteReport = { deleted: number; freed_bytes: number; failed: string[] };

/** The artifacts a delete would remove. Mirrors the rule the app applies when deleting. */
export function selectForDelete(artifacts: Artifact[], olderThanDays: number | null, nowSecs: number) {
  const live = artifacts.filter((a) => !a.expired);
  if (olderThanDays === null) return live;
  const cutoff = nowSecs - olderThanDays * 86400;
  return live.filter((a) => a.created_secs > 0 && a.created_secs <= cutoff);
}

class Storage {
  usage = $state<RepoUsage[]>([]);
  scanned = $state(false);
  scanning = $state(false);
  /** Repos checked so far, and how many there are, while scanning. */
  progress = $state({ done: 0, total: 0 });
  error = $state("");

  /** The repo whose artifacts are listed, and its delete state. */
  openRepo = $state("");
  artifacts = $state<Artifact[]>([]);
  artifactsLoading = $state(false);
  deleting = $state("");
  report = $state<DeleteReport | null>(null);
  repoError = $state("");

  get totalBytes() {
    return this.usage.reduce((sum, u) => sum + u.size_bytes, 0);
  }

  async scan() {
    if (this.scanning) return;
    this.scanning = true;
    this.error = "";
    try {
      const repos = await invoke<{ full_name: string }[]>("github_list_repos");
      this.progress = { done: 0, total: repos.length };
      this.usage = await invoke<RepoUsage[]>("storage_scan", {
        repos: repos.map((r) => r.full_name),
      });
      this.scanned = true;
    } catch (e) {
      this.error = String(e);
    } finally {
      this.scanning = false;
    }
  }

  async open(repo: string) {
    this.openRepo = repo;
    this.artifacts = [];
    this.report = null;
    this.repoError = "";
    this.artifactsLoading = true;
    try {
      const found = await invoke<Artifact[]>("storage_artifacts", { repo });
      if (this.openRepo === repo) this.artifacts = found;
    } catch (e) {
      if (this.openRepo === repo) this.repoError = String(e);
    } finally {
      if (this.openRepo === repo) this.artifactsLoading = false;
    }
  }

  close() {
    if (!this.deleting) this.openRepo = "";
  }

  /** Deletes the open repo's artifacts: all of them, or only those at least this many days old. */
  async remove(olderThanDays: number | null) {
    const repo = this.openRepo;
    if (!repo || this.deleting) return;
    this.deleting = "Starting…";
    this.repoError = "";
    try {
      this.report = await invoke<DeleteReport>("storage_delete", { repo, olderThanDays });
      const left = await invoke<Artifact[]>("storage_artifacts", { repo });
      if (this.openRepo === repo) this.artifacts = left;
      // Update this repo's row without scanning everything again.
      const live = left.filter((a) => !a.expired);
      const row = this.usage.find((u) => u.repo === repo);
      if (row) {
        row.count = live.length;
        row.size_bytes = live.reduce((sum, a) => sum + a.size_bytes, 0);
      }
    } catch (e) {
      this.repoError = String(e);
    } finally {
      this.deleting = "";
    }
  }

  /** Call once at startup. Returns a function that stops listening. */
  start() {
    const scan = listen<string>("storage-progress", () => {
      if (this.scanning) this.progress.done++;
    });
    const del = listen<{ repo: string; done: number; total: number }>(
      "storage-delete-progress",
      ({ payload }) => {
        if (this.deleting && payload.repo === this.openRepo) {
          this.deleting = `Deleted ${payload.done} of ${payload.total}…`;
        }
      },
    );
    return () => {
      scan.then((off) => off());
      del.then((off) => off());
    };
  }
}

export const storage = new Storage();
