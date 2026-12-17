<script lang="ts">
  // Files GitHub itself built for a downloaded pull request's commit, with a download button.
  import { invoke } from "@tauri-apps/api/core";
  import { formatSize, workspaces } from "./workspaces.svelte";

  type Artifact = { id: number; name: string; size_bytes: number };

  let { repo, number }: { repo: string; number: number } = $props();

  let artifacts = $state<Artifact[]>([]);
  let busy = $state<Record<number, boolean>>({});
  let saved = $state<Record<number, string>>({});
  let error = $state("");

  // Look again when the download is updated to a newer commit.
  const sha = $derived(workspaces.get(repo, number)?.head_sha ?? "");
  $effect(() => {
    if (!sha) return;
    const [forRepo, forNumber] = [repo, number];
    invoke<Artifact[]>("github_builds", { repo: forRepo, number: forNumber })
      .then((found) => {
        if (forRepo === repo && forNumber === number) artifacts = found;
      })
      .catch(() => {
        // Not being able to list GitHub's builds is not worth an error on every card.
        artifacts = [];
      });
  });

  async function download(artifact: Artifact) {
    busy[artifact.id] = true;
    error = "";
    try {
      saved[artifact.id] = await invoke<string>("github_build_download", {
        repo,
        number,
        artifactId: artifact.id,
      });
      workspaces.load();
    } catch (e) {
      error = String(e);
    } finally {
      delete busy[artifact.id];
    }
  }
</script>

{#if artifacts.length}
  <div class="builds">
    <span class="hint">GitHub's own builds of this commit:</span>
    {#each artifacts as artifact (artifact.id)}
      <div class="row">
        <code>{artifact.name}</code>
        <span class="hint">{formatSize(artifact.size_bytes)}</span>
        {#if busy[artifact.id]}
          <span class="hint">Downloading…</span>
        {:else}
          <button onclick={() => download(artifact)}>
            {saved[artifact.id] ? "Download again" : "Download"}
          </button>
        {/if}
        {#if saved[artifact.id]}<span class="hint">Saved to <code>{saved[artifact.id]}</code></span>{/if}
      </div>
    {/each}
    {#if error}<p class="error">{error}</p>{/if}
  </div>
{/if}

<style>
  .builds {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: 13px;
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .row button {
    padding: 3px 9px;
    font-size: 12px;
  }
  code {
    padding: 1px 6px;
    border-radius: 5px;
    background: var(--hover);
    font-family: Consolas, monospace;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
  }
</style>
