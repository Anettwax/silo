# Bulk category and adding sets to active mods

Two Library improvements, neither of which exists today (checked against v1.0.8):

1. **Set the category of many mods at once.** The selection bar (`BulkBar.svelte`) offers Turn on,
   Park, Favorite, Hide, Skip updates, Mod sets… and Remove…, but no category action. Category is
   per-mod only, through the right-click category menu or the detail drawer
   (`App.svelte` `setCategory` → `set_override`, one row per call).
2. **Combine partial mod sets.** Mod sets can only be switched to whole, which replaces the active
   mods. The plan adds **Add to active mods** on each set: it turns that set's mods on and parks
   nothing. Switching to "Base" and then adding "Tractors" gives Base + Tractors. To keep a
   combination, save it with the existing "Save current mods as a set". There is no new set type
   and no database change.

The work is for personal use, with no PR upstream. `HLLMR-VENTURES/silo` is read-only for you, so
before phase 1 starts:

- Fork it to your account with `gh repo fork --remote --remote-name fork`, which keeps `origin` as
  upstream.
- `git switch main`. The checkout is currently a detached HEAD at `v1.0.8`, and `main` is one
  docs commit ahead.
- Commits land on `main` and are pushed to `fork`.

## Phase 1: Category for selected mods (tier: implementer)

- The selection bar gets a **Category…** menu button. It lists the same items as the single-mod
  menu: every `CATEGORIES` entry, with a check mark when all selected mods already have that
  category, and then **Use Silo's category**.
- Picking a category saves an override for every selected mod in **one transaction** through a
  new `set_overrides(rows)` command: all rows are written or none are. Mods whose effective
  category already matches are skipped. "Use Silo's category" clears the overrides.
- The UI updates at once (`overrideMap`), and a failed save rolls back the same way the single
  path does (`overrideSaved` per mod, so a newer pick made meanwhile isn't overwritten). A toast
  reports "Moved 14 mods to Tractors." and offers **Undo**. Undo restores each mod's previous
  override, or the absence of one, in one `set_overrides` call. It refuses with a message when any
  of those mods changed since.
- Files don't move on their own. As with a single-mod change today, organized mods are re-filed
  under the new category folder on the next Organize, and that run's preview shows the moves.
- Files: `src-tauri/src/db.rs` (`set_overrides` + tests), `src-tauri/src/lib.rs` (command +
  registration), `src/lib/api.ts`, `src/lib/components/library/BulkBar.svelte`,
  `src/lib/components/library/bulk.ts` (pure helper: which rows change, what Undo restores, the
  toast text), `src/lib/components/library/bulk.test.ts`, `src/App.svelte` (wiring).
- Verification: `cargo test --manifest-path src-tauri/Cargo.toml db::` (batch writes all-or-none,
  clear rows, skip unchanged); `npx vitest run src/lib/components/library`; `npm run check`. In the
  app (`npm run tauri dev`): select ~10 mods in the real 729-mod library, choose Category… →
  Tractors, and confirm the badges change and survive a restart. Then Undo, and confirm the old
  categories return. Then Organize, and confirm the preview lists the re-files.

## Phase 2: Add a set to the active mods (tier: implementer)

- Each set's row menu in **My sets** gets **Add to active mods**. It is disabled when every mod of
  the set is already on, with the reason as the tooltip, and while a library change runs.
- It turns on the set's mods that are off and parks nothing. It goes through the same path as
  Switch (`perform` in `modSetsStore.svelte.ts`) with the target list being active ∪ set:
  - The confirmation reads "Turn on 35 mods from Tractors? Nothing is parked." It lists the mods
    and counts those not in your library.
  - The automatic "Before adding Tractors" snapshot is saved.
  - An Undo toast is offered.
- The active-set line then reads "Custom: 35 changes since Base". "Save current mods as a set"
  keeps the result as a new set, which is existing behavior.
- Automatic sets ("Before …") get the item too, which brings back mods from a snapshot without
  dropping what's on now.
- Docs: a feature-list line in `CLAUDE.md`.
- Files: `src/lib/components/modsets/MySetsTab.svelte` (menu item, `onAdd` prop),
  `src/lib/modsets/modSetsStore.svelte.ts` (`addToActive`), `src/lib/modsets/modSets.ts` (pure
  helpers: the union, "Before adding …" snapshot name, confirmation text), their `*.test.ts`,
  `src/App.svelte` (wiring), `CLAUDE.md`.
- Verification: `npx vitest run src/lib/modsets src/lib/components/modsets`; `npm run check`. In
  the app, against the real library:
  - Save "Base" and "Tractors", switch to Base, then Add to active mods on Tractors.
  - The active count equals the union and nothing is parked, and the line says "Custom: N changes
    since Base".
  - Undo returns to exactly Base.
  - Save current mods as "Base + Tractors" and switch away and back.

## Phase 3: Review (tier: reviewer)

- Review the diff of phases 1–2 for correctness. Focus areas: override rollback races and Undo
  staleness in bulk category, and that Add to active mods never parks a mod and records the
  snapshot and last-applied set like Switch does. Fix findings in place.
- Verification: `cargo test --manifest-path src-tauri/Cargo.toml` and `npm test` green, and
  `npm run check` clean.

## Risks / open questions

- A combination saved as a set is a plain copy. Adding a mod to "Tractors" later doesn't change a
  saved "Base + Tractors". That is the trade-off of choosing Add to active over linked combo sets.
