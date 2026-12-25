<script lang="ts">
  // Merging one pull request, gated on a passing local build of its newest commit.
  import { invoke } from "@tauri-apps/api/core";
  import { builds } from "./buildStore.svelte";

  type Method = "squash" | "merge" | "rebase";
  type Readiness =
    | { state: "passed" }
    | { state: "never_built" }
    | { state: "failed" }
    | { state: "outdated"; built_sha: string };
  type Info = {
    readiness: Readiness;
    head_sha: string;
    allowed: Method[];
    blocked: string | null;
    from_fork: boolean;
    is_draft: boolean;
  };

  let {
    repo,
    number,
    onMerged,
    onChanged,
  }: { repo: string; number: number; onMerged: () => void; onChanged?: () => void } = $props();

  const METHOD_NAMES: Record<Method, string> = {
    squash: "Squash into one commit",
    merge: "Merge commit",
    rebase: "Rebase",
  };
  const methodKey = $derived(`prtt-merge-method:${repo}`);

  let open = $state(false);
  let info = $state<Info | null>(null);
  let loading = $state(false);
  let error = $state("");
  let method = $state<Method>("squash");
  let skipCi = $state(true);
  let deleteBranch = $state(false);
  let confirmingAnyway = $state(false);
  let merging = $state(false);
  let merged = $state(false);
  let confirmingReady = $state(false);
  let markingReady = $state(false);

  /** Turns the draft into a normal pull request, then checks with GitHub again. */
  async function markReady() {
    markingReady = true;
    error = "";
    try {
      await invoke("pr_mark_ready", { repo, number });
      confirmingReady = false;
      await load();
      onChanged?.();
    } catch (e) {
      error = String(e);
    } finally {
      markingReady = false;
    }
  }

  const passed = $derived(info?.readiness.state === "passed");
  const canSkip = $derived(passed && method !== "rebase");
  const short = (sha: string) => sha.slice(0, 7);

  async function load() {
    loading = true;
    error = "";
    try {
      const found = await invoke<Info>("merge_info", { repo, number });
      info = found;
      const remembered = localStorage.getItem(methodKey) as Method | null;
      method =
        remembered && found.allowed.includes(remembered) ? remembered : (found.allowed[0] ?? "squash");
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  // Check again when a local build of this pull request finishes.
  const lastBuild = $derived(builds.resultFor(repo, number)?.finished_at ?? 0);
  $effect(() => {
    void lastBuild;
    if (open && !merged && !merging) load();
  });

  function toggle() {
    open = !open;
    confirmingAnyway = false;
    confirmingReady = false;
  }

  async function merge(allowUnbuilt: boolean) {
    if (!info) return;
    merging = true;
    error = "";
    try {
      await invoke("merge_pr", {
        repo,
        number,
        method,
        skipCi: canSkip && skipCi,
        deleteBranch: deleteBranch && !info.from_fork,
        expectedSha: info.head_sha,
        allowUnbuilt,
      });
      localStorage.setItem(methodKey, method);
      merged = true;
    } catch (e) {
      error = String(e);
    } finally {
      merging = false;
      confirmingAnyway = false;
    }
  }
</script>

<div class="merge">
  {#if !open}
    <button onclick={toggle}>Merge…</button>
  {:else}
    <div class="panel">
      <div class="head">
        <strong>Merge this pull request</strong>
        {#if !merging && !merged}<button class="link" onclick={toggle}>Close</button>{/if}
      </div>
      {#if merged}
        <p class="good">✓ Merged.</p>
        <div class="buttons"><button onclick={onMerged}>Refresh the list</button></div>
      {:else if loading && !info}
        <p class="hint">Checking with GitHub…</p>
      {:else if info}
        {#if info.readiness.state === "passed"}
          <p class="good">
            ✓ Commit {short(info.head_sha)} was built and tested on this computer, and everything
            passed.
          </p>
        {:else if info.readiness.state === "never_built"}
          <p class="warn">This pull request hasn't been built on this computer.</p>
        {:else if info.readiness.state === "failed"}
          <p class="warn">The last build on this computer did not pass.</p>
        {:else}
          <p class="warn">
            New commits were pushed since the last local build (built {short(
              info.readiness.built_sha,
            )}, now {short(info.head_sha)}). Update the download and build again.
          </p>
        {/if}

        {#if info.is_draft}
          <p class="warn">This is a draft, so it can't be merged yet.</p>
          {#if confirmingReady}
            <p class="hint">
              This changes the pull request on GitHub. Anyone asked to review it may be notified,
              and GitHub may start its checks.
            </p>
            <div class="buttons">
              <button class="primary" onclick={markReady} disabled={markingReady}>
                {markingReady ? "Marking ready…" : "Yes, mark it ready"}
              </button>
              <button onclick={() => (confirmingReady = false)} disabled={markingReady}>
                Cancel
              </button>
            </div>
          {:else}
            <div class="buttons">
              <button onclick={() => (confirmingReady = true)}>Mark ready for review</button>
            </div>
          {/if}
        {:else if info.blocked}
          <p class="error">{info.blocked}</p>
        {:else if info.allowed.length === 0}
          <p class="error">This repo doesn't allow any kind of merge. Check its settings on GitHub.</p>
        {:else}
          <div class="options">
            {#each info.allowed as m (m)}
              <label>
                <input type="radio" bind:group={method} value={m} disabled={merging} />
                {METHOD_NAMES[m]}
              </label>
            {/each}
          </div>
          {#if passed}
            <label class:off={!canSkip}>
              <input type="checkbox" bind:checked={skipCi} disabled={merging || !canSkip} />
              Built and tested locally, so tell GitHub to skip its own build
            </label>
            <span class="hint small">
              {canSkip
                ? "Adds [skip ci] to the merge commit, so no new build artifacts are stored. Builds started by a release or a schedule still run."
                : "Not possible with a rebase, because no new commit is made."}
            </span>
          {/if}
          <label class:off={info.from_fork}>
            <input type="checkbox" bind:checked={deleteBranch} disabled={merging || info.from_fork} />
            Delete the branch on GitHub afterwards
            {#if info.from_fork}<span class="hint small">(not for someone else's copy)</span>{/if}
          </label>

          <div class="buttons">
            {#if merging}
              <span class="hint">Merging…</span>
            {:else if passed}
              <button class="primary" onclick={() => merge(false)}>Merge pull request</button>
            {:else if confirmingAnyway}
              <span>Merge without a passing build on this computer?</span>
              <button class="danger" onclick={() => merge(true)}>Yes, merge</button>
              <button onclick={() => (confirmingAnyway = false)}>Cancel</button>
            {:else}
              <button onclick={() => (confirmingAnyway = true)}>Merge anyway</button>
              <span class="hint small">GitHub's own build will still run.</span>
            {/if}
          </div>
        {/if}
      {/if}
      {#if error}
        <p class="error">{error}</p>
      {/if}
    </div>
  {/if}
</div>

<style>
  .merge button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .panel {
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: 13px;
  }
  .head {
    display: flex;
    justify-content: space-between;
    align-items: center;
  }
  .options {
    display: flex;
    flex-wrap: wrap;
    gap: 14px;
  }
  label {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  label.off {
    opacity: 0.6;
  }
  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin-top: 4px;
  }
  p {
    margin: 0;
  }
  .good {
    color: var(--good);
  }
  .warn {
    color: var(--warn-text);
  }
  .small {
    font-size: 12px;
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
  button.link {
    padding: 0;
    border: none;
    background: none;
    color: var(--accent, inherit);
    text-decoration: underline;
    cursor: pointer;
  }
</style>
