import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, Entry, Integration, Project, Status, Suggested } from "../api";
import { TimerPanel } from "./TimerPanel";

vi.mock("../api", async (importActual) => ({
  suggestsNotes: (await importActual<typeof import("../api")>()).suggestsNotes,
  api: {
    setNotes: vi.fn(() => Promise.resolve()),
    start: vi.fn(() => Promise.resolve()),
    stop: vi.fn(),
    createProject: vi.fn(),
    suggestNotes: vi.fn(() => Promise.resolve({ lines: ["LABS-1 T — commented"], notices: [] })),
  },
}));

const acme: Project = {
  id: 1,
  name: "Acme",
  color: null,
  archived: false,
  integrations: [],
  roundingMinutes: null,
  roundingMode: "nearest",
};
const beta: Project = {
  id: 2,
  name: "Beta",
  color: null,
  archived: false,
  integrations: [],
  roundingMinutes: null,
  roundingMode: "nearest",
};
const lateEntry: Entry = {
  id: 7,
  projectId: 1,
  projectName: "Acme",
  projectColor: null,
  day: "2026-10-09",
  notes: "late fix",
  seconds: 3600,
  running: true,
};
const betaToday: Entry = {
  ...lateEntry,
  id: 8,
  projectId: 2,
  projectName: "Beta",
  day: "2026-10-10",
  notes: "beta notes",
  running: false,
};

const idle: Status = { running: null, elapsedSeconds: 0 };
const runningAcme: Status = {
  running: {
    entryId: 7,
    projectId: 1,
    projectName: "Acme",
    intervalStartedAt: "2026-10-09T23:30:00.000Z",
    priorSeconds: 0,
  },
  elapsedSeconds: 3600,
};

type Props = ComponentProps<typeof TimerPanel>;
const defaults: Props = {
  projects: [acme, beta],
  resumeProjectId: 1,
  status: idle,
  liveSeconds: 0,
  entries: [],
  today: "2026-10-10",
  onChanged: () => Promise.resolve(),
  onError: () => {},
};

describe("TimerPanel", () => {
  beforeEach(() => {
    vi.mocked(api.setNotes).mockClear();
    vi.mocked(api.start).mockClear();
  });

  it("edits the running entry's notes after the timer crosses midnight", () => {
    render(
      <TimerPanel {...defaults} status={runningAcme} liveSeconds={3600} entries={[lateEntry]} />,
    );

    const notes = screen.getByRole("textbox");
    expect(notes).toHaveValue("late fix");
    fireEvent.change(notes, { target: { value: "late fix, deployed" } });
    fireEvent.blur(notes);
    expect(api.setNotes).toHaveBeenCalledWith(7, "late fix, deployed");
  });

  it("follows a timer started elsewhere", () => {
    const { rerender } = render(<TimerPanel {...defaults} resumeProjectId={2} />);
    expect(screen.getByRole("combobox")).toHaveValue("2");
    rerender(<TimerPanel {...defaults} resumeProjectId={2} status={runningAcme} />);
    expect(screen.getByRole("combobox")).toHaveValue("1");
  });

  it("hides archived projects", () => {
    render(
      <TimerPanel
        {...defaults}
        projects={[{ ...acme, archived: true }, beta]}
        resumeProjectId={2}
      />,
    );
    expect(screen.getByRole("combobox")).toHaveValue("2");
    expect(screen.queryByRole("option", { name: "Acme" })).toBeNull();
  });

  it("falls back to the resume project when an archived timer stops", async () => {
    const gamma: Project = {
      id: 3,
      name: "Gamma",
      color: null,
      archived: false,
      integrations: [],
      roundingMinutes: null,
      roundingMode: "nearest",
    };
    // Gamma, not the first active project, so the test pins the resume project.
    const props = {
      ...defaults,
      projects: [{ ...acme, archived: true }, beta, gamma],
      resumeProjectId: 3,
    };
    const { rerender } = render(
      <TimerPanel {...props} status={runningAcme} entries={[lateEntry]} />,
    );
    expect(screen.getByRole("combobox")).toHaveValue("1");
    rerender(<TimerPanel {...props} />);
    expect(screen.getByRole("combobox")).toHaveValue("3");
    expect(screen.queryByRole("option", { name: "Acme" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() => expect(api.start).toHaveBeenCalledWith(3, ""));
  });

  it("offers the new-project form once a stopped archived timer leaves nothing to pick", () => {
    const props = { ...defaults, projects: [{ ...acme, archived: true }], resumeProjectId: null };
    const { rerender } = render(
      <TimerPanel {...props} status={runningAcme} entries={[lateEntry]} />,
    );
    expect(screen.getByRole("combobox")).toHaveValue("1");
    rerender(<TimerPanel {...props} />);
    expect(screen.getByPlaceholderText("New project name")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  });

  it("keeps a just-added project and the draft notes while the list refreshes", async () => {
    const gamma: Project = {
      id: 3,
      name: "Gamma",
      color: null,
      archived: false,
      integrations: [],
      roundingMinutes: null,
      roundingMode: "nearest",
    };
    vi.mocked(api.createProject).mockResolvedValueOnce(gamma);
    const acmeToday: Entry = { ...betaToday, id: 9, projectId: 1, projectName: "Acme" };
    // Acme, the resume project, has an entry today; switching to it would replace the draft.
    const props = { ...defaults, entries: [acmeToday] };
    const { rerender } = render(<TimerPanel {...props} />);
    const notes = () => screen.getByPlaceholderText(/^(Notes for today|What are you working on)/);

    fireEvent.change(screen.getByRole("combobox"), { target: { value: "2" } });
    fireEvent.change(notes(), { target: { value: "draft" } });
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "-1" } });
    fireEvent.change(screen.getByPlaceholderText("New project name"), {
      target: { value: "Gamma" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    // Listed and selected before the refresh brings it in, so Start times what the picker shows.
    expect(await screen.findByRole("combobox")).toHaveValue("3");
    expect(screen.getByRole("option", { name: "Gamma" })).toBeInTheDocument();
    expect(notes()).toHaveValue("draft");

    rerender(<TimerPanel {...props} projects={[acme, beta, gamma]} />);
    expect(screen.getByRole("combobox")).toHaveValue("3");
    expect(screen.getAllByRole("option", { name: "Gamma" })).toHaveLength(1);
    expect(notes()).toHaveValue("draft");
  });

  it("keeps the running project listed after it is archived", () => {
    render(
      <TimerPanel
        {...defaults}
        projects={[{ ...acme, archived: true }, beta]}
        status={runningAcme}
        entries={[lateEntry]}
      />,
    );
    expect(screen.getByRole("combobox")).toHaveValue("1");
    expect(screen.getByRole("option", { name: "Acme" })).toBeInTheDocument();
  });

  it("loads the notes of the entry for the newly selected project", () => {
    render(<TimerPanel {...defaults} entries={[betaToday]} />);
    expect(screen.getByRole("textbox")).toHaveValue("");
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "2" } });
    expect(screen.getByRole("textbox")).toHaveValue("beta notes");
  });

  describe("when today's notes are edited in the day list", () => {
    const acmeToday: Entry = {
      ...betaToday,
      id: 9,
      projectId: 1,
      projectName: "Acme",
      notes: "typed at the top",
    };
    const editedBelow = { ...acmeToday, notes: "rewritten in the day list" };

    it("shows the new notes", () => {
      const { rerender } = render(<TimerPanel {...defaults} entries={[acmeToday]} />);
      rerender(<TimerPanel {...defaults} entries={[editedBelow]} />);
      expect(screen.getByRole("textbox")).toHaveValue("rewritten in the day list");
    });

    it("doesn't save its old text over them when clicked in and out", () => {
      const { rerender } = render(<TimerPanel {...defaults} entries={[acmeToday]} />);
      rerender(<TimerPanel {...defaults} entries={[editedBelow]} />);
      const notes = screen.getByRole("textbox");
      fireEvent.focus(notes);
      fireEvent.blur(notes);
      expect(api.setNotes).not.toHaveBeenCalled();
    });

    it("keeps what's being typed at the top", () => {
      const { rerender } = render(<TimerPanel {...defaults} entries={[acmeToday]} />);
      const notes = screen.getByRole("textbox");
      fireEvent.focus(notes);
      fireEvent.change(notes, { target: { value: "typed at the top, and more" } });
      rerender(<TimerPanel {...defaults} entries={[editedBelow]} />);
      expect(notes).toHaveValue("typed at the top, and more");
      fireEvent.blur(notes);
      expect(api.setNotes).toHaveBeenCalledWith(9, "typed at the top, and more");
    });
  });

  describe("with another project picked while one is timing", () => {
    beforeEach(() => vi.mocked(api.stop).mockClear());

    const pickBeta = (entries: Entry[]) => {
      render(<TimerPanel {...defaults} status={runningAcme} entries={entries} />);
      fireEvent.change(screen.getByRole("combobox"), { target: { value: "2" } });
    };

    it("switches to it in one step", async () => {
      pickBeta([lateEntry, betaToday]);
      fireEvent.click(screen.getByRole("button", { name: "Switch to Beta" }));
      await waitFor(() => expect(api.start).toHaveBeenCalledWith(2, undefined));
      expect(api.stop).not.toHaveBeenCalled();
    });

    it("still offers to stop the running project", async () => {
      pickBeta([lateEntry, betaToday]);
      fireEvent.click(screen.getByRole("button", { name: "Stop Acme" }));
      await waitFor(() => expect(api.stop).toHaveBeenCalled());
      expect(api.start).not.toHaveBeenCalled();
    });

    it("edits the picked project's notes, not the running one's", () => {
      pickBeta([lateEntry, betaToday]);
      const notes = screen.getByRole("textbox");
      expect(notes).toHaveValue("beta notes");
      fireEvent.change(notes, { target: { value: "beta notes, more" } });
      fireEvent.blur(notes);
      expect(api.setNotes).toHaveBeenCalledWith(8, "beta notes, more");
    });

    it("saves the picked entry's notes before switching", async () => {
      pickBeta([lateEntry, betaToday]);
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "beta notes, more" } });
      fireEvent.click(screen.getByRole("button", { name: "Switch to Beta" }));
      await waitFor(() => expect(api.start).toHaveBeenCalled());
      expect(api.setNotes).toHaveBeenCalledWith(8, "beta notes, more");
      const [saved] = vi.mocked(api.setNotes).mock.invocationCallOrder;
      const [started] = vi.mocked(api.start).mock.invocationCallOrder;
      expect(saved).toBeLessThan(started);
    });

    it("still saves the running entry's queued notes when switching", async () => {
      vi.mocked(api.setNotes).mockClear();
      vi.mocked(api.start).mockClear();
      render(<TimerPanel {...defaults} status={runningAcme} entries={[lateEntry, betaToday]} />);
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "late fix, queued" } });
      fireEvent.change(screen.getByRole("combobox"), { target: { value: "2" } });
      fireEvent.click(screen.getByRole("button", { name: "Switch to Beta" }));
      await waitFor(() => expect(api.start).toHaveBeenCalledWith(2, undefined));
      expect(api.setNotes).toHaveBeenCalledWith(7, "late fix, queued");
      const [saved] = vi.mocked(api.setNotes).mock.invocationCallOrder;
      const [started] = vi.mocked(api.start).mock.invocationCallOrder;
      expect(saved).toBeLessThan(started);
    });

    it("starts a project with no entry today with the draft notes", async () => {
      pickBeta([lateEntry]);
      fireEvent.change(screen.getByRole("textbox"), { target: { value: "beta draft" } });
      fireEvent.click(screen.getByRole("button", { name: "Switch to Beta" }));
      await waitFor(() => expect(api.start).toHaveBeenCalledWith(2, "beta draft"));
    });
  });

  it("reports a failed start and re-enables the button", async () => {
    vi.mocked(api.start).mockRejectedValueOnce("database is locked");
    const onError = vi.fn();
    render(<TimerPanel {...defaults} onError={onError} />);

    const start = screen.getByRole("button", { name: "Start" });
    fireEvent.click(start);
    await waitFor(() => expect(onError).toHaveBeenCalledWith("database is locked"));
    expect(start).toBeEnabled();
  });

  it("reports a failed notes save", async () => {
    vi.mocked(api.setNotes).mockRejectedValueOnce("database is locked");
    const onError = vi.fn();
    render(
      <TimerPanel {...defaults} status={runningAcme} entries={[lateEntry]} onError={onError} />,
    );

    const notes = screen.getByRole("textbox");
    fireEvent.change(notes, { target: { value: "edited" } });
    fireEvent.blur(notes);
    await waitFor(() => expect(onError).toHaveBeenCalledWith("database is locked"));
  });

  it("keeps the timer running when saving notes on Stop fails", async () => {
    vi.mocked(api.setNotes).mockRejectedValueOnce("database is locked");
    vi.mocked(api.stop).mockClear();
    const onError = vi.fn();
    const onChanged = vi.fn(() => Promise.resolve());
    render(
      <TimerPanel
        {...defaults}
        status={runningAcme}
        entries={[lateEntry]}
        onChanged={onChanged}
        onError={onError}
      />,
    );

    fireEvent.change(screen.getByRole("textbox"), { target: { value: "edited" } });
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(onError).toHaveBeenCalledWith("database is locked"));
    expect(api.stop).not.toHaveBeenCalled();
    expect(onChanged).not.toHaveBeenCalled();
    expect(screen.getByRole("textbox")).toHaveValue("edited");
  });
});

describe("TimerPanel Suggest", () => {
  beforeEach(() => {
    vi.mocked(api.setNotes).mockClear();
    vi.mocked(api.suggestNotes).mockClear();
  });

  const on = (kind: "linear" | "github", enabled = true): Integration => ({
    enabled,
    config: kind === "linear" ? { kind, teamKey: null } : { kind, owner: "acme-co", repos: [] },
  });
  const linearAcme = { ...acme, integrations: [on("linear")] };

  it("is offered when any integration is enabled, and only then", () => {
    const { rerender } = render(<TimerPanel {...defaults} />);
    const suggest = () => screen.queryByRole("button", { name: "Suggest" });
    expect(suggest()).toBeNull();
    rerender(<TimerPanel {...defaults} projects={[linearAcme, beta]} />);
    expect(suggest()).toBeInTheDocument();
    rerender(
      <TimerPanel {...defaults} projects={[{ ...acme, integrations: [on("github")] }, beta]} />,
    );
    expect(suggest()).toBeInTheDocument();
    rerender(
      <TimerPanel
        {...defaults}
        projects={[{ ...acme, integrations: [on("linear", false), on("github", false)] }, beta]}
      />,
    );
    expect(suggest()).toBeNull();
  });

  it("appends to the running entry's notes for its own day, and saves", async () => {
    render(
      <TimerPanel
        {...defaults}
        projects={[linearAcme, beta]}
        status={runningAcme}
        entries={[lateEntry]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Suggest" }));
    await waitFor(() =>
      expect(screen.getByRole("textbox")).toHaveValue("late fix\nLABS-1 T — commented"),
    );
    expect(api.suggestNotes).toHaveBeenCalledWith(1, "2026-10-09");
    await waitFor(() =>
      expect(api.setNotes).toHaveBeenCalledWith(7, "late fix\nLABS-1 T — commented"),
    );
  });

  it("adds to a draft for today before the timer starts", async () => {
    render(<TimerPanel {...defaults} projects={[linearAcme, beta]} />);
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "planning" } });
    fireEvent.click(screen.getByRole("button", { name: "Suggest" }));
    await waitFor(() =>
      expect(screen.getByRole("textbox")).toHaveValue("planning\nLABS-1 T — commented"),
    );
    expect(api.suggestNotes).toHaveBeenCalledWith(1, "2026-10-10");
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() =>
      expect(api.start).toHaveBeenCalledWith(1, "planning\nLABS-1 T — commented"),
    );
  });
  it("drops a suggestion that arrives after switching to another entry", async () => {
    let resolve: (v: Suggested) => void = () => {};
    vi.mocked(api.suggestNotes).mockReturnValueOnce(new Promise((r) => (resolve = r)));
    const acmeToday = { ...betaToday, id: 9, projectId: 1, notes: "acme notes" };
    render(
      <TimerPanel
        {...defaults}
        projects={[linearAcme, { ...beta, integrations: [on("github")] }]}
        entries={[acmeToday, betaToday]}
      />,
    );
    fireEvent.click(screen.getByRole("button", { name: "Suggest" }));
    fireEvent.change(screen.getByRole("combobox"), { target: { value: "2" } });
    await act(async () => resolve({ lines: ["LABS-1 T — commented"], notices: [] }));
    expect(screen.getByRole("textbox")).toHaveValue("beta notes");
  });
});
