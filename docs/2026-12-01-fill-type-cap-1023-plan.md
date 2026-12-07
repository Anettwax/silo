# Fill-type limit: 255 → 1023

FS25 patch 1.25.1.0 raised the fill-type limit from 255 to 1023 (official changelog: "Increased
fill type limit from 255 to 1023"; the official SDK source has `addFillType` refuse past
`2 ^ FillTypeManager.SEND_NUM_BITS - 1`, `FillTypeManager.lua:316`). Internal note, never to be
quoted in the issue, PR, commit or code: the decompiled 1.25.1.0 scripts (`Reference/FS25_Lua`)
set `SEND_NUM_BITS = 10`, which agrees. Silo still hardcodes
`filltypes::CAP = 255`, so anyone on 1.25.1+ with more than 255 material types gets a false
"Possibly more material types than the game supports" warning in Diagnose → Conflicts. Fix: set
the cap to 1023. The log triage (`logscan`) already reads the limit from the game's own error
line, so it needs no change and still reports the real limit for anyone on an older patch.

## Phase 1: Raise the cap and rescale its tests (tier: implementer)

- Deliverable: `CAP = 1023`, with docs, tests and changelog matching. Users on 1.25.1+ no longer
  see the warning until their setup really nears 1023.
- Files touched:
  - `src-tauri/src/filltypes.rs`: `CAP` to 1023. Rewrite the module doc: the limit is 1023
    since 1.25.1.0 (cite the official changelog line), 255 before; keep the existing
    `FillTypeManager.lua:316` formula citation. Nothing from the decompiled scripts goes in.
    Keep the 1.25.0 measurements (182 base,
    230 with every DLC, SoilFertilizer lost 10) and label them as measured under the old limit.
  - `filltypes.rs` tests that depend on the cap value: `the_measured_overflow_is_a_warning`,
    `exact_overflow_is_critical_and_room_says_nothing`, `script_lists_are_an_estimate`,
    `map_specific_lists_count_only_on_their_map`, `nearly_full_is_a_note`,
    `explanations_are_plain_words`. Build the counts from `CAP` (for example,
    `many("H", CAP - 178 + 3)`) so they don't break again if the limit changes. The measured
    1.25.0 setup (265 in all) becomes a test that it now fits with no note.
  - `src-tauri/src/conflicts.rs` tests whose fixtures write 80 fill types to cross 255 (the
    ones asserting `fillTypeCap` is `critical`, about lines 905, 1052 and 1146). Scale the
    fixtures from `filltypes::CAP`. Keep each test's point unchanged, including the
    height-type exactness that depends on a fill overflow.
  - Comments: `conflicts.rs:11`, `heighttypes.rs:120`, `src/lib/types.ts:461`,
    `src/lib/diagnose/conflictCopy.ts:73` ("255" → "1023").
  - `CHANGELOG.md`: under `## [Unreleased]` → `### Fixed`, an entry for players saying the
    Material types check now uses the 1023 limit from FS25 1.25.1.0, so the false warning is
    gone. The 1.0.x entry that mentions 255 stays as it is, because it's history.
- Verification: `cargo test filltypes` and `cargo test conflicts` in `src-tauri/`, plus
  `npm test -- diagnose` for the copy tests. Afterwards
  `grep -rn "255" src-tauri/src/filltypes.rs src-tauri/src/conflicts.rs` shows only the
  historical 1.25.0 notes.

## Phase 2: Full CI gate and a real-library check (tier: coder)

- Deliverable: no code changes, just proof that the change passes CI and fixes the user's case.
- Run what CI runs (CONTRIBUTING.md): `npm ci`, `npm test`, `npm run build`, then in
  `src-tauri/`: `cargo fmt --all --check`,
  `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo audit`.
- Real library: `npm run tauri:dev` against this machine's mods folder. Diagnose → Conflicts no
  longer shows "Possibly more material types than the game supports". Record the total from the
  Material types explanation, if it still shows as a note. This step only reads: nothing is
  written to game files.

## Contributing it upstream

`HLLMR-VENTURES/silo` is someone else's repo, and the account `Anettwax` has read access only.
The open-source flow is therefore fork → branch → PR. The maintainer reviews and merges; we never
merge.

1. Issue first: CONTRIBUTING.md asks for one, using the bug template. Post the draft below after
   you've read and approved it, with
   `gh issue create -R HLLMR-VENTURES/silo --label bug --title "<title>" --body-file <draft>`.
   Fill in the placeholders before posting.
2. Fork: `gh repo fork HLLMR-VENTURES/silo --remote --remote-name fork`. This creates
   `Anettwax/silo` on GitHub and adds it as the `fork` remote. `origin` stays the upstream.
   Run it only when you say so (see open questions).
3. Branch: from the latest upstream `main` (`git fetch origin`, then
   `git switch -c fix/fill-type-cap-1023 origin/main`). The checkout is on a detached
   `v1.0.8` today, which is one commit behind `main`.
4. Commit Phase 1 with the files staged by name:
   `fix(conflicts): use FS25 1.25.1's 1023 fill-type limit (#<issue>)`, ending with the
   `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` trailer.
5. Push to the fork: `git push -u fork fix/fill-type-cap-1023`.
6. Open the PR: `gh pr create -R HLLMR-VENTURES/silo --base main --head Anettwax:fix/fill-type-cap-1023`.
   Fill in the repo's template: what and why, `Fixes #<issue>`, the checklist ticked from the
   Phase 2 results, and the real-library result under "Notes for reviewers".
7. CI runs on the PR. If the maintainer asks for changes, commit them to the same branch and
   push again; the PR updates automatically.

### Issue draft

**Title:** Material types check still uses the 255 limit; FS25 1.25.1.0 raised it to 1023

```markdown
## What happened

Diagnose → Conflicts warns "Possibly more material types than the game supports" against a
limit of 255. FS25 patch 1.25.1.0 raised the fill-type limit to 1023
(https://www.farming-simulator.com/changelogs/fs25.php: "Increased fill type limit from 255 to
1023"). Silo still has `filltypes::CAP = 255`
(`src-tauri/src/filltypes.rs`), so on a current game the warning shows when nothing will be
skipped.

## Steps to reproduce

1. Run FS25 1.25.1.0 (Steam, through Proton).
2. Enable a mod set whose material-type total is above 255 but well under 1023.
3. Open Diagnose → Conflicts.

**Expected:** no Material types warning (or one measured against 1023).
**Actual:** "Possibly more material types than the game supports":

> <PASTE: the full Material types text from Diagnose → Conflicts, with its counts>

## Environment

- **OS & version:** CachyOS Linux (kernel 7.3), KDE Plasma 6.7 (Wayland); FS25 Steam
  1.25.1.0 through Proton
- **Silo version:** v1.0.8
- **Installed build or built from source?** Built from source (the `v1.0.8` tag), release build

## Silo's diagnostics

```
<PASTE: Help → Report a problem copies it, with your user name removed>
```

## Game log

My last session's `log.txt` (2026-11-30) has the header `Game-Version: 1.25.1.0` and no
`FillTypeManager.addFillType too many fill types` line, so the game didn't skip any fill types.

## Anything else

The log triage already reads the limit from the game's own error line, so it is unaffected.
Players on a patch older than 1.25.1.0 still have the 255 limit. I'd raise the cap to 1023 and
let the log triage cover older installs. I can open a PR for this.
```

## Risks / open questions

- Players still on FS25 older than 1.25.1.0 (with the limit at 255) lose the warning before
  launch. The log triage still names the problem after a run. Accepted as option 1.
- Posting the issue: wait for your approval of the draft above.
- Fork (`Anettwax/silo`, public): not approved yet. Step 2 waits for your go-ahead.
