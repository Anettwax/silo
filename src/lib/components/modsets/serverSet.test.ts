import { describe, expect, it } from "vitest";
import {
  changeText,
  downloadNames,
  installedFor,
  modsText,
  reportText,
  rowStatusText,
  serverCounts,
  serverHost,
  summariseDiff,
} from "./serverSet";
import type { ModEntry, ServerChange, ServerDiff, ServerMod, ServerRow, ServerSetReport } from "../../types";

function mod(techName: string, over: Partial<ServerMod> = {}): ServerMod {
  return {
    fileName: `${techName}.zip`,
    techName,
    name: techName.replace("FS25_", ""),
    version: "1.0.0.0",
    author: "Someone",
    sizeLabel: "1.00 MB",
    modhub: true,
    active: true,
    ...over,
  };
}

function row(techName: string, status: ServerRow["status"], modhub: boolean, localVersion: string | null = null): ServerRow {
  return { ...mod(techName, { modhub }), status, downloadable: !modhub, localVersion };
}

const rows: ServerRow[] = [
  row("FS25_HubHave", "present", true, "1.0.0.0"),
  row("FS25_HubOld", "outdated", true, "0.9"),
  row("FS25_HubGone", "missing", true),
  row("FS25_OwnHave", "present", false, "1.0.0.0"),
  row("FS25_OwnOld", "outdated", false, "0.9"),
  row("FS25_OwnGone", "missing", false),
];

describe("serverCounts", () => {
  it("counts the statuses and the ModHub split", () => {
    expect(serverCounts(rows)).toEqual({
      total: 6,
      have: 2,
      outdated: 2,
      missing: 2,
      nonModhub: 3,
      modhub: 3,
      needNonModhub: 2,
      needModhub: 2,
    });
  });

  it("is all zeros for no rows", () => {
    expect(serverCounts([])).toEqual({
      total: 0,
      have: 0,
      outdated: 0,
      missing: 0,
      nonModhub: 0,
      modhub: 0,
      needNonModhub: 0,
      needModhub: 0,
    });
  });
});

describe("downloadNames", () => {
  it("takes the missing and outdated non-ModHub mods by default", () => {
    expect(downloadNames(rows, { nonModhub: true, modhub: false })).toEqual(["FS25_OwnOld", "FS25_OwnGone"]);
  });

  it("adds the ModHub ones when asked, and never a mod you already have", () => {
    expect(downloadNames(rows, { nonModhub: true, modhub: true })).toEqual([
      "FS25_HubOld",
      "FS25_HubGone",
      "FS25_OwnOld",
      "FS25_OwnGone",
    ]);
  });

  it("takes only the ModHub mods when only that box is ticked, and nothing when neither is", () => {
    expect(downloadNames(rows, { nonModhub: false, modhub: true })).toEqual(["FS25_HubOld", "FS25_HubGone"]);
    expect(downloadNames(rows, { nonModhub: false, modhub: false })).toEqual([]);
  });
});

describe("serverHost", () => {
  it("gives the host and port of a page address", () => {
    expect(serverHost("http://192.0.2.10:8370/mods.html?lang=en")).toBe("192.0.2.10:8370");
    expect(serverHost("https://farm.example.com/mods.html")).toBe("farm.example.com");
  });

  it("accepts a bare host:port and returns anything unreadable as it is", () => {
    expect(serverHost("10.0.0.5:8080")).toBe("10.0.0.5:8080");
    expect(serverHost("")).toBe("");
    expect(serverHost("http://")).toBe("http://");
  });
});

describe("rowStatusText", () => {
  it("says what the local copy is", () => {
    expect(rowStatusText({ status: "present", localVersion: "1.0.0.0" })).toBe("Have it");
    expect(rowStatusText({ status: "missing", localVersion: null })).toBe("Missing");
    expect(rowStatusText({ status: "outdated", localVersion: "V.0.9" })).toBe("Outdated (yours 0.9)");
    expect(rowStatusText({ status: "outdated", localVersion: null })).toBe("Outdated");
  });
});

describe("summariseDiff", () => {
  const empty: ServerDiff = { added: [], removed: [], changed: [] };

  it("says No changes for an empty diff", () => {
    expect(summariseDiff(empty)).toEqual({ added: 0, removed: 0, changed: 0, empty: true, text: "No changes" });
  });

  it("lists only the kinds that have entries", () => {
    const change: ServerChange = { techName: "FS25_A", from: mod("FS25_A"), to: mod("FS25_A", { version: "2" }) };
    expect(summariseDiff({ ...empty, added: [mod("FS25_B"), mod("FS25_C")] }).text).toBe("2 added");
    const s = summariseDiff({ added: [mod("FS25_B")], removed: [mod("FS25_D")], changed: [change, change, change] });
    expect(s.text).toBe("1 added, 1 removed, 3 changed");
    expect(s.empty).toBe(false);
  });
});

describe("changeText", () => {
  it("shows from → to for a new version", () => {
    const c: ServerChange = { techName: "FS25_A", from: mod("FS25_A"), to: mod("FS25_A", { version: "V.1.2.0.0" }) };
    expect(changeText(c)).toBe("1.0.0.0 → 1.2.0.0");
  });

  it("says re-uploaded when only the size changed", () => {
    const c: ServerChange = {
      techName: "FS25_A",
      from: mod("FS25_A", { sizeLabel: "11.65 MB" }),
      to: mod("FS25_A", { sizeLabel: "11.70 MB" }),
    };
    expect(changeText(c)).toBe("re-uploaded at 1.0.0.0 (11.65 MB → 11.70 MB)");
  });
});

describe("reportText", () => {
  const base: ServerSetReport = { installed: 0, updated: 0, present: 0, skipped: 0, failed: 0, rows: [] };

  it("reads the counts as a sentence", () => {
    expect(reportText({ ...base, installed: 10 })).toBe("Downloaded 10 mods.");
    expect(reportText({ ...base, installed: 1, updated: 2, failed: 1 })).toBe("Downloaded 1 mod, updated 2; 1 failed.");
  });

  it("says when nothing happened", () => {
    expect(reportText(base)).toBe("Nothing to download.");
  });
});

describe("installedFor", () => {
  it("carries the file so an outdated copy can be replaced", () => {
    const m = { techName: "FS25_A", version: "1.0", path: "/mods/FS25_A.zip", size: 5, mtimeMs: 7 } as ModEntry;
    expect(installedFor([m])).toEqual([{ techName: "FS25_A", version: "1.0", path: "/mods/FS25_A.zip", size: 5, mtimeMs: 7 }]);
  });
});

describe("modsText", () => {
  it("counts with the right noun", () => {
    expect(modsText(1)).toBe("1 mod");
    expect(modsText(1204)).toBe("1,204 mods");
  });
});
