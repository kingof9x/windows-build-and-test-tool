<script lang="ts">
  // Download / update / open / remove buttons for one pull request.
  import { timeAgo } from "./time";
  import { formatSize, workspaces } from "./workspaces.svelte";

  let { repo, number, latestSha = "" }: { repo: string; number: number; latestSha?: string } =
    $props();

  let confirming = $state(false);

  const ws = $derived(workspaces.get(repo, number));
  const busy = $derived(workspaces.busyMessage(repo, number));
  const error = $derived(workspaces.error(repo, number));
  const outdated = $derived(!!ws && !!latestSha && ws.head_sha !== latestSha);
</script>

<div class="actions">
  {#if busy}
    <span class="hint">{busy}</span>
  {:else if !ws}
    <button class="primary" onclick={() => workspaces.download(repo, number)}>
      Download
    </button>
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
      {outdated ? "New changes available" : "Downloaded"}
    </span>
    <span class="hint">
      {ws.head_sha.slice(0, 7)} · {formatSize(ws.size_bytes)} ·
      {timeAgo(new Date(ws.downloaded_at * 1000).toISOString())}
    </span>
    <button class:primary={outdated} onclick={() => workspaces.download(repo, number)}>
      Update
    </button>
    <button onclick={() => workspaces.openFolder(repo, number)}>Open folder</button>
    <button onclick={() => (confirming = true)}>Remove</button>
  {/if}
</div>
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
  .error {
    margin: 4px 0 0;
    font-size: 12px;
  }
</style>
