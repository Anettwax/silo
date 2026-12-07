# New mod set from the Library's Mod sets… dialog

2026-12-02

The Library's **Mod sets…** dialog (`SetMembershipDialog.svelte`) only adds the selected mods to
sets that already exist. The only way to create a set is "Save current mods as a set", which takes
every active mod, so a partial set ("Trucks") can't be built from a selection. That makes the new
"Add to active mods" hard to use. This plan adds an inline **+ New set** row to the dialog, as in
the agreed mock: you type a name, the set shows up as a ticked "New" row, and Save creates it
together with the dialog's other ticks and unticks in one transaction. A new set holds the
selected mods. It never turns mods on or parks them, and it doesn't become the active set. This
is the third commit on `feat/bulk-category-and-add-set`, after the bulk category and Add to
active mods commits.

## Phase 1: Inline "+ New set" row (tier: implementer)

- Dialog (`SetMembershipDialog.svelte`):
  - A **+ New set** row sits below the set list, after a separator.
  - Clicking it turns the row into a name field with a ticked box, **Add** and **✕**, and focuses
    the field. Enter or Add confirms. Esc or ✕ closes the row only; the dialog stays open.
  - The name is checked with `loadoutNameCheck` against your saved sets and the new rows already
    added. A duplicate counts as an error here, not as a "Replace?" prompt, and shows as
    "You already have a set called X." Add stays disabled while the name is invalid.
  - An added name becomes a ticked row with a **New** badge and the selection's mod count, and
    the **+ New set** row comes back so you can add another. Clicking a new row's box removes it.
  - **Tick all** and **Untick all** leave new rows alone.
  - Save is enabled when there is an edit or at least one new row. Cancel discards everything.
  - With no saved sets, the "No mod sets yet" empty state goes and only the **+ New set** row
    shows. Tick all and Untick all stay hidden then.
  - While a library change runs, **+ New set** is disabled with `lockReason` as its tooltip.
- Pure logic (`src/lib/modsets/membership.ts`):
  - Name validation for a new row (saved user sets plus pending names, case-insensitive).
  - The new sets' mod lists: the chosen tech names, in selection order.
  - `membershipMessage` gets new-set wording:
    - only new sets: "Saved 2 mods as Trucks." or "Saved 2 mods as 2 new sets."
    - combined: "Added 2 mods to Kinlaig and saved them as Trucks."
- Store (`modSetsStore.svelte.ts` `applyMembership`):
  - It takes the new set names along with `edits` and saves both in one call.
  - Active-mod changes stay driven by `edits` only. A new set never adds to `activeChange` and
    never touches `lastApplied`.
  - Undo puts the edited sets back and deletes the created sets, in one call. It refuses ("Can't
    undo: Trucks changed since.") when a created set was renamed, changed or deleted since, as it
    already does for edited sets.
- Backend: a new `db::save_membership(conn, edits, create, delete) -> Vec<i64>` and a
  `save_membership` command.
  - In one transaction it replaces the edited sets' mods (as `replace_loadout_mods` does),
    creates the new user sets and deletes the listed ids.
  - It is all or none, and it refuses, writing nothing, when a created name matches an existing
    user set case-insensitively (another window may have saved one meanwhile).
  - Save calls it with `create`, and Undo calls it with `delete`. `replace_loadout_mods` stays
    for its other callers.
- Wiring: the dialog's `onsave` becomes `onsave(edits, newSets)`. `App.svelte` `saveMembership`
  passes the new sets through, and `ViewHarness.svelte` follows the prop change if it renders
  the dialog.
- Files: `src-tauri/src/db.rs` (+ tests), `src-tauri/src/lib.rs` (command + registration),
  `src/lib/api.ts`, `src/lib/modsets/membership.ts` + `membership.test.ts`,
  `src/lib/modsets/modSetsStore.svelte.ts` + `modSetsStore.test.ts`,
  `src/lib/components/modsets/SetMembershipDialog.svelte` + `setMembership.test.ts`,
  `src/App.svelte`, and the `CLAUDE.md` feature line for Add to active mods (extended to say sets
  can be created from a selection).
- Verification:
  - `cargo test --manifest-path src-tauri/Cargo.toml db::` covers create + edit in one batch, all
    or none, refusing a duplicate name, and an Undo-shaped delete.
  - `npx vitest run src/lib/modsets src/lib/components/modsets`; dialog tests cover adding,
    rejecting a duplicate, removing a new row, the Save-enabled rule, the no-sets state and Esc
    on the row.
  - `npm run check`.

## Phase 2: Review and install (tier: reviewer)

- Review phase 1's diff for correctness.
  - Focus areas: the transaction refusing duplicates, Undo staleness for created sets, a new set
    never changing active mods or `lastApplied`, and focus/Esc handling inside the dialog (Esc
    on the row must not close the dialog).
  - Fix findings in place.
- Push the branch to `fork`, then reinstall with `silo-update --here` from the branch.
- Verification: `npm test` and `npm run check` green, `cargo test` green apart from the
  `organize::tests::volumes::mount_of_finds_the_volume_of_an_existing_folder` failure that
  `main` already has.
- In the installed app you then check:
  - select 2 mods → Mod sets… → + New set "Trucks" → Save;
  - Mod sets → My sets lists Trucks with 2 mods and the active count is unchanged;
  - Undo removes Trucks;
  - "Add to active mods" on Trucks works from a set without those mods.

## Risks / open questions

- None open. The decisions taken without asking you:
  - a duplicate name is an error, not Replace;
  - new sets keep selection order;
  - Undo deletes the created sets;
  - with no sets, the dialog shows only the + New set row.
