import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, Connected, IntegrationKind } from "../api";
import { IntegrationCredential } from "./IntegrationCredential";

vi.mock("../api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../api")>()),
  api: {
    integrationCredentialStatus: vi.fn(),
    saveIntegrationCredential: vi.fn(),
    testIntegration: vi.fn(),
  },
}));

const connected = (c: Partial<Connected> = {}): Connected => ({
  hint: "9f3c",
  account: "robb",
  expires: null,
  warning: null,
  ...c,
});
const never = <T,>() => new Promise<T>(() => {});

function setup(kind: IntegrationKind, hint: string | null = null, ready = true) {
  current = kind;
  vi.mocked(api.integrationCredentialStatus).mockResolvedValue(hint === null ? null : { hint });
  const onError = vi.fn();
  render(
    <IntegrationCredential
      projectId={7}
      projectName="Elevate"
      kind={kind}
      ready={ready}
      onError={onError}
    />,
  );
  return { onError };
}

const box = (label: string) => screen.findByLabelText(`${label} for Elevate`);
const KIND_NAME = { linear: "Linear", github: "GitHub" };
let current: IntegrationKind = "github";
const button = (name: string) =>
  screen.getByRole("button", { name: `${name} ${KIND_NAME[current]} for Elevate` });

describe("IntegrationCredential", () => {
  beforeEach(() => vi.resetAllMocks());

  it("asks for a token as a password and saves it", async () => {
    vi.mocked(api.saveIntegrationCredential).mockResolvedValueOnce(connected());
    setup("github");
    const input = await box("GitHub token");
    expect(input).toHaveAttribute("type", "password");
    expect(button("Save")).toBeDisabled();

    fireEvent.change(input, { target: { value: "github_pat_secret9f3c" } });
    fireEvent.click(button("Save"));

    expect(await screen.findByText("Connected as robb")).toBeInTheDocument();
    expect(api.saveIntegrationCredential).toHaveBeenCalledExactlyOnceWith(
      7,
      "github",
      "github_pat_secret9f3c",
    );
    expect(screen.getByText("Token ••••9f3c")).toBeInTheDocument();
    expect(screen.queryByLabelText("GitHub token for Elevate")).toBeNull();
    expect(document.body.textContent).not.toContain("github_pat_secret9f3c");
    expect(button("Test")).toBeInTheDocument();
    expect(button("Replace")).toBeInTheDocument();
  });

  it("shows when the token expires and any warning", async () => {
    vi.mocked(api.saveIntegrationCredential).mockResolvedValueOnce(
      connected({ expires: "2027-03-15T12:00:00Z", warning: "Only public repos are visible." }),
    );
    setup("github");
    fireEvent.change(await box("GitHub token"), { target: { value: "t" } });
    fireEvent.click(button("Save"));

    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent("Connected as robb · expires Mar 2027");
    expect(status).toHaveTextContent(
      "Connected as robb · expires Mar 2027. Only public repos are visible.",
    );
  });

  it("shows a refused credential inline and keeps what was typed", async () => {
    vi.mocked(api.saveIntegrationCredential).mockRejectedValueOnce("Token rejected.");
    const { onError } = setup("github");
    fireEvent.change(await box("GitHub token"), { target: { value: "typo" } });
    fireEvent.click(button("Save"));

    expect(await screen.findByText("Token rejected.")).toBeInTheDocument();
    expect(await box("GitHub token")).toHaveValue("typo");
    expect(onError).not.toHaveBeenCalled();
  });

  it("disables Save while checking", async () => {
    vi.mocked(api.saveIntegrationCredential).mockImplementationOnce(never);
    setup("linear");
    fireEvent.change(await box("Linear API key"), { target: { value: "k" } });
    fireEvent.click(button("Save"));
    expect(button("Save")).toBeDisabled();
    expect(button("Save")).toHaveTextContent("Checking…");
  });

  it("explains which GitHub token to create", async () => {
    setup("github");
    await box("GitHub token");
    expect(
      screen.getByText(/all or selected repos, and Pull requests and Contents: Read-only at/),
    ).toBeInTheDocument();
    expect(screen.getByText("github.com/settings/personal-access-tokens/new").tagName).toBe("CODE");
  });

  it("shows a saved Linear key as a hint with Test and Replace", async () => {
    setup("linear", "a1b2");
    expect(await screen.findByText("Key ••••a1b2")).toBeInTheDocument();
    expect(screen.queryByLabelText("Linear API key for Elevate")).toBeNull();
  });

  it("tests a saved credential and shows the outcome", async () => {
    vi.mocked(api.testIntegration).mockResolvedValueOnce(connected());
    setup("github", "9f3c");
    fireEvent.click(await screen.findByRole("button", { name: "Test GitHub for Elevate" }));
    expect(await screen.findByText("Connected as robb")).toBeInTheDocument();
    expect(api.testIntegration).toHaveBeenCalledExactlyOnceWith(7, "github");
  });

  it("shows a failed test inline", async () => {
    vi.mocked(api.testIntegration).mockRejectedValueOnce("No token is saved.");
    const { onError } = setup("github", "9f3c");
    fireEvent.click(await screen.findByRole("button", { name: "Test GitHub for Elevate" }));
    expect(await screen.findByText("No token is saved.")).toBeInTheDocument();
    expect(onError).not.toHaveBeenCalled();
  });

  it("goes back to asking when a failed test finds the credential gone", async () => {
    vi.mocked(api.testIntegration).mockRejectedValueOnce("No token is saved.");
    setup("github", "9f3c");
    fireEvent.click(await screen.findByRole("button", { name: "Test GitHub for Elevate" }));
    vi.mocked(api.integrationCredentialStatus).mockResolvedValueOnce(null);
    expect(await box("GitHub token")).toBeInTheDocument();
  });

  it("replaces a credential, and Cancel keeps the old one", async () => {
    vi.mocked(api.saveIntegrationCredential).mockResolvedValueOnce(connected({ hint: "ffff" }));
    setup("github", "9f3c");
    fireEvent.click(await screen.findByRole("button", { name: "Replace GitHub for Elevate" }));
    fireEvent.click(button("Cancel"));
    expect(screen.getByText("Token ••••9f3c")).toBeInTheDocument();

    fireEvent.click(button("Replace"));
    fireEvent.change(await box("GitHub token"), { target: { value: "new" } });
    fireEvent.click(button("Save"));
    expect(await screen.findByText("Token ••••ffff")).toBeInTheDocument();
  });

  it("asks for the owner first on GitHub", async () => {
    setup("github", null, false);
    expect(await screen.findByText("Set the owner first.")).toBeInTheDocument();
    expect(screen.queryByLabelText("GitHub token for Elevate")).toBeNull();
  });

  it("reports a failed status load and asks for a credential", async () => {
    vi.mocked(api.integrationCredentialStatus).mockRejectedValueOnce("keychain: x");
    const onError = vi.fn();
    render(
      <IntegrationCredential
        projectId={7}
        projectName="Elevate"
        kind="linear"
        ready
        onError={onError}
      />,
    );
    await waitFor(() => expect(onError).toHaveBeenCalledWith("keychain: x"));
    expect(await box("Linear API key")).toBeInTheDocument();
  });
});
