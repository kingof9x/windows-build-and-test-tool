<script lang="ts">
  // Choose which parts to build, see what will be installed, run it, and watch the log.
  import { invoke } from "@tauri-apps/api/core";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { builds, type PartStatus, type Plan } from "./buildStore.svelte";
  import type { Recipe } from "./recipeStore.svelte";
  import { timeAgo } from "./time";
  import { finishedWords, liveState } from "./prState";
  import { workspaces } from "./workspaces.svelte";

  let { repo, number, recipe }: { repo: string; number: number; recipe: Recipe } = $props();

  const storageKey = $derived(`prtt-parts:${recipe.id}`);

  function initialSelection(): string[] {
    try {
      const saved = JSON.parse(localStorage.getItem(`prtt-parts:${recipe.id}`) ?? "null");
      if (Array.isArray(saved)) {
        const known = saved.filter((id) => recipe.targets.some((t) => t.id === id));
        if (known.length) return known;
      }
    } catch {
      // Fall through to the recipe's defaults.
    }
    const defaults = recipe.targets.filter((t) => t.default).map((t) => t.id);
    return defaults.length ? defaults : recipe.targets.map((t) => t.id);
  }

  let selected = $state<string[]>(initialSelection());
  /** Ticked for one build at a time: start from nothing instead of reusing earlier work. */
  let cleanBuild = $state(false);
  /** Said when the pull request being built turned out not to be open any more. */
  let staleNotice = $state("");

  /** Starts the build, and says so if the pull request has been merged or closed meanwhile. */
  function startBuild() {
    staleNotice = "";
    builds.start(repo, number, chosen, cleanBuild);
    cleanBuild = false;
    // Asked alongside the build, not before it: building a finished pull request is allowed.
    liveState(repo, number).then((state) => {
      if (state && state !== "open") {
        staleNotice = `${finishedWords(state)} The build is of the files downloaded here.`;
      }
    });
  }
  /** Parts whose folder exists in this pull request. Null until checked. */
  let present = $state<string[] | null>(null);
  /** The ticked parts that can actually be built here. */
  const chosen = $derived(selected.filter((id) => present === null || present.includes(id)));
  let plan = $state<Plan | null>(null);
  let planError = $state("");
  let checking = $state(false);
  let runError = $state("");
  let logBox = $state<HTMLElement | null>(null);
  let showLog = $state(true);

  /** Which Copy button was just used ("build" or a part's id), to show "Copied" for a moment. */
  let copied = $state("");
  async function copyText(what: string, lines: string[]) {
    runError = "";
    try {
      await navigator.clipboard.writeText(lines.join("\n"));
      copied = what;
      setTimeout(() => {
        if (copied === what) copied = "";
      }, 2000);
    } catch (e) {
      runError = `Could not copy: ${e}`;
    }
  }

  const job = $derived(builds.jobFor(repo, number));
  const result = $derived(builds.resultFor(repo, number));
  const ws = $derived(workspaces.get(repo, number));
  const toInstall = $derived(plan?.tools.filter((t) => t.state === "will_install") ?? []);
  const outdatedResult = $derived(!!result && !!ws && result.head_sha !== ws.head_sha);

  function toggle(id: string) {
    selected = selected.includes(id) ? selected.filter((s) => s !== id) : [...selected, id];
    localStorage.setItem(storageKey, JSON.stringify(selected));
  }

  // A recipe can list parts that this pull request doesn't contain (for example a folder
  // that only exists on another branch). Check again after the download is updated.
  $effect(() => {
    void ws?.head_sha;
    const [forRepo, forNumber] = [repo, number];
    invoke<string[]>("build_parts_present", { repo: forRepo, number: forNumber })
      .then((found) => {
        if (forRepo === repo && forNumber === number) present = found;
      })
      .catch(() => (present = null));
  });

  // Re-check the tools whenever the ticked parts change, and after a build finishes.
  $effect(() => {
    const targets = [...chosen];
    void job?.running;
    if (targets.length === 0) {
      plan = null;
      planError = "";
      return;
    }
    if (job?.running) return;
    checking = true;
    builds
      .plan(repo, number, targets)
      .then((found) => {
        if (targets.join() === chosen.join()) {
          plan = found;
          planError = "";
        }
      })
      .catch((e) => (planError = String(e)))
      .finally(() => (checking = false));
  });

  $effect(() => {
    builds.loadResult(repo, number);
  });

  // Keep the newest log lines in view.
  $effect(() => {
    void job?.log.length;
    if (logBox) logBox.scrollTop = logBox.scrollHeight;
  });

  /** The latest build's full log, read from disk when asked for. */
  let savedLog = $state<string | null>(null);
  let showSavedLog = $state(false);
  // A new build, or a different pull request, makes the loaded log out of date.
  $effect(() => {
    void result?.finished_at;
    void repo;
    void number;
    savedLog = null;
    showSavedLog = false;
  });

  async function loadSavedLog(): Promise<string | null> {
    if (savedLog === null) {
      try {
        savedLog = await builds.lastLog(repo, number);
      } catch (e) {
        runError = String(e);
      }
    }
    return savedLog;
  }

  async function toggleSavedLog() {
    if (!showSavedLog && (await loadSavedLog()) === null) {
      runError = "No log was saved for this build. Logs are kept from now on: build again to get one.";
      return;
    }
    showSavedLog = !showSavedLog;
  }

  async function copySavedLog() {
    const log = await loadSavedLog();
    if (log === null) {
      runError = "No log was saved for this build. Logs are kept from now on: build again to get one.";
      return;
    }
    await copyText("saved-log", [log]);
  }

  async function copyReport(target: string) {
    runError = "";
    try {
      await copyText(`report:${target}`, [await builds.failureReport(repo, number, target)]);
    } catch (e) {
      runError = String(e);
    }
  }

  /** Parts that Run it started: still running, or ended with output left to read. */
  let parts = $state<PartStatus[]>([]);
  const runningIds = $derived(parts.filter((p) => p.running).map((p) => p.id));
  const outputOf = (id: string) => parts.find((p) => p.id === id)?.output ?? [];
  /** The part that is starting right now, if any. */
  let starting = $state<string | null>(null);

  async function refreshRunning() {
    const [forRepo, forNumber] = [repo, number];
    try {
      const found = await builds.partStatus(forRepo, forNumber);
      if (forRepo === repo && forNumber === number) parts = found;
    } catch {
      // Leave the list as it was.
    }
  }

  // Pick up new output, and notice when a running part ends on its own.
  $effect(() => {
    void repo;
    void number;
    refreshRunning();
    const timer = setInterval(refreshRunning, 1500);
    return () => clearInterval(timer);
  });

  async function run(target: string) {
    runError = "";
    starting = target;
    try {
      const started = await builds.runTarget(repo, number, target);
      if (started.url) await openUrl(started.url);
    } catch (e) {
      runError = String(e);
    } finally {
      starting = null;
      await refreshRunning();
    }
  }

  async function stop(target: string) {
    runError = "";
    try {
      await builds.stopTarget(repo, number, target);
    } catch (e) {
      runError = String(e);
    }
    await refreshRunning();
  }

  /** Parts of the last build that passed and can be started. */
  const runnable = $derived(
    recipe.targets.filter(
      (t) => !!t.run && result?.targets.some((r) => r.id === t.id && r.outcome === "passed"),
    ),
  );

  const icons = { pending: "○", running: "◐", ok: "✓", failed: "✗", skipped: "–" };
  const outcomeWords = {
    passed: "Passed",
    failed: "Failed",
    skipped: "Skipped",
    stopped: "Stopped",
  };
</script>

<div class="build">
  <h4>Build and test on this computer</h4>

  <div class="parts">
    {#each recipe.targets as target (target.id)}
      {@const missing = present !== null && !present.includes(target.id)}
      <label class:missing>
        <input
          type="checkbox"
          checked={!missing && selected.includes(target.id)}
          disabled={job?.running || missing}
          onchange={() => toggle(target.id)}
        />
        <span>
          <strong>{target.name}</strong>
          {#if missing}
            <span class="hint">
              · not in this pull request (no <code>{target.working_dir}</code> folder)
            </span>
          {:else if target.description}
            <span class="hint"> · {target.description}</span>
          {/if}
        </span>
      </label>
    {/each}
  </div>

  {#if planError}
    <p class="error">{planError}</p>
  {:else if plan && !job?.running}
    <div class="tools">
      {#each plan.tools as item (item.tool.id)}
        <div>
          {#if item.state === "installed"}
            <span class="ok">✓</span> {item.tool.name}
            <span class="hint">
              {item.installed_by_app
                ? `already in place · this app installed it ${timeAgo(new Date(item.installed_by_app * 1000).toISOString())}`
                : "already in place · it was on this computer before this app"}
            </span>
          {:else if item.state === "will_install"}
            <span class="warn">+</span> {item.tool.name}
            <span class="warn">will be installed with winget ({item.tool.winget_id})</span>
          {:else}
            <span class="bad">!</span> {item.tool.name}
            <span class="bad">needs installing by hand.</span>
            <span class="hint">{item.tool.manual_install}</span>
          {/if}
        </div>
      {/each}
    </div>
  {/if}

  <div class="row">
    {#if job?.running}
      <button class="danger" onclick={() => builds.stop()} disabled={job.stopping}>
        {job.stopping ? "Stopping…" : "Stop"}
      </button>
      <span class="hint">Running…</span>
    {:else}
      <button
        class="primary"
        disabled={chosen.length === 0 || builds.busy || checking || !plan}
        onclick={startBuild}
      >
        {#if toInstall.length}
          Install {toInstall.length} tool{toInstall.length === 1 ? "" : "s"}, then build and test
        {:else}
          Build and test
        {/if}
      </button>
      <label
        class="clean"
        title="Deletes what earlier builds left in this download and the Rust build output this repo's pull requests share, then builds from nothing. Slower, but proves the build doesn't depend on leftovers."
      >
        <input type="checkbox" bind:checked={cleanBuild} disabled={builds.busy} />
        Clean build
      </label>
      {#if builds.busy}
        <span class="hint">Another build is running.</span>
      {:else if checking}
        <span class="hint">Checking installed tools…</span>
      {:else if chosen.length === 0}
        <span class="hint">Tick at least one part.</span>
      {/if}
    {/if}
  </div>

  {#if staleNotice}<p class="warn">{staleNotice}</p>{/if}
  {#if job}
    {#if job.error}<p class="error">{job.error}</p>{/if}
    {#if job.steps.length}
      <ol class="steps">
        {#each job.steps as step, index}
          <li class={job.statuses[index]}>
            <span class="icon">{icons[job.statuses[index] ?? "pending"]}</span>
            <span>{step.label}</span>
            <code>{step.command}</code>
          </li>
        {/each}
      </ol>
      <div class="row">
        <button onclick={() => (showLog = !showLog)}>{showLog ? "Hide log" : "Show log"}</button>
        <button onclick={() => copyText("build", job.log)} disabled={job.log.length === 0}>
          {copied === "build" ? "Copied" : "Copy log"}
        </button>
      </div>
      {#if showLog}
        <pre class="log" bind:this={logBox}>{job.log.join("\n")}</pre>
      {/if}
    {/if}
  {/if}

  {#if result && !job?.running}
    <div class="result" class:pass={result.all_passed}>
      <strong>{result.all_passed ? "Everything passed" : "Not everything passed"}</strong>
      <span class="hint">
        · commit {result.head_sha.slice(0, 7)} ·
        {timeAgo(new Date(result.finished_at * 1000).toISOString())}
      </span>
      {#if outdatedResult}
        <div class="warn">
          The download has been updated since this build. Build again to test the latest changes.
        </div>
      {/if}
      {#if runnable.length}
        <div class="launch">
          <strong>
            {runnable.length === 1 ? "Ready to run" : `Ready to run: ${runnable.length} parts`}
          </strong>
          {#each runnable as part (part.id)}
            {@const isRunning = runningIds.includes(part.id)}
            <div class="launch-row">
              {#if starting === part.id}
                <button class="primary big" disabled>Starting {part.name}…</button>
                <button onclick={() => stop(part.id)}>Stop</button>
                {#if part.url}
                  <span class="hint">Waiting for its page to be ready</span>
                {/if}
              {:else if isRunning}
                <span class="live">● {part.name} is running</span>
                {#if part.url}
                  <button class="primary" onclick={() => openUrl(part.url ?? "")}>Open it</button>
                {/if}
                <button
                  onclick={() => run(part.id)}
                  disabled={starting !== null}
                  title="Stops the copy that is running and starts this one fresh"
                >
                  Run it again
                </button>
                <button onclick={() => stop(part.id)}>Stop</button>
              {:else}
                <button
                  class="primary big"
                  onclick={() => run(part.id)}
                  disabled={starting !== null}
                >
                  ▶ Run {part.name}
                </button>
                <span class="hint">
                  {part.url ? "Starts it and opens it in your browser" : "Opens in its own window"}
                </span>
              {/if}
            </div>
          {/each}
          {#if outdatedResult}
            <span class="hint">This runs the last build, from before the download was updated.</span>
          {/if}
        </div>
      {/if}
      {#each result.targets as target (target.id)}
        {@const part = recipe.targets.find((t) => t.id === target.id)}
        <div class="outcome">
          <span class={target.outcome}>{outcomeWords[target.outcome]}</span>
          {target.name}
          {#if target.outcome === "passed" && !target.tests_ran}
            <span class="hint">(built; it has no automated tests)</span>
          {/if}
          {#if target.detail}<span class="hint">{target.detail}</span>{/if}
        </div>
        {#if target.outcome === "failed" || target.outcome === "skipped"}
          <div class="failure">
            {#if target.failure}
              <div class="facts">
                <span class="hint">Step</span><span>{target.failure.step}</span>
                <span class="hint">Command</span><code>{target.failure.command}</code>
                <span class="hint">Folder</span><code>{target.failure.folder}</code>
                <span class="hint">Exit code</span>
                <span>
                  {target.failure.exit_code ?? "none (the command could not be started)"}
                </span>
              </div>
              {#if target.failure.first_error?.length}
                <div class="hint">Where it first went wrong:</div>
                <pre class="log output">{target.failure.first_error.join("\n")}</pre>
              {/if}
              {#if target.failure.last_lines.length}
                <div class="hint">The last {target.failure.last_lines.length} lines it printed:</div>
                <pre class="log output">{target.failure.last_lines.join("\n")}</pre>
              {/if}
            {/if}
            <div class="row">
              <button onclick={() => copyReport(target.id)}>
                {copied === `report:${target.id}` ? "Copied" : "Copy failure report"}
              </button>
              <span class="hint">
                Everything above plus this computer's versions, ready to paste to someone or an
                agent.
              </span>
            </div>
          </div>
        {/if}
        {#if part && (runningIds.includes(target.id) || outputOf(target.id).length)}
          {@const isRunning = runningIds.includes(target.id)}
          <div class="running" class:ended={!isRunning}>
            {#if !isRunning}
              <span class="hint">Stopped. This is what it printed:</span>
            {:else if starting === target.id}
              <span class="hint">Its output so far:</span>
            {:else if part.url}
              <span>Running at <code>{part.url}</code></span>
              <button onclick={() => openUrl(part.url ?? "")}>Open</button>
            {:else}
              <span>Running in its own window.</span>
            {/if}
            {#if part.run_note && isRunning}<div class="hint">{part.run_note}</div>{/if}
            {#if outputOf(target.id).length}
              <button onclick={() => copyText(target.id, outputOf(target.id))}>
                {copied === target.id ? "Copied" : "Copy output"}
              </button>
              <pre class="log output">{outputOf(target.id).join("\n")}</pre>
            {/if}
          </div>
        {/if}
      {/each}
      <div class="row">
        <button onclick={toggleSavedLog}>
          {showSavedLog ? "Hide full log" : "Show full log"}
        </button>
        <button onclick={copySavedLog}>
          {copied === "saved-log" ? "Copied" : "Copy full log"}
        </button>
      </div>
      {#if showSavedLog && savedLog !== null}
        <pre class="log output">{savedLog}</pre>
      {/if}
      {#if runError}<p class="error">{runError}</p>{/if}
    </div>
  {/if}
</div>

<style>
  label.missing {
    opacity: 0.6;
  }
  .build {
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: 13px;
  }
  h4 {
    margin: 6px 0 0;
    font-size: 13px;
  }
  p {
    margin: 0;
  }
  .parts,
  .tools {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  label {
    display: flex;
    gap: 8px;
    align-items: flex-start;
  }
  .clean {
    align-items: center;
    gap: 5px;
    font-size: 13px;
    color: var(--muted);
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .row button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .ok,
  .passed {
    color: var(--good);
    font-weight: 600;
  }
  .warn,
  .skipped,
  .stopped {
    color: var(--warn-text);
  }
  .bad,
  .failed {
    color: var(--bad);
    font-weight: 600;
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
  .steps {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .steps li {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: baseline;
    font-weight: 400;
  }
  .steps li.pending,
  .steps li.skipped {
    color: var(--muted);
  }
  .steps li.ok .icon {
    color: var(--good);
  }
  .steps li.failed .icon {
    color: var(--bad);
  }
  .icon {
    width: 14px;
    text-align: center;
  }
  code {
    padding: 1px 6px;
    border-radius: 5px;
    background: var(--hover);
    font-family: Consolas, monospace;
    font-size: 12px;
    overflow-wrap: anywhere;
  }
  .log {
    margin: 0;
    max-height: 280px;
    overflow: auto;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 6px;
    background: var(--panel);
    font: 12px/1.4 Consolas, monospace;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
  .result {
    padding: 8px 10px;
    border-left: 3px solid var(--bad);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .result.pass {
    border-left-color: var(--good);
  }
  .launch {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 4px 0;
    padding: 12px 14px;
    border: 2px solid var(--good);
    border-radius: 8px;
    font-size: 14px;
  }
  .launch-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
  }
  .launch .big {
    padding: 9px 18px;
    font-size: 15px;
    font-weight: 600;
  }
  .live {
    color: var(--good);
    font-weight: 600;
  }
  .failure {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 0 0 6px 12px;
    padding-left: 10px;
    border-left: 2px solid var(--bad);
  }
  .failure .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 2px 12px;
    align-items: baseline;
  }
  .failure code {
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .output {
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
  }
  .running {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: baseline;
    margin: 0 0 4px 12px;
    padding-left: 10px;
    border-left: 2px solid var(--good);
  }
  .running.ended {
    border-left-color: var(--border);
  }
  .running .hint {
    flex-basis: 100%;
  }
  .running .output {
    flex-basis: 100%;
    max-height: 200px;
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
  }
  .running button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .outcome {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: baseline;
  }
</style>
