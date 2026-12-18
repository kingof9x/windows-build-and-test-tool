<script lang="ts">
  // Download / update / open / remove buttons for one pull request.
  import { timeAgo } from "./time";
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
  {:else if !ws}
    <button class="primary" onclick={() => workspaces.download(repo, number)}>
      Download
    </button>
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
        onclick={() => workspaces.download(repo, number)}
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
{#if error}
  <p class="error">{error}</p>
{/if}

<style>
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
