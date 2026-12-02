// @vitest-environment jsdom
// Bulk Turn on / Park (#242): which selected mods change, the >25 confirmation (with counts), and
// the BulkBar that runs them.
import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/svelte";
import userEvent from "@testing-library/user-event";
import BulkBar from "./BulkBar.svelte";
import {
  BULK_CONFIRM_OVER,
  bulkChanges,
  bulkConfirm,
  categoryChanges,
  categoryToast,
  categoryUndoRefused,
  confirmBulkChange,
  overrideRows,
  saveEach,
  undoBlocked,
} from "./bulk";
import type { ConfirmOptions } from "../../ui/dialogs.svelte";

describe("bulkChanges", () => {
  const mods = ["A", "B", "C"].map((techName) => ({ techName }));
  it("leaves out the mods already as asked", () => {
    const active = new Set(["A"]);
    expect(bulkChanges(mods, true, active).map((m) => m.techName)).toEqual(["B", "C"]);
    expect(bulkChanges(mods, false, active).map((m) => m.techName)).toEqual(["A"]);
  });
});

describe("the >25 confirmation", () => {
  it("doesn't ask at 25 or fewer", async () => {
    const ask = vi.fn((_o: ConfirmOptions) => Promise.resolve(true));
    expect(bulkConfirm(BULK_CONFIRM_OVER, true, false)).toBeNull();
    expect(await confirmBulkChange(25, false, false, ask)).toBe(true);
    expect(ask).not.toHaveBeenCalled();
  });

  it("asks with the counts over 25, and Cancel stops it", async () => {
    const ask = vi.fn((_o: ConfirmOptions) => Promise.resolve(false));
    expect(await confirmBulkChange(26, false, false, ask)).toBe(false);
    expect(ask).toHaveBeenCalledTimes(1);
    expect(ask.mock.calls[0][0]).toMatchObject({
      title: "Park 26 mods?",
      confirm: "Park 26 mods",
      facts: [{ label: "Park", value: "26 mods" }],
    });
    const yes = vi.fn((_o: ConfirmOptions) => Promise.resolve(true));
    expect(await confirmBulkChange(40, true, true, yes)).toBe(true);
    const opts = yes.mock.calls[0][0];
    expect(opts.title).toBe("Turn on 40 mods?");
    expect(opts.body).toContain("cloud-synced");
  });
});

describe("BulkBar", () => {
  function setup(extra: Record<string, unknown> = {}) {
    const h = {
      onturnon: vi.fn(),
      onpark: vi.fn(),
      onfavorite: vi.fn(),
      onhide: vi.fn(),
      onmodsets: vi.fn(),
      onselectall: vi.fn(),
      onclear: vi.fn(),
    };
    render(BulkBar, { count: 12, shownCount: 140, ...h, ...extra });
    return { user: userEvent.setup(), ...h };
  }
  it("makes the action the selection needs the primary one (C15)", () => {
    const variant = (name: string) => screen.getByRole("button", { name }).className;
    setup({ count: 3, activeCount: 0 });
    expect(variant("Turn on")).toMatch(/btn-primary/);
    expect(variant("Park")).not.toMatch(/btn-primary/);
  });
  it("Park is primary when every selected mod is on", () => {
    const variant = (name: string) => screen.getByRole("button", { name }).className;
    setup({ count: 3, activeCount: 3 });
    expect(variant("Park")).toMatch(/btn-primary/);
    expect(variant("Turn on")).not.toMatch(/btn-primary/);
  });
  it("neither is primary for a mixed selection", () => {
    const variant = (name: string) => screen.getByRole("button", { name }).className;
    setup({ count: 3, activeCount: 1 });
    expect(variant("Park")).not.toMatch(/btn-primary/);
    expect(variant("Turn on")).not.toMatch(/btn-primary/);
  });
  it("clears the selection on Esc", async () => {
    const { user, onclear } = setup();
    screen.getByRole("button", { name: /turn on/i }).focus();
    await user.keyboard("{Escape}");
    expect(onclear).toHaveBeenCalledTimes(1);
  });


  it("shows the count and runs each action", async () => {
    const { user, ...h } = setup();
    expect(screen.getByRole("toolbar", { name: "Selected mods" })).toHaveTextContent("12 selected");
    await user.click(screen.getByRole("button", { name: "Turn on" }));
    await user.click(screen.getByRole("button", { name: "Park" }));
    await user.click(screen.getByRole("button", { name: "Favorite" }));
    await user.click(screen.getByRole("button", { name: "Hide" }));
    await user.click(screen.getByRole("button", { name: "Mod sets…" }));
    await user.click(screen.getByRole("button", { name: "Select all 140 shown" }));
    await user.click(screen.getByRole("button", { name: "Clear" }));
    expect(h.onturnon).toHaveBeenCalledTimes(1);
    expect(h.onpark).toHaveBeenCalledTimes(1);
    expect(h.onfavorite).toHaveBeenCalledWith(true);
    expect(h.onhide).toHaveBeenCalledWith(true);
    expect(h.onmodsets).toHaveBeenCalledTimes(1);
    expect(h.onselectall).toHaveBeenCalledTimes(1);
    expect(h.onclear).toHaveBeenCalledTimes(1);
  });

  it("Remove… runs onremove (#429)", async () => {
    const onremove = vi.fn();
    const { user } = setup({ onremove });
    await user.click(screen.getByRole("button", { name: "Remove…" }));
    expect(onremove).toHaveBeenCalledTimes(1);
  });

  it("Remove… is off while another library change runs", () => {
    setup({ onremove: vi.fn(), writeReason: "Silo is moving mods." });
    expect(screen.getByRole("button", { name: "Remove…" })).toBeDisabled();
  });

  it("Skip updates switches update checks off, and back on when every selected mod is off (#333)", async () => {
    const onskipupdates = vi.fn();
    const first = setup({ onskipupdates });
    await first.user.click(screen.getByRole("button", { name: "Skip updates" }));
    expect(onskipupdates).toHaveBeenLastCalledWith(true);
    document.body.innerHTML = "";
    const second = setup({ onskipupdates, allSkipUpdates: true });
    await second.user.click(screen.getByRole("button", { name: "Check updates" }));
    expect(onskipupdates).toHaveBeenLastCalledWith(false);
  });

  it("flips Favorite / Hide when every selected mod already is one, and turns off switching during a write", async () => {
    const { user, ...h } = setup({ allFavorite: true, allHidden: true, writeReason: "Silo is moving mods.", allShownSelected: true });
    await user.click(screen.getByRole("button", { name: "Remove favorite" }));
    await user.click(screen.getByRole("button", { name: "Unhide" }));
    expect(h.onfavorite).toHaveBeenCalledWith(false);
    expect(h.onhide).toHaveBeenCalledWith(false);
    expect(screen.getByRole("button", { name: "Turn on" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Park" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Select all 140 shown" })).toBeDisabled();
  });
});

describe("BulkBar Category…", () => {
  it("lists the items it's given and hands back the picked one", async () => {
    const oncategory = vi.fn();
    const categoryItems = [
      { id: "Maps", label: "Maps", icon: "check" as const },
      { id: "Tractors", label: "Tractors" },
      { id: "silo:reset-category", label: "Use Silo's category", icon: "undo" as const, separatorBefore: true },
    ];
    render(BulkBar, {
      count: 2,
      shownCount: 10,
      onturnon: vi.fn(),
      onpark: vi.fn(),
      onfavorite: vi.fn(),
      onhide: vi.fn(),
      onmodsets: vi.fn(),
      onselectall: vi.fn(),
      onclear: vi.fn(),
      categoryItems,
      oncategory,
    });
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Category…" }));
    expect(screen.getAllByRole("menuitem").map((el) => el.textContent?.trim())).toEqual([
      "Maps",
      "Tractors",
      "Use Silo's category",
    ]);
    await user.click(screen.getByRole("menuitem", { name: "Tractors" }));
    expect(oncategory).toHaveBeenCalledWith("Tractors");
  });

  it("has no Category… button without items", () => {
    render(BulkBar, {
      count: 2,
      shownCount: 10,
      onturnon: vi.fn(),
      onpark: vi.fn(),
      onfavorite: vi.fn(),
      onhide: vi.fn(),
      onmodsets: vi.fn(),
      onselectall: vi.fn(),
      onclear: vi.fn(),
    });
    expect(screen.queryByRole("button", { name: "Category…" })).toBeNull();
  });
});

describe("bulk category (categoryChanges / overrideRows / undoBlocked)", () => {
  const tractors = { category: "Tractors", subcategory: null };
  const mods = [
    { techName: "A", category: "Tractors" }, // Silo already files it there: skipped
    { techName: "B", category: "Maps" }, // overridden to Maps
    { techName: "C", category: "Implements" }, // no override
    { techName: "B", category: "Maps" }, // the same mod twice: once
  ];
  const overrides = { B: { category: "Maps", subcategory: null } };

  it("leaves out the mods already in the category, and each mod comes once", () => {
    const ch = categoryChanges(mods, tractors, overrides);
    expect(ch).toEqual([
      { techName: "B", before: { category: "Maps", subcategory: null }, after: tractors },
      { techName: "C", before: undefined, after: tractors },
    ]);
  });

  it("Silo's category clears only the mods that have an override", () => {
    const ch = categoryChanges(mods, undefined, overrides);
    expect(ch).toEqual([{ techName: "B", before: { category: "Maps", subcategory: null }, after: undefined }]);
    expect(overrideRows(ch, "after")).toEqual([{ techName: "B", category: "", subcategory: null }]);
  });

  it("writes the pick, and Undo writes back each mod's override or its absence", () => {
    const ch = categoryChanges(mods, tractors, overrides);
    expect(overrideRows(ch, "after")).toEqual([
      { techName: "B", category: "Tractors", subcategory: null },
      { techName: "C", category: "Tractors", subcategory: null },
    ]);
    expect(overrideRows(ch, "before")).toEqual([
      { techName: "B", category: "Maps", subcategory: null },
      { techName: "C", category: "", subcategory: null },
    ]);
  });

  it("Undo is blocked for a mod whose override changed since", () => {
    const ch = categoryChanges(mods, tractors, overrides);
    expect(undoBlocked(ch, { B: tractors, C: tractors })).toEqual([]);
    expect(undoBlocked(ch, { B: tractors, C: { category: "Maps", subcategory: null } }).map((c) => c.techName)).toEqual([
      "C",
    ]);
    // Put back to Silo's category since: also a change.
    expect(undoBlocked(ch, { B: tractors }).map((c) => c.techName)).toEqual(["C"]);
    // After "Use Silo's category", a new override blocks Undo.
    const reset = categoryChanges(mods, undefined, overrides);
    expect(undoBlocked(reset, {})).toEqual([]);
    expect(undoBlocked(reset, { B: tractors })).toHaveLength(1);
  });

  it("says what moved", () => {
    expect(categoryToast(14, tractors)).toBe("Moved 14 mods to Tractors.");
    expect(categoryToast(1, tractors)).toBe("Moved 1 mod to Tractors.");
    expect(categoryToast(3, undefined)).toBe("Put 3 mods back in Silo's category.");
    expect(categoryUndoRefused(1)).toBe("Couldn't undo: 1 of these mods has a different category now.");
    expect(categoryUndoRefused(2)).toBe("Couldn't undo: 2 of these mods have a different category now.");
  });
});

describe("saveEach (bulk Favorite / Hide)", () => {
  it("carries on past a failure and says which rows were written", async () => {
    const err = new Error("db locked");
    const save = vi.fn(async (r: { techName: string }) => {
      if (r.techName === "B") throw err;
    });
    const rows = ["A", "B", "C"].map((techName) => ({ techName }));
    const res = await saveEach(rows, save);
    expect(save).toHaveBeenCalledTimes(3);
    expect(res.written.map((r) => r.techName)).toEqual(["A", "C"]);
    expect(res.failed.map((r) => r.techName)).toEqual(["B"]);
    expect(res.error).toBe(err);
  });

  it("all saved: no error", async () => {
    const res = await saveEach([1, 2], async () => {});
    expect(res).toEqual({ written: [1, 2], failed: [], error: null });
  });
});
