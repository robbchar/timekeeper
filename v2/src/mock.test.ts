import { describe, expect, it } from "vitest";
import type { Snapshot } from "./api";
import { invoke } from "./mock";

describe("mock invoke", () => {
  it("answers the idle prompt even when none is waiting", async () => {
    const snap = await invoke<Snapshot>("snapshot");
    expect(snap).toMatchObject({ idleSupported: true, idlePrompt: null });
    await expect(invoke("answer_idle_prompt", { keep: false })).resolves.toEqual(snap.status);
  });

  it("rejects with the message string, like Tauri", async () => {
    await expect(invoke("delete_entry", { entryId: 999999 })).rejects.toBe(
      "entry 999999 not found",
    );
  });

  it("seeds one project with Linear and GitHub", async () => {
    const snap = await invoke<Snapshot>("snapshot");
    expect(snap.projects.find((p) => p.id === 1)?.integrations.map((i) => i.config.kind)).toEqual([
      "linear",
      "github",
    ]);
    expect(snap.projects.find((p) => p.id === 2)?.integrations).toEqual([]);
  });

  it("adds an integration once per kind, enabled and unconfigured", async () => {
    await expect(invoke("add_integration", { projectId: 2, kind: "linear" })).resolves.toEqual({
      enabled: true,
      config: { kind: "linear", teamKey: null },
    });
    await expect(invoke("add_integration", { projectId: 2, kind: "linear" })).rejects.toBe(
      "project 2 already has a linear integration",
    );
    await invoke("remove_integration", { projectId: 2, kind: "linear" });
    await expect(invoke("add_integration", { projectId: 2, kind: "github" })).resolves.toEqual({
      enabled: true,
      config: { kind: "github", owner: "", repos: [] },
    });
    await invoke("remove_integration", { projectId: 2, kind: "github" });
  });

  it("normalizes a config like the core and returns it as stored", async () => {
    await invoke("add_integration", { projectId: 2, kind: "linear" });
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "linear", teamKey: " labs " },
      }),
    ).resolves.toEqual({ kind: "linear", teamKey: "LABS" });
    await expect(
      invoke("set_integration_config", { projectId: 2, config: { kind: "linear", teamKey: " " } }),
    ).resolves.toEqual({ kind: "linear", teamKey: null });
    await invoke("add_integration", { projectId: 2, kind: "github" });
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "github", owner: " acme-co ", repos: ["acme-co/web", " ", "WEB", "api"] },
      }),
    ).resolves.toEqual({ kind: "github", owner: "acme-co", repos: ["web", "api"] });
    const snap = await invoke<Snapshot>("snapshot");
    expect(snap.projects.find((p) => p.id === 2)?.integrations[1].config).toEqual({
      kind: "github",
      owner: "acme-co",
      repos: ["web", "api"],
    });
    await invoke("remove_integration", { projectId: 2, kind: "linear" });
    await invoke("remove_integration", { projectId: 2, kind: "github" });
  });

  it("refuses bad config the way the core does, as strings", async () => {
    await invoke("add_integration", { projectId: 2, kind: "linear" });
    await invoke("add_integration", { projectId: 2, kind: "github" });
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "linear", teamKey: "LA-BS" },
      }),
    ).rejects.toBe('a Linear team key is letters and digits, like LABS (got "LA-BS")');
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "github", owner: "-bad", repos: [] },
      }),
    ).rejects.toBe(
      'a GitHub owner is the org or user name from its URL, like acme-co (got "-bad")',
    );
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "github", owner: "acme-co", repos: ["a b"] },
      }),
    ).rejects.toBe('a repo is a name in acme-co, like web (got "a b")');
    await invoke("remove_integration", { projectId: 2, kind: "linear" });
    await expect(
      invoke("set_integration_config", {
        projectId: 2,
        config: { kind: "linear", teamKey: "LABS" },
      }),
    ).rejects.toBe("project 2 has no linear integration");
    await invoke("remove_integration", { projectId: 2, kind: "github" });
  });

  it("keeps only a hint of a credential, per project and kind", async () => {
    await invoke("add_integration", { projectId: 2, kind: "linear" });
    await expect(
      invoke("save_integration_credential", {
        projectId: 2,
        kind: "linear",
        secret: " lin_api_abcd1234 ",
      }),
    ).resolves.toEqual({ hint: "1234", account: "Mock Viewer", expires: null, warning: null });
    await expect(
      invoke("integration_credential_status", { projectId: 2, kind: "linear" }),
    ).resolves.toEqual({ hint: "1234" });
    await expect(
      invoke("integration_credential_status", { projectId: 2, kind: "github" }),
    ).resolves.toBeNull();
    await expect(
      invoke("integration_credential_status", { projectId: 1, kind: "linear" }),
    ).resolves.toBeNull();
    await expect(
      invoke("test_integration", { projectId: 2, kind: "linear" }),
    ).resolves.toMatchObject({ account: "Mock Viewer" });
    await invoke("remove_integration", { projectId: 2, kind: "linear" });
  });

  it("refuses a credential the provider wouldn't accept, as a string", async () => {
    await expect(
      invoke("save_integration_credential", { projectId: 1, kind: "linear", secret: "typo" }),
    ).rejects.toBe(
      "Linear didn't accept this key. Check that it's a personal API key that hasn't been revoked.",
    );
    await expect(
      invoke("save_integration_credential", { projectId: 1, kind: "github", secret: " " }),
    ).rejects.toBe("Paste a GitHub token first.");
    await expect(invoke("test_integration", { projectId: 1, kind: "github" })).rejects.toBe(
      "No GitHub token is saved.",
    );
  });

  it("refuses a rounding step or mode the backend wouldn't accept", async () => {
    await expect(
      invoke("set_project_rounding", { projectId: 1, minutes: 7, mode: "up" }),
    ).rejects.toBe("rounding step must be one of [5, 6, 10, 15, 30, 60] minutes (got 7)");
    await expect(
      invoke("set_project_rounding", { projectId: 1, minutes: 15, mode: "sideways" }),
    ).rejects.toBe('unknown rounding mode "sideways"');
    await invoke("set_project_rounding", { projectId: 1, minutes: 15, mode: "up" });
    const snap = await invoke<Snapshot>("snapshot");
    expect(snap.projects.find((p) => p.id === 1)).toMatchObject({
      roundingMinutes: 15,
      roundingMode: "up",
    });
  });

  it("suggests from enabled integrations, with a notice for a missing credential", async () => {
    const day = "2026-10-16";
    const withNotices = {
      lines: [],
      notices: [
        { source: "linear", message: "No Linear API key is saved." },
        { source: "github", message: "No GitHub token is saved." },
      ],
    };
    await expect(invoke("suggest_notes", { projectId: 1, day })).resolves.toEqual(withNotices);

    await invoke("save_integration_credential", {
      projectId: 1,
      kind: "linear",
      secret: "lin_api_abcd1234",
    });
    await expect(invoke("suggest_notes", { projectId: 1, day })).resolves.toEqual({
      lines: ["access (LABS-1)"],
      notices: [withNotices.notices[1]],
    });

    await invoke("save_integration_credential", {
      projectId: 1,
      kind: "github",
      secret: "github_pat_abcd1234",
    });
    await invoke("set_integration_enabled", { projectId: 1, kind: "linear", enabled: false });
    await expect(invoke("suggest_notes", { projectId: 1, day })).resolves.toEqual({
      lines: ["review (PR 302)"],
      notices: [],
    });
    await invoke("set_integration_enabled", { projectId: 1, kind: "github", enabled: false });
    await expect(invoke("suggest_notes", { projectId: 1, day })).resolves.toEqual({
      lines: [],
      notices: [],
    });
    await invoke("set_integration_enabled", { projectId: 1, kind: "linear", enabled: true });
    await invoke("set_integration_enabled", { projectId: 1, kind: "github", enabled: true });
  });

  it("drops the credential when the integration is removed", async () => {
    await invoke("save_integration_credential", {
      projectId: 1,
      kind: "github",
      secret: "github_pat_abcd1234",
    });
    await invoke("remove_integration", { projectId: 1, kind: "github" });
    await invoke("add_integration", { projectId: 1, kind: "github" });
    await expect(
      invoke("integration_credential_status", { projectId: 1, kind: "github" }),
    ).resolves.toBeNull();
  });
});
