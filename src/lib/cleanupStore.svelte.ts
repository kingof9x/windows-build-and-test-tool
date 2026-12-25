// Dev tools the app installed, and cleaning up (one project, or one tool).
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { workspaces, type Workspace } from "./workspaces.svelte";

export type InstalledTool = {
  winget_id: string;
  name: string;
  installed_at: number;
  used_by: string[];
};

export type LeftoverPreview = { path: string; size_bytes: number; existed_before: boolean };
export type ToolPreview = {
  winget_id: string;
  name: string;
  remove: boolean;
  reason: string;
  before_uninstall: string[];
  leftovers: LeftoverPreview[];
};
export type Preview = { downloads: Workspace[]; shared_bytes: number; tools: ToolPreview[] };
export type Report = { all_ok: boolean; lines: { ok: boolean; text: string }[] };

/**
 * What is being cleaned up: a project ("owner/name"), only the dev tools that project
 * uses (toolsOnly), or one tool (winget id).
 */
export type Scope = { repo: string; toolsOnly?: boolean } | { tool: string };
export const scopeKey = (scope: Scope) =>
  "repo" in scope
    ? `${scope.toolsOnly ? "repo-tools" : "repo"}:${scope.repo}`
    : `tool:${scope.tool}`;

type Session = {
  key: string;
  scope: Scope;
  preview: Preview | null;
  /** Ticked tools (winget ids) and leftover folders (paths). */
  tools: Record<string, boolean>;
  leftovers: Record<string, boolean>;
  running: boolean;
  log: string[];
  report: Report | null;
  error: string;
};

class Cleanup {
  tools = $state<InstalledTool[]>([]);
  loadError = $state("");
  /** The cleanup being previewed or run. Only one at a time. */
  session = $state<Session | null>(null);

  async load() {
    try {
      this.tools = await invoke<InstalledTool[]>("installed_tools");
      this.loadError = "";
    } catch (e) {
      this.loadError = String(e);
    }
  }

  private args(scope: Scope) {
    return "repo" in scope
      ? { repo: scope.repo, tool: null, toolsOnly: !!scope.toolsOnly }
      : { repo: null, tool: scope.tool, toolsOnly: false };
  }

  /** Opens the "here is what would happen" panel. Nothing is removed yet. */
  async open(scope: Scope) {
    if (this.session?.running) return;
    const session: Session = {
      key: scopeKey(scope),
      scope,
      preview: null,
      tools: {},
      leftovers: {},
      running: false,
      log: [],
      report: null,
      error: "",
    };
    this.session = session;
    try {
      const preview = await invoke<Preview>("cleanup_preview", this.args(scope));
      if (this.session?.key !== session.key) return;
      this.session.preview = preview;
      for (const tool of preview.tools) {
        if (!tool.remove) continue;
        this.session.tools[tool.winget_id] = true;
        // Folders that were there before the app installed the tool start unticked.
        for (const l of tool.leftovers) this.session.leftovers[l.path] = !l.existed_before;
      }
    } catch (e) {
      if (this.session?.key === session.key) this.session.error = String(e);
    }
  }

  close() {
    if (!this.session?.running) this.session = null;
  }

  async run() {
    const s = this.session;
    if (!s || !s.preview || s.running) return;
    s.running = true;
    s.error = "";
    s.log = [];
    const ticked = (map: Record<string, boolean>) => Object.keys(map).filter((k) => map[k]);
    try {
      s.report = await invoke<Report>("cleanup_run", {
        ...this.args(s.scope),
        tools: ticked(s.tools),
        // Only folders of tools that are themselves ticked.
        leftovers: s.preview.tools
          .filter((t) => s.tools[t.winget_id])
          .flatMap((t) => t.leftovers.map((l) => l.path))
          .filter((path) => s.leftovers[path]),
      });
    } catch (e) {
      s.error = String(e);
    } finally {
      s.running = false;
      await Promise.all([this.load(), workspaces.load()]);
    }
  }

  /** Call once at startup. Returns a function that stops listening. */
  start() {
    this.load();
    const stop = listen<string>("cleanup-log", ({ payload }) => {
      const s = this.session;
      if (!s?.running) return;
      s.log.push(payload);
      if (s.log.length > 2000) s.log.splice(0, s.log.length - 2000);
    });
    return () => {
      stop.then((off) => off());
    };
  }
}

export const cleanup = new Cleanup();
