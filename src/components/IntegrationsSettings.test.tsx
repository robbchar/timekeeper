import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, Integration, IntegrationConfig, Project } from "../api";
import { IntegrationsSettings } from "./IntegrationsSettings";

vi.mock("../api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../api")>()),
  api: {
    addIntegration: vi.fn(),
    setIntegrationEnabled: vi.fn(() => Promise.resolve()),
    setIntegrationConfig: vi.fn((_: number, config: IntegrationConfig) => Promise.resolve(config)),
    removeIntegration: vi.fn(() => Promise.resolve()),
    integrationCredentialStatus: vi.fn(() => Promise.resolve({ hint: "a1b2" })),
    saveIntegrationCredential: vi.fn(),
    testIntegration: vi.fn(),
  },
}));

const linear: Integration = { enabled: true, config: { kind: "linear", teamKey: "GRE" } };
const github: Integration = {
  enabled: true,
  config: { kind: "github", owner: "acme-co", repos: ["web", "api"] },
};
const project = (id: number, name: string, integrations: Integration[], archived = false) =>
  ({
    id,
    name,
    color: "teal",
    archived,
    integrations,
    roundingMinutes: null,
    roundingMode: "nearest",
  }) satisfies Project;

const elevate = project(1, "Elevate", [linear, github]);
const previvor = project(2, "Previvor", []);
const old = project(3, "Old client", [linear], true);
const never = <T,>() => new Promise<T>(() => {});

function setup(projects: Project[] = [elevate, previvor, old]) {
  const onChanged = vi.fn(() => Promise.resolve());
  const onError = vi.fn();
  render(<IntegrationsSettings projects={projects} onChanged={onChanged} onError={onError} />);
  return { onChanged, onError };
}

const row = (kind: string, name = "Elevate") =>
  screen.getByRole("group", { name: `${kind} for ${name}` });
const field = (label: string) => screen.getByLabelText(label);
const addSelect = (name: string) => screen.getByLabelText(`Add integration to ${name}`);

describe("IntegrationsSettings", () => {
  beforeEach(() => vi.clearAllMocks());

  it("lists active projects with their integrations", async () => {
    setup();
    expect(screen.getByRole("heading", { name: "Integrations" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Elevate" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Old client" })).toBeNull();
    expect(field("Linear team key for Elevate")).toHaveValue("GRE");
    expect(field("GitHub owner for Elevate")).toHaveValue("acme-co");
    expect(field("GitHub repos for Elevate")).toHaveValue("web, api");
    expect(
      await within(row("GitHub")).findByText("Key ••••a1b2".replace("Key", "Token")),
    ).toBeInTheDocument();
  });

  describe("adding", () => {
    it("adds a kind and then offers only the missing ones", async () => {
      vi.mocked(api.addIntegration).mockResolvedValueOnce({
        enabled: true,
        config: { kind: "github", owner: "", repos: [] },
      });
      const { onChanged } = setup([previvor, project(4, "Solo", [linear])]);
      const select = addSelect("Previvor");
      expect(
        within(select)
          .getAllByRole("option")
          .map((o) => o.textContent),
      ).toEqual(["Add integration", "Linear", "GitHub"]);
      fireEvent.change(select, { target: { value: "github" } });

      expect(api.addIntegration).toHaveBeenCalledExactlyOnceWith(2, "github");
      await waitFor(() => expect(onChanged).toHaveBeenCalled());
      expect(
        within(addSelect("Solo"))
          .getAllByRole("option")
          .map((o) => o.textContent),
      ).toEqual(["Add integration", "GitHub"]);
    });

    it("hides the select once a project has both", () => {
      setup();
      expect(screen.queryByLabelText("Add integration to Elevate")).toBeNull();
    });

    it("reports a failed add", async () => {
      vi.mocked(api.addIntegration).mockRejectedValueOnce("database is locked");
      const { onError, onChanged } = setup();
      fireEvent.change(addSelect("Previvor"), { target: { value: "linear" } });
      await waitFor(() => expect(onError).toHaveBeenCalledWith("database is locked"));
      expect(onChanged).not.toHaveBeenCalled();
    });
  });

  describe("a row", () => {
    it("toggles enabled", async () => {
      const { onChanged } = setup();
      fireEvent.click(
        within(row("GitHub")).getByRole("checkbox", { name: "GitHub enabled for Elevate" }),
      );
      expect(api.setIntegrationEnabled).toHaveBeenCalledExactlyOnceWith(1, "github", false);
      await waitFor(() => expect(onChanged).toHaveBeenCalled());
    });

    it("reverts the toggle when saving fails", async () => {
      vi.mocked(api.setIntegrationEnabled).mockRejectedValueOnce("locked");
      const { onError } = setup();
      const box = screen.getByRole("checkbox", { name: "Linear enabled for Elevate" });
      fireEvent.click(box);
      await waitFor(() => expect(onError).toHaveBeenCalledWith("locked"));
      expect(box).toBeChecked();
    });

    it("saves the Linear team key on Enter, whole config", async () => {
      setup();
      const box = field("Linear team key for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: " eng " } });
      fireEvent.keyDown(box, { key: "Enter" });
      expect(api.setIntegrationConfig).toHaveBeenCalledExactlyOnceWith(1, {
        kind: "linear",
        teamKey: "ENG",
      });
      await waitFor(() => expect(box).toHaveValue("ENG"));
    });

    it("clears the Linear team key when blanked", () => {
      setup();
      const box = field("Linear team key for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "" } });
      fireEvent.blur(box);
      expect(api.setIntegrationConfig).toHaveBeenCalledExactlyOnceWith(1, {
        kind: "linear",
        teamKey: null,
      });
    });

    it("saves the GitHub owner with the existing repos", () => {
      setup();
      const box = field("GitHub owner for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "other-org" } });
      fireEvent.blur(box);
      expect(api.setIntegrationConfig).toHaveBeenCalledExactlyOnceWith(1, {
        kind: "github",
        owner: "other-org",
        repos: ["web", "api"],
      });
    });

    it("saves comma-separated repos with the existing owner", () => {
      setup();
      const box = field("GitHub repos for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "web, api ,, docs" } });
      fireEvent.keyDown(box, { key: "Enter" });
      expect(api.setIntegrationConfig).toHaveBeenCalledExactlyOnceWith(1, {
        kind: "github",
        owner: "acme-co",
        repos: ["web", "api", "docs"],
      });
    });

    it("doesn't save an unchanged field", () => {
      setup();
      const box = field("GitHub repos for Elevate");
      box.focus();
      fireEvent.blur(box);
      expect(api.setIntegrationConfig).not.toHaveBeenCalled();
    });

    it("cancels an edit on Escape", () => {
      setup();
      const box = field("Linear team key for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "ENG" } });
      fireEvent.keyDown(box, { key: "Escape" });
      expect(api.setIntegrationConfig).not.toHaveBeenCalled();
      expect(box).toHaveValue("GRE");
    });

    it("reports a refused save and keeps the draft", async () => {
      vi.mocked(api.setIntegrationConfig).mockRejectedValueOnce("bad team key");
      const { onError } = setup();
      const box = field("Linear team key for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "la-bs" } });
      fireEvent.keyDown(box, { key: "Enter" });
      await waitFor(() => expect(onError).toHaveBeenCalledWith("bad team key"));
      expect(box).toHaveValue("la-bs");
    });

    it("toggles while a config save is still pending", async () => {
      vi.mocked(api.setIntegrationConfig).mockImplementationOnce(never);
      const { onError } = setup();
      const box = field("Linear team key for Elevate");
      box.focus();
      fireEvent.change(box, { target: { value: "ENG" } });
      fireEvent.blur(box);
      fireEvent.click(screen.getByRole("checkbox", { name: "Linear enabled for Elevate" }));
      expect(api.setIntegrationEnabled).toHaveBeenCalledExactlyOnceWith(1, "linear", false);
      expect(onError).not.toHaveBeenCalled();
    });
  });

  describe("removing", () => {
    it("names the credential for the kind", () => {
      setup();
      fireEvent.click(screen.getByRole("button", { name: "Remove Linear from Elevate" }));
      expect(
        screen.getByText("Remove Linear from Elevate? Its key is deleted too."),
      ).toBeInTheDocument();
    });

    it("asks first, then removes the integration", async () => {
      const { onChanged } = setup();
      fireEvent.click(screen.getByRole("button", { name: "Remove GitHub from Elevate" }));
      expect(
        screen.getByText("Remove GitHub from Elevate? Its token is deleted too."),
      ).toBeInTheDocument();
      expect(api.removeIntegration).not.toHaveBeenCalled();

      fireEvent.click(screen.getByRole("button", { name: "Remove" }));
      expect(api.removeIntegration).toHaveBeenCalledExactlyOnceWith(1, "github");
      await waitFor(() => expect(onChanged).toHaveBeenCalled());
    });

    it("Cancel keeps it", () => {
      setup();
      fireEvent.click(screen.getByRole("button", { name: "Remove GitHub from Elevate" }));
      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(api.removeIntegration).not.toHaveBeenCalled();
      expect(
        screen.getByRole("button", { name: "Remove GitHub from Elevate" }),
      ).toBeInTheDocument();
    });

    it("reports a failed removal and doesn't refresh", async () => {
      vi.mocked(api.removeIntegration).mockRejectedValueOnce("Access is denied.");
      const { onError, onChanged } = setup();
      fireEvent.click(screen.getByRole("button", { name: "Remove GitHub from Elevate" }));
      fireEvent.click(screen.getByRole("button", { name: "Remove" }));
      await waitFor(() => expect(onError).toHaveBeenCalledWith("Access is denied."));
      expect(onChanged).not.toHaveBeenCalled();
    });
  });

  it("names credential controls by project", async () => {
    vi.mocked(api.integrationCredentialStatus).mockResolvedValue({ hint: "9f3c" });
    const second = project(2, "Previvor", [github]);
    setup([elevate, second]);
    for (const action of ["Test", "Replace"]) {
      expect(
        await screen.findByRole("button", { name: `${action} GitHub for Elevate` }),
      ).toBeInTheDocument();
      expect(
        screen.getByRole("button", { name: `${action} GitHub for Previvor` }),
      ).toBeInTheDocument();
    }
    fireEvent.click(screen.getByRole("button", { name: "Replace GitHub for Previvor" }));
    expect(screen.getByLabelText("GitHub token for Previvor")).toHaveAttribute("type", "password");
    expect(screen.getByRole("button", { name: "Save GitHub for Previvor" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel GitHub for Previvor" })).toBeInTheDocument();
    expect(screen.queryByLabelText("GitHub token for Elevate")).toBeNull();
  });

  it("moves focus into the removal confirm and back on Cancel", () => {
    setup();
    fireEvent.click(screen.getByRole("button", { name: "Remove GitHub from Elevate" }));
    expect(
      screen.getByRole("group", { name: "Remove GitHub from Elevate? Its token is deleted too." }),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(screen.getByRole("button", { name: "Remove GitHub from Elevate" })).toHaveFocus();
  });

  it("asks for the owner first when a GitHub integration has none", async () => {
    vi.mocked(api.integrationCredentialStatus).mockResolvedValue(null);
    setup([
      project(5, "Fresh", [{ enabled: true, config: { kind: "github", owner: "", repos: [] } }]),
    ]);
    expect(await screen.findByText("Set the owner first.")).toBeInTheDocument();
    expect(screen.queryByLabelText("GitHub token for Fresh")).toBeNull();
  });
});
