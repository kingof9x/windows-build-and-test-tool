<script lang="ts">
  // Download / update / open / remove buttons for one pull request.
  import { timeAgo } from "./time";
  import { finishedWords, liveState } from "./prState";
  import { formatSize, workspaces } from "./workspaces.svelte";

  let {
    repo,
    number,
    latestSha = "",
    finished = null,
  }: {
    repo: string;
    number: number;
    latestSha?: string;
    /** Set once the pull request is no longer open. */
    finished?: "merged" | "closed" | null;
  } = $props();

  let confirming = $state(false);
  let checking = $state(false);
  /** Said when the pull request turned out not to be open any more. */
  let notice = $state("");

  /**
   * Downloads or updates, but first makes sure a pull request the list shows as open still
   * is. If it isn't, nothing is downloaded: the list reloads and shows what can be done.
   */
  async function download() {
    notice = "";
    if (!finished) {
      checking = true;
      const state = await liveState(repo, number);
      checking = false;
      if (state && state !== "open") {
        notice = `${finishedWords(state)} Nothing was downloaded; the list is being refreshed.`;
        return;
      }
    }
    workspaces.download(repo, number);
  }

  const ws = $derived(workspaces.get(repo, number));
  const busy = $derived(workspaces.busyMessage(repo, number));
  const error = $derived(workspaces.error(repo, number));
  // A finished pull request gets no more changes, so there is nothing to be behind on.
  const outdated = $derived(!finished && !!ws && !!latestSha && ws.head_sha !== latestSha);
  const getsMergedVersion = $derived(finished === "merged" && !!ws && !ws.after_merge);
</script>

<div class="actions">
  {#if busy}
    <span class="hint">{busy}</span>
  {:else if checking}
    <span class="hint">Checking with GitHub…</span>
  {:else if !ws}
    <button class="primary" onclick={download}>Download</button>
    {#if finished === "merged"}
      <span class="hint">Gets the repo as it was right after this was merged.</span>
    {/if}
  {:else if confirming}
    <span>Remove this folder and everything in it ({formatSize(ws.size_bytes)})?</span>
    <button
      class="danger"
      onclick={() => {
        confirming = false;
        workspaces.remove(repo, number);
      }}
    >
      Remove
    </button>
    <button onclick={() => (confirming = false)}>Cancel</button>
  {:else}
    <span class="status" class:outdated>
      {outdated
        ? "New changes available"
        : ws.after_merge
          ? "Downloaded as merged"
          : finished === "merged"
            ? "Downloaded before the merge"
            : "Downloaded"}
    </span>
    <span class="hint">
      {ws.head_sha.slice(0, 7)} · {formatSize(ws.size_bytes)} ·
      {timeAgo(new Date(ws.downloaded_at * 1000).toISOString())}
    </span>
    {#if !finished || getsMergedVersion}
      <button
        class:primary={outdated}
        onclick={download}
        title={getsMergedVersion ? "Switches these files to the repo as it was right after the merge" : ""}
      >
        {getsMergedVersion ? "Get merged version" : "Update"}
      </button>
    {/if}
    <button onclick={() => workspaces.openFolder(repo, number)}>Open folder</button>
    <button class:primary={!!finished} onclick={() => (confirming = true)}>
      {finished ? "Remove files" : "Remove"}
    </button>
  {/if}
</div>
{#if ws && finished && !busy && !confirming}
  <p class="hint done">
    {finished === "merged" ? "Merged." : "Closed without merging."} You can remove its files.
  </p>
{/if}
{#if notice && !finished}
  <p class="notice">{notice}</p>
{/if}
{#if error}
  <p class="error">{error}</p>
{/if}

<style>
  .notice {
    margin: 4px 0 0;
    font-size: 13px;
    color: var(--warn-text);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: 13px;
  }
  .actions button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .status {
    font-weight: 600;
    color: var(--good);
  }
  .status.outdated {
    color: var(--warn-text);
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
  .done {
    margin: 4px 0 0;
    font-size: 12px;
  }
  .error {
    margin: 4px 0 0;
    font-size: 12px;
  }
</style>
