<script lang="ts">
  // How many build artifacts each repo stores on GitHub, and bulk delete.
  import { selectForDelete, storage } from "./storageStore.svelte";
  import { timeAgo } from "./time";
  import { formatSize } from "./workspaces.svelte";

  let days = $state(7);
  /** Which delete is waiting for a yes: "old", "all" or nothing. */
  let confirming = $state<"" | "old" | "all">("");

  // A repo that was just emptied stays listed while it is open, so its delete report can be read.
  const withArtifacts = $derived(
    storage.usage.filter((u) => u.count > 0 || u.repo === storage.openRepo),
  );
  const holding = $derived(storage.usage.filter((u) => u.count > 0).length);
  const failed = $derived(storage.usage.filter((u) => u.error));
  const now = () => Math.floor(Date.now() / 1000);
  const safeDays = $derived(Number.isFinite(days) && days >= 0 ? Math.floor(days) : 0);
  const old = $derived(selectForDelete(storage.artifacts, safeDays, now()));
  const all = $derived(selectForDelete(storage.artifacts, null, now()));
  const sizeOf = (list: { size_bytes: number }[]) => list.reduce((sum, a) => sum + a.size_bytes, 0);
  const ago = (secs: number) => (secs ? timeAgo(new Date(secs * 1000).toISOString()) : "unknown date");

  function open(repo: string) {
    confirming = "";
    if (storage.openRepo === repo) storage.close();
    else storage.open(repo);
  }

  function remove(which: "old" | "all") {
    confirming = "";
    storage.remove(which === "old" ? safeDays : null);
  }
</script>

<h2>Storage</h2>
<p class="hint">
  Build artifacts are the files GitHub keeps from its own builds. In private repos they count
  against your storage limit until they expire or are deleted.
</p>
<div class="bar">
  <button class="primary" disabled={storage.scanning} onclick={() => storage.scan()}>
    {storage.scanned ? "Check again" : "Check my repos"}
  </button>
  {#if storage.scanning}
    <span class="hint">
      Checking… {storage.progress.done} of {storage.progress.total || "?"} repos
    </span>
  {:else if storage.scanned}
    <span>
      {formatSize(storage.totalBytes)} in {holding}
      {holding === 1 ? "repo" : "repos"}
    </span>
  {/if}
</div>
{#if storage.error}
  <p class="error">{storage.error}</p>
{/if}

{#if storage.scanned}
  {#each withArtifacts as usage (usage.repo)}
    <article>
      <div class="head">
        <span>
          <strong>{usage.repo}</strong>
          <span class="hint">
            {formatSize(usage.size_bytes)} · {usage.count}
            {usage.count === 1 ? "artifact" : "artifacts"} · oldest {ago(usage.oldest_secs)}
          </span>
        </span>
        <button disabled={!!storage.deleting} onclick={() => open(usage.repo)}>
          {storage.openRepo === usage.repo ? "Hide" : "Show"}
        </button>
      </div>

      {#if storage.openRepo === usage.repo}
        <div class="panel">
          {#if storage.artifactsLoading}
            <span class="hint">Loading…</span>
          {:else}
            {#if storage.report}
              <p class:good={storage.report.failed.length === 0}>
                Deleted {storage.report.deleted}
                {storage.report.deleted === 1 ? "artifact" : "artifacts"} ({formatSize(
                  storage.report.freed_bytes,
                )}).
                {#if storage.report.failed.length}
                  {storage.report.failed.length} could not be deleted.
                {/if}
              </p>
              {#each storage.report.failed.slice(0, 5) as problem}
                <p class="error">{problem}</p>
              {/each}
              <p class="hint">
                GitHub's own usage total can take 6 to 12 hours to catch up after deleting.
              </p>
            {/if}

            {#if storage.deleting}
              <span class="hint">{storage.deleting}</span>
            {:else if confirming}
              {@const list = confirming === "old" ? old : all}
              <div class="row">
                <span>
                  Permanently delete {list.length}
                  {list.length === 1 ? "artifact" : "artifacts"} ({formatSize(sizeOf(list))}) from
                  {usage.repo}? This can't be undone.
                </span>
                <button class="danger" onclick={() => confirming && remove(confirming)}>
                  Yes, delete
                </button>
                <button onclick={() => (confirming = "")}>Cancel</button>
              </div>
            {:else if all.length}
              <div class="row">
                <span>Delete artifacts older than</span>
                <input type="number" min="0" max="3650" bind:value={days} />
                <span>days:</span>
                <button disabled={old.length === 0} onclick={() => (confirming = "old")}>
                  Delete {old.length} ({formatSize(sizeOf(old))})
                </button>
                <button onclick={() => (confirming = "all")}>
                  Delete all {all.length} ({formatSize(sizeOf(all))})
                </button>
              </div>
            {:else}
              <span class="hint">No artifacts left in this repo.</span>
            {/if}

            {#if all.length}
              <table>
                <tbody>
                  {#each all.slice(0, 200) as artifact (artifact.id)}
                    <tr>
                      <td><code>{artifact.name}</code></td>
                      <td class="hint">{artifact.branch ?? ""}</td>
                      <td class="num">{formatSize(artifact.size_bytes)}</td>
                      <td class="hint">{ago(artifact.created_secs)}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
              {#if all.length > 200}
                <span class="hint">…and {all.length - 200} more.</span>
              {/if}
            {/if}
          {/if}
          {#if storage.repoError}
            <p class="error">{storage.repoError}</p>
          {/if}
        </div>
      {/if}
    </article>
  {:else}
    <p class="hint">None of your repos has stored artifacts.</p>
  {/each}

  {#if failed.length}
    <p class="hint">
      Could not check {failed.length}
      {failed.length === 1 ? "repo" : "repos"}: {failed
        .slice(0, 5)
        .map((u) => u.repo)
        .join(", ")}{failed.length > 5 ? "…" : ""}
    </p>
  {/if}
{/if}

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 12px;
    margin: 10px 0;
  }
  article {
    max-width: 860px;
    padding: 10px 14px;
    margin-top: 8px;
    border: 1px solid var(--border);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .head button,
  .row button {
    padding: 4px 10px;
    font-size: 13px;
  }
  .panel {
    display: flex;
    flex-direction: column;
    gap: 8px;
    font-size: 13px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  input[type="number"] {
    width: 64px;
    padding: 3px 6px;
  }
  table {
    border-collapse: collapse;
    font-size: 12px;
  }
  td {
    padding: 2px 12px 2px 0;
  }
  .num {
    text-align: right;
    white-space: nowrap;
  }
  code {
    font-family: Consolas, monospace;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
  }
  .good {
    color: var(--good);
  }
  .danger {
    border-color: var(--bad);
    background: var(--bad);
    color: #fff;
  }
</style>
