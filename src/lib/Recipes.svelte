<script lang="ts">
  import RecipeView from "./RecipeView.svelte";
  import { recipes } from "./recipeStore.svelte";

  let openId = $state("");
</script>

<h2>Recipes</h2>
<p class="hint">
  What the app has learned about building each kind of project. Claude writes a recipe the first
  time it sees a new kind, and the app reuses it for other repos with the same files.
</p>
{#if recipes.loadError}
  <p class="error">{recipes.loadError}</p>
{/if}
{#each recipes.all as recipe (recipe.id)}
  <article>
    <div class="head">
      <strong>{recipe.name}</strong>
      <span class="hint">
        {recipe.tools.length} tool{recipe.tools.length === 1 ? "" : "s"} ·
        {recipe.targets.length} build target{recipe.targets.length === 1 ? "" : "s"}
      </span>
      <button onclick={() => (openId = openId === recipe.id ? "" : recipe.id)}>
        {openId === recipe.id ? "Hide" : "Show"}
      </button>
    </div>
    {#if openId === recipe.id}
      <RecipeView {recipe} />
    {/if}
  </article>
{:else}
  <p class="hint">
    No recipes yet. Download a pull request in Repositories, then use "Ask Claude what it needs".
  </p>
{/each}

<style>
  article {
    max-width: 820px;
    padding: 12px 14px;
    margin-top: 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .head {
    display: flex;
    flex-wrap: wrap;
    gap: 10px;
    align-items: center;
  }
  .head button {
    margin-left: auto;
    padding: 4px 10px;
    font-size: 13px;
  }
</style>
