<script lang="ts">
  // The recipe for one downloaded pull request: shows the saved one, or asks Claude for one.
  import BuildPanel from "./BuildPanel.svelte";
  import RecipeView from "./RecipeView.svelte";
  import { recipes, type RecipeMatch } from "./recipeStore.svelte";

  let { repo, number }: { repo: string; number: number } = $props();

  let match = $state<RecipeMatch | null>(null);
  let loaded = $state(false);
  let asking = $state(false);
  let error = $state("");
  let open = $state(false);

  $effect(() => {
    // Look again whenever any recipe is saved or deleted.
    void recipes.version;
    const [forRepo, forNumber] = [repo, number];
    recipes
      .forWorkspace(forRepo, forNumber)
      .then((found) => {
        if (forRepo === repo && forNumber === number) {
          match = found;
          loaded = true;
        }
      })
      .catch((e) => (error = String(e)));
  });

  async function ask() {
    asking = true;
    error = "";
    try {
      await recipes.analyze(repo, number);
      open = true;
    } catch (e) {
      error = String(e);
    } finally {
      asking = false;
    }
  }
</script>

<div class="panel">
  {#if asking}
    <span class="hint">Claude is reading the project… This usually takes a minute or two.</span>
  {:else if !loaded}
    <span class="hint">Looking for a recipe…</span>
  {:else if !match}
    <div class="row">
      <span>No recipe for this kind of project yet.</span>
      <button class="primary" onclick={ask}>Ask Claude what it needs</button>
    </div>
    <span class="hint small">
      Claude can only read the files. It can't run or change anything.
    </span>
  {:else}
    <div class="row">
      <span>
        Recipe: <strong>{match.recipe.name}</strong>
      </span>
      <span class="hint small">
        {match.reason === "assigned" ? "Written for this repo" : "Reused because the files match"}
      </span>
      <button onclick={() => (open = !open)}>{open ? "Hide" : "Show"}</button>
    </div>
    {#if open}
      <RecipeView recipe={match.recipe}>
        {#snippet extraActions()}
          <button onclick={ask}>Ask Claude again</button>
        {/snippet}
      </RecipeView>
    {/if}
    {#key match.recipe.id + match.recipe.updated_at}
      <BuildPanel {repo} {number} recipe={match.recipe} />
    {/key}
  {/if}
  {#if error}<p class="error">{error}</p>{/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-top: 8px;
    border-top: 1px solid var(--border);
    font-size: 13px;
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
  .small {
    font-size: 12px;
  }
  .error {
    margin: 0;
    font-size: 12px;
  }
</style>
