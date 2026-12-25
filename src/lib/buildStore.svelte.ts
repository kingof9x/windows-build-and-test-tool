// The running build (only one at a time) and the last result for each pull request.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Tool } from "./recipeStore.svelte";

export type ToolPlan = {
  tool: Tool;
  state: "installed" | "will_install" | "manual";
  /** When this app installed the tool itself (seconds since 1970); null if it didn't. */
  installed_by_app: number | null;
};
export type Step = {
  kind: "install" | "after_install" | "setup" | "build" | "test";
  label: string;
  command: string;
  tool: string | null;
  target: string | null;
  dir: string;
};
export type PartStatus = {
  id: string;
  running: boolean;
  /** What it has printed, for parts that run without a window of their own. */
  output: string[];
};

export type Plan = { tools: ToolPlan[]; steps: Step[] };

export type TargetResult = {
  id: string;
  name: string;
  outcome: "passed" | "failed" | "skipped" | "stopped";
  detail: string;
  tests_ran: boolean;
  /** The command that went wrong and what it printed, when one did. */
  failure?: Failure | null;
};
export type Failure = {
  step: string;
  command: string;
  folder: string;
  exit_code: number | null;
  /** Lines from where it first reported a problem, when that is above the last lines. */
  first_error?: string[];
  last_lines: string[];
};
export type BuildResult = {
  repo: string;
  number: number;
  head_sha: string;
  finished_at: number;
  all_passed: boolean;
  targets: TargetResult[];
};

export type StepStatus = "pending" | "running" | "ok" | "failed" | "skipped";

type BuildEvent =
  | { type: "step_started"; index: number }
  | { type: "step_finished"; index: number; ok: boolean }
  | { type: "step_skipped"; index: number; reason: string }
  | { type: "log"; index: number; line: string };

type Job = {
  repo: string;
  number: number;
  steps: Step[];
  statuses: StepStatus[];
  log: string[];
  running: boolean;
  stopping: boolean;
  error: string;
};

const MAX_LOG_LINES = 5000;
const key = (repo: string, number: number) => `${repo}#${number}`;

class Builds {
  job = $state<Job | null>(null);
  results = $state<Record<string, BuildResult | null>>({});

  get busy() {
    return !!this.job?.running;
  }
  jobFor(repo: string, number: number) {
    return this.job && this.job.repo === repo && this.job.number === number ? this.job : null;
  }
  resultFor(repo: string, number: number) {
    return this.results[key(repo, number)] ?? null;
  }

  plan(repo: string, number: number, targets: string[]) {
    return invoke<Plan>("build_plan", { repo, number, targets });
  }

  async loadResult(repo: string, number: number) {
    try {
      this.results[key(repo, number)] = await invoke<BuildResult | null>("build_last_result", {
        repo,
        number,
      });
    } catch {
      // No download or no result yet.
    }
  }

  /** With `clean`, earlier build leftovers and shared build output are deleted first. */
  async start(repo: string, number: number, targets: string[], clean = false) {
    if (this.busy) return;
    this.job = {
      repo,
      number,
      steps: [],
      statuses: [],
      log: [],
      running: true,
      stopping: false,
      error: "",
    };
    try {
      this.results[key(repo, number)] = await invoke<BuildResult>("build_start", {
        repo,
        number,
        targets,
        clean,
      });
    } catch (e) {
      if (this.job) this.job.error = String(e);
    } finally {
      if (this.job) {
        this.job.running = false;
        this.job.stopping = false;
      }
    }
  }

  async stop() {
    if (!this.job?.running) return;
    this.job.stopping = true;
    await invoke("build_stop");
  }

  /** The full log of the latest build, saved on disk. Null if there is none. */
  lastLog(repo: string, number: number) {
    return invoke<string | null>("build_last_log", { repo, number });
  }

  /** A plain-text report of one failed part, ready to paste to a person or an agent. */
  failureReport(repo: string, number: number, target: string) {
    return invoke<string>("build_failure_report", { repo, number, target });
  }

  /** Starts a part. For a website this waits until its page answers and returns the address. */
  runTarget(repo: string, number: number, target: string) {
    return invoke<{ url: string | null }>("target_run", { repo, number, target });
  }

  stopTarget(repo: string, number: number, target: string) {
    return invoke("target_stop", { repo, number, target });
  }

  /** The parts that Run it started: whether each still runs, and what it has printed. */
  partStatus(repo: string, number: number) {
    return invoke<PartStatus[]>("targets_status", { repo, number });
  }

  /** Call once at startup. Returns a function that stops listening. */
  start_listening() {
    const started = listen<{ repo: string; number: number; plan: Plan }>(
      "build-started",
      ({ payload }) => {
        const job = this.jobFor(payload.repo, payload.number);
        if (!job) return;
        job.steps = payload.plan.steps;
        job.statuses = payload.plan.steps.map(() => "pending");
      },
    );
    const progress = listen<{ repo: string; number: number; event: BuildEvent }>(
      "build-event",
      ({ payload }) => {
        const job = this.jobFor(payload.repo, payload.number);
        if (!job) return;
        const event = payload.event;
        if (event.type === "step_started") {
          job.statuses[event.index] = "running";
          job.log.push("", `── ${job.steps[event.index]?.label ?? "Step"} ──`);
        } else if (event.type === "step_finished") {
          job.statuses[event.index] = event.ok ? "ok" : "failed";
        } else if (event.type === "step_skipped") {
          job.statuses[event.index] = "skipped";
        } else {
          job.log.push(event.line);
          if (job.log.length > MAX_LOG_LINES) job.log.splice(0, job.log.length - MAX_LOG_LINES);
        }
      },
    );
    return () => {
      started.then((off) => off());
      progress.then((off) => off());
    };
  }
}

export const builds = new Builds();
