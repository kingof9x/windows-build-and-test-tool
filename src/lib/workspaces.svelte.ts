// Downloaded pull requests, shared by the Projects and Environments screens.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Workspace = {
  repo: string;
  number: number;
  branch: string;
  head_sha: string;
  downloaded_at: number;
  /** True when this is the repo as it was right after the merge, not the pull request's branch. */
  after_merge?: boolean;
  /** True when it shares history and build output with the repo's other pull requests. */
  shared?: boolean;
  path: string;
  size_bytes: number;
};

/** What a repo's pull requests share on this computer. */
export type SharedUsage = { repo: string; history_bytes: number; build_bytes: number };

const key = (repo: string, number: number) => `${repo}#${number}`;

class Workspaces {
  all = $state<Workspace[]>([]);
  shared = $state<SharedUsage[]>([]);
  root = $state("");
  /** Status message per pull request while a download, update or removal is running. */
  busy = $state<Record<string, string>>({});
  errors = $state<Record<string, string>>({});
  loadError = $state("");

  get(repo: string, number: number) {
    return this.all.find((w) => w.repo === repo && w.number === number);
  }
  busyMessage(repo: string, number: number) {
    return this.busy[key(repo, number)] ?? "";
  }
  error(repo: string, number: number) {
    return this.errors[key(repo, number)] ?? "";
  }

  async load() {
    try {
      this.root = await invoke<string>("workspace_root_path");
      this.all = await invoke<Workspace[]>("workspace_list");
      this.shared = await invoke<SharedUsage[]>("shared_usage");
      this.loadError = "";
    } catch (e) {
      this.loadError = String(e);
    }
  }

  private async run(repo: string, number: number, message: string, work: () => Promise<void>) {
    const k = key(repo, number);
    if (this.busy[k]) return;
    this.busy[k] = message;
    delete this.errors[k];
    try {
      await work();
    } catch (e) {
      this.errors[k] = String(e);
    } finally {
      delete this.busy[k];
      await this.load();
    }
  }

  download(repo: string, number: number) {
    return this.run(repo, number, "Starting…", async () => {
      await invoke("workspace_download", { repo, number });
    });
  }

  remove(repo: string, number: number) {
    return this.run(repo, number, "Removing…", async () => {
      await invoke("workspace_remove", { repo, number });
    });
  }

  /** Removes a repo's shared files and returns a sentence saying what went. */
  async removeShared(repo: string): Promise<string> {
    try {
      return await invoke<string>("shared_remove", { repo });
    } finally {
      await this.load();
    }
  }

  async openFolder(repo: string, number: number) {
    try {
      await invoke("workspace_open_folder", { repo, number });
    } catch (e) {
      this.errors[key(repo, number)] = String(e);
    }
  }

  /** Call once at startup. Returns a function that stops listening. */
  start() {
    this.load();
    const stop = listen<{ repo: string; number: number; message: string }>(
      "download-progress",
      ({ payload }) => {
        const k = key(payload.repo, payload.number);
        if (this.busy[k]) this.busy[k] = payload.message;
      },
    );
    return () => {
      stop.then((off) => off());
    };
  }
}

export const workspaces = new Workspaces();

export function formatSize(bytes: number): string {
  const units = ["bytes", "KB", "MB", "GB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit++;
  }
  return `${unit === 0 || value >= 100 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}
