// Saved recipes, shared by the Projects and Recipes screens.
import { invoke } from "@tauri-apps/api/core";

export type Tool = {
  id: string;
  name: string;
  purpose: string;
  check: string;
  winget_id: string | null;
  winget_override: string | null;
  manual_install: string | null;
  /** A one-time step done by hand before the tool is ready. */
  setup_hint?: string | null;
  /** Settings the recipe's commands need to find the tool, e.g. ANDROID_HOME. */
  env?: Record<string, string>;
  after_install: string[];
  before_uninstall: string[];
  leftovers: string[];
};

export type Target = {
  id: string;
  name: string;
  description: string;
  working_dir: string;
  tools: string[];
  setup: string[];
  build: string[];
  test: string[];
  run: string | null;
  /** For a website: the address to open once it is running. */
  url?: string | null;
  /** How to use the running app. */
  run_note?: string | null;
  output: string | null;
  default: boolean;
};

export type Recipe = {
  schema: number;
  id: string;
  name: string;
  summary: string;
  match: { all_files: string[]; any_files: string[] };
  tools: Tool[];
  targets: Target[];
  notes: string;
  source: string;
  created_from: string | null;
  updated_at: number;
};

export type RecipeMatch = { recipe: Recipe; reason: "assigned" | "files" };

class Recipes {
  all = $state<Recipe[]>([]);
  loadError = $state("");
  /** Goes up whenever recipes change, so panels showing a matched recipe know to look again. */
  version = $state(0);

  async load() {
    try {
      this.all = await invoke<Recipe[]>("recipe_list");
      this.loadError = "";
    } catch (e) {
      this.loadError = String(e);
    }
  }

  private async changed() {
    this.version++;
    await this.load();
  }

  forWorkspace(repo: string, number: number) {
    return invoke<RecipeMatch | null>("recipe_for_workspace", { repo, number });
  }

  async analyze(repo: string, number: number) {
    const recipe = await invoke<Recipe>("recipe_analyze", { repo, number });
    await this.changed();
    return recipe;
  }

  async save(json: string) {
    const recipe = await invoke<Recipe>("recipe_save", { json });
    await this.changed();
    return recipe;
  }

  async remove(id: string) {
    await invoke("recipe_delete", { id });
    await this.changed();
  }
}

export const recipes = new Recipes();
