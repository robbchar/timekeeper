import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, Entry, ImportReport, Snapshot } from "./api";
import App from "./App";
import { localDay } from "./format";

vi.mock("./api", async (importActual) => ({
  ...(await importActual<typeof import("./api")>()),
  api: {
    snapshot: vi.fn(),
    entries: vi.fn(),
    totals: vi.fn(),
    setSetting: vi.fn(() => Promise.resolve()),
    start: vi.fn(),
    answerIdlePrompt: vi.fn(),
    onTimerChanged: vi.fn(() => Promise.resolve(() => {})),
    startAtLogin: vi.fn(() => Promise.resolve(null)),
  },
}));

const imported: ImportReport = {
  projects: 1,
  entries: 2,
  seconds: 7200,
  unclosedSessions: 0,
  missingDurations: 0,
  alreadyImported: 0,
  orphanedSessions: 0,
  unparseableSessions: 0,
  stillOpen: 0,
};

const snapshot: Snapshot = {
  status: { running: null, elapsedSeconds: 0 },
  projects: [
    {
      id: 1,
      name: "Acme",
      color: null,
      archived: false,
      integrations: [],
      roundingMinutes: null,
      roundingMode: "nearest",
    },
    {
      id: 2,
      name: "Beta",
      color: null,
      archived: false,
      integrations: [],
      roundingMinutes: null,
      roundingMode: "nearest",
    },
  ],
  palette: [],
  roundingSteps: [],
  resumeProjectId: 1,
  settings: {},
  startup: { recovered: null, imported, importError: null },
  dataDir: "test",
  v1ImportedAt: null,
  idleSupported: true,
  idlePrompt: null,
};

const entryWithNotes = (id: number, notes: string): Entry => ({
  id,
  projectId: 1,
  projectName: "Acme",
  projectColor: null,
  day: localDay(),
  notes,
  seconds: 60,
  running: false,
});

beforeEach(() => {
  vi.mocked(api.snapshot).mockReset().mockResolvedValue(snapshot);
  vi.mocked(api.entries).mockReset().mockResolvedValue([]);
  vi.mocked(api.totals)
    .mockReset()
    .mockResolvedValue({ today: 0, thisWeek: 0, thisMonth: 0, lastMonth: 0 });
});

describe("App", () => {
  it("puts the idle prompt over an inert app until it's answered", async () => {
    const running = {
      entryId: 1,
      projectId: 1,
      projectName: "Acme",
      intervalStartedAt: "2026-10-05T15:00:00Z",
      priorSeconds: 0,
    };
    const status = { running, elapsedSeconds: 3600 };
    vi.mocked(api.snapshot).mockResolvedValue({
      ...snapshot,
      status,
      idlePrompt: { since: "2026-10-05T15:30:00Z", returnedAt: "2026-10-05T15:57:00Z" },
    });
    vi.mocked(api.answerIdlePrompt).mockResolvedValueOnce(status);
    const { container } = render(<App />);
    const dialog = await screen.findByRole("alertdialog", { name: "You were away" });
    expect(dialog).toHaveTextContent("(27m) while timing Acme");
    expect(container.querySelector(".app")).toHaveAttribute("inert");

    vi.mocked(api.snapshot).mockResolvedValue({ ...snapshot, status });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(api.answerIdlePrompt).toHaveBeenCalledWith(true);
    expect(container.querySelector(".app")).not.toHaveAttribute("inert");
  });

  it("shows durations as hh:mm:ss when the saved format is unknown", async () => {
    vi.mocked(api.snapshot).mockResolvedValue({
      ...snapshot,
      settings: { duration_format: "weekly" },
    });
    vi.mocked(api.entries).mockResolvedValue([entryWithNotes(1, "Work")]);
    render(<App />);
    expect((await screen.findAllByText("00:01:00")).length).toBeGreaterThan(0);
  });

  it("fetches once on mount", async () => {
    render(<App />);
    await screen.findByText("TimeKeeper");
    expect(api.snapshot).toHaveBeenCalledTimes(1);
  });

  it("keeps a dismissed startup notice dismissed after visiting Settings", async () => {
    render(<App />);
    await screen.findByText(/Imported 2 sessions/);
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    fireEvent.click(screen.getByRole("button", { name: "Done" }));
    expect(screen.queryByText(/Imported 2 sessions/)).not.toBeInTheDocument();
  });

  it("shows an error when starting the timer fails", async () => {
    vi.mocked(api.start).mockRejectedValueOnce("database is locked");
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Start" }));
    expect(await screen.findByText("database is locked")).toBeInTheDocument();
  });

  it("shows an error on the Settings page when saving a setting fails", async () => {
    vi.mocked(api.setSetting).mockRejectedValueOnce("disk full");
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings" }));
    fireEvent.change(screen.getByLabelText("Time"), { target: { value: "decimal" } });
    expect(await screen.findByText("disk full")).toBeInTheDocument();
  });

  it("shows uncaught errors and unhandled rejections in the banner", async () => {
    render(<App />);
    await screen.findByText("TimeKeeper");
    act(() => {
      window.dispatchEvent(new ErrorEvent("error", { error: new Error("timer blew up") }));
    });
    expect(screen.getByText("Error: timer blew up")).toBeInTheDocument();
    act(() => {
      window.dispatchEvent(
        Object.assign(new Event("unhandledrejection"), { reason: "listen failed" }),
      );
    });
    expect(screen.getByText("listen failed")).toBeInTheDocument();
  });

  it("ignores an older refresh that resolves after a newer one", async () => {
    render(<App />);
    await screen.findByText("TimeKeeper");

    let resolveStale!: (e: Entry[]) => void;
    let resolveFresh!: (e: Entry[]) => void;
    vi.mocked(api.entries)
      .mockReturnValueOnce(new Promise((r) => (resolveStale = r)))
      .mockReturnValueOnce(new Promise((r) => (resolveFresh = r)));

    act(() => {
      window.dispatchEvent(new Event("focus"));
    });
    fireEvent.change(screen.getByDisplayValue("All projects"), { target: { value: "2" } });

    await act(async () => resolveFresh([entryWithNotes(2, "fresh")]));
    await act(async () => resolveStale([entryWithNotes(1, "stale")]));

    expect(screen.getByTitle("Edit notes")).toHaveTextContent("fresh");
  });

  it("keeps an action error through a refresh until dismissed", async () => {
    vi.mocked(api.start).mockRejectedValueOnce("database is locked");
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Start" }));
    const banner = (await screen.findByText("database is locked")).closest(".notice")!;

    const fetches = vi.mocked(api.snapshot).mock.calls.length;
    fireEvent.focus(window);
    await waitFor(() => expect(api.snapshot).toHaveBeenCalledTimes(fetches + 1));
    expect(screen.getByText("database is locked")).toBeInTheDocument();

    fireEvent.click(within(banner as HTMLElement).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText("database is locked")).not.toBeInTheDocument();
  });

  it("shows the timer every project's entries while the totals are filtered", async () => {
    const beta: Entry = { ...entryWithNotes(2, "beta notes"), projectId: 2, projectName: "Beta" };
    vi.mocked(api.entries).mockImplementation((_from, _to, projectId) =>
      Promise.resolve(
        projectId === 1
          ? [entryWithNotes(1, "acme notes")]
          : [entryWithNotes(1, "acme notes"), beta],
      ),
    );
    const { container } = render(<App />);
    await screen.findByText("TimeKeeper");
    const timer = container.querySelector(".timer") as HTMLElement;
    const totals = container.querySelector(".totals") as HTMLElement;
    fireEvent.change(within(totals).getByRole("combobox"), { target: { value: "1" } });
    await waitFor(() =>
      expect(api.entries).toHaveBeenCalledWith(expect.any(String), expect.any(String), 1),
    );

    fireEvent.change(within(timer).getByRole("combobox"), { target: { value: "2" } });
    await waitFor(() => expect(within(timer).getByRole("textbox")).toHaveValue("beta notes"));
  });

  it("says which project the day list is filtered to, and clears it with Show all", async () => {
    const beta: Entry = { ...entryWithNotes(2, "beta notes"), projectId: 2, projectName: "Beta" };
    vi.mocked(api.entries).mockImplementation((_from, _to, projectId) =>
      Promise.resolve(
        [entryWithNotes(1, "acme notes"), beta].filter(
          (e) => projectId == null || e.projectId === projectId,
        ),
      ),
    );
    const { container } = render(<App />);
    await screen.findByText("TimeKeeper");
    const listed = () => screen.queryAllByTitle("Edit notes").map((n) => n.textContent);
    await waitFor(() => expect(listed()).toEqual(["acme notes", "beta notes"]));
    expect(screen.queryByText(/^Showing/)).not.toBeInTheDocument();

    const filter = within(container.querySelector(".totals") as HTMLElement).getByRole("combobox");
    fireEvent.change(filter, { target: { value: "2" } });
    expect(screen.getByText("Showing Beta only")).toBeInTheDocument();
    await waitFor(() => expect(listed()).toEqual(["beta notes"]));

    fireEvent.click(screen.getByRole("button", { name: "Show all" }));
    expect(screen.queryByText(/^Showing/)).not.toBeInTheDocument();
    expect(filter).toHaveDisplayValue("All projects");
    await waitFor(() => expect(listed()).toEqual(["acme notes", "beta notes"]));
  });

  it("offers Show all when the filtered project has no entries", async () => {
    render(<App />);
    fireEvent.change(await screen.findByDisplayValue("All projects"), { target: { value: "2" } });
    expect(await screen.findByText("No time recorded in this range yet.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show all" })).toBeInTheDocument();
  });
});
