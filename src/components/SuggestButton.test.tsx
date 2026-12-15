import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { api, Suggested } from "../api";
import { appendLines, SuggestButton } from "./SuggestButton";

vi.mock("../api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../api")>()),
  api: { suggestNotes: vi.fn() },
}));

describe("appendLines", () => {
  it("starts empty notes with the addition", () => {
    expect(appendLines("", "LABS-1 T — commented")).toBe("LABS-1 T — commented");
    expect(appendLines("  \n", "x")).toBe("x");
  });

  it("puts the addition on a new line after the kept notes", () => {
    expect(appendLines("standup\n\n", "LABS-1")).toBe("standup\nLABS-1");
    expect(appendLines("  indented", "x")).toBe("  indented\nx");
  });
});

describe("SuggestButton", () => {
  beforeEach(() => vi.mocked(api.suggestNotes).mockReset());

  const renderButton = () => {
    const onSuggested = vi.fn();
    const onError = vi.fn();
    render(
      <SuggestButton projectId={4} day="2026-10-16" onSuggested={onSuggested} onError={onError} />,
    );
    return { onSuggested, onError, button: screen.getByRole("button") };
  };

  it("asks for the entry's project and day and hands over every line", async () => {
    vi.mocked(api.suggestNotes).mockResolvedValue({
      lines: ["access (LABS-1)", "review (PR 302)"],
      notices: [],
    });
    const { onSuggested, button } = renderButton();
    fireEvent.click(button);
    await waitFor(() =>
      expect(onSuggested).toHaveBeenCalledWith("access (LABS-1)\nreview (PR 302)"),
    );
    expect(api.suggestNotes).toHaveBeenCalledWith(4, "2026-10-16");
    expect(button).toHaveTextContent("Suggest");
    expect(button).toHaveAttribute("title", "Append what you did on 2026-10-16");
  });

  it("says it's busy while waiting", async () => {
    let resolve: (v: Suggested) => void = () => {};
    vi.mocked(api.suggestNotes).mockReturnValue(new Promise((r) => (resolve = r)));
    const { button } = renderButton();
    fireEvent.click(button);
    expect(button).toHaveTextContent("Suggesting…");
    expect(button).toBeDisabled();
    await act(async () => resolve({ lines: [], notices: [] }));
  });

  it("says when nothing was found and appends nothing", async () => {
    vi.useFakeTimers();
    try {
      vi.mocked(api.suggestNotes).mockResolvedValue({ lines: [], notices: [] });
      const { onSuggested, button } = renderButton();
      await act(async () => fireEvent.click(button));
      expect(button).toHaveTextContent("Nothing found");
      expect(onSuggested).not.toHaveBeenCalled();
      act(() => {
        vi.advanceTimersByTime(1500);
      });
      expect(button).toHaveTextContent("Suggest");
    } finally {
      vi.useRealTimers();
    }
  });

  it("reports a failure and can be tried again", async () => {
    vi.mocked(api.suggestNotes).mockRejectedValueOnce(
      "Linear's rate limit was reached. Try again in a few minutes.",
    );
    const { onSuggested, onError, button } = renderButton();
    fireEvent.click(button);
    await waitFor(() =>
      expect(onError).toHaveBeenCalledWith(
        "Linear's rate limit was reached. Try again in a few minutes.",
      ),
    );
    expect(onSuggested).not.toHaveBeenCalled();
    expect(button).toBeEnabled();
  });

  it("doesn't take focus from the notes being edited", () => {
    const { button } = renderButton();
    const mouseDown = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
    button.dispatchEvent(mouseDown);
    expect(mouseDown.defaultPrevented).toBe(true);
  });

  it("shows notices beside the button instead of adding them to the notes", async () => {
    vi.mocked(api.suggestNotes).mockResolvedValue({
      lines: ["access (LABS-1)"],
      notices: [
        { source: "linear", message: "Some issues are missing." },
        { source: "github", message: "No GitHub token is saved." },
      ],
    });
    const { onSuggested, button } = renderButton();
    fireEvent.click(button);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Linear: Some issues are missing. No GitHub token is saved.",
    );
    expect(onSuggested).toHaveBeenCalledWith("access (LABS-1)");
  });

  it("names the source unless the message already does", async () => {
    vi.mocked(api.suggestNotes).mockResolvedValue({
      lines: [],
      notices: [
        { source: "linear", message: "Couldn't access the keyring." },
        { source: "github", message: "GitHub had more activity than this." },
      ],
    });
    const { button } = renderButton();
    fireEvent.click(button);
    expect(await screen.findByRole("status")).toHaveTextContent(
      "Linear: Couldn't access the keyring. GitHub had more activity than this.",
    );
  });

  it("shows a notice even when nothing was found", async () => {
    vi.mocked(api.suggestNotes).mockResolvedValue({
      lines: [],
      notices: [{ source: "github", message: "No GitHub token is saved." }],
    });
    const { onSuggested, button } = renderButton();
    fireEvent.click(button);
    expect(await screen.findByRole("status")).toHaveTextContent("No GitHub token is saved.");
    expect(onSuggested).not.toHaveBeenCalled();
  });

  it("stays busy if asked again before the empty message clears", async () => {
    vi.useFakeTimers();
    try {
      vi.mocked(api.suggestNotes).mockResolvedValueOnce({ lines: [], notices: [] });
      const { button } = renderButton();
      await act(async () => fireEvent.click(button));
      expect(button).toHaveTextContent("Nothing found");
      vi.mocked(api.suggestNotes).mockReturnValueOnce(new Promise(() => {}));
      fireEvent.click(button);
      act(() => {
        vi.advanceTimersByTime(1500);
      });
      expect(button).toHaveTextContent("Suggesting…");
      expect(button).toBeDisabled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("hands a late reply to the latest callback", async () => {
    let resolve: (v: Suggested) => void = () => {};
    vi.mocked(api.suggestNotes).mockReturnValue(new Promise((r) => (resolve = r)));
    const first = vi.fn();
    const latest = vi.fn();
    const { rerender } = render(
      <SuggestButton projectId={4} day="2026-10-16" onSuggested={first} onError={vi.fn()} />,
    );
    fireEvent.click(screen.getByRole("button"));
    rerender(
      <SuggestButton projectId={4} day="2026-10-16" onSuggested={latest} onError={vi.fn()} />,
    );
    await act(async () => resolve({ lines: ["x"], notices: [] }));
    expect(first).not.toHaveBeenCalled();
    expect(latest).toHaveBeenCalledWith("x");
  });

  it("drops a reply that arrives after it's gone", async () => {
    let resolve: (v: Suggested) => void = () => {};
    vi.mocked(api.suggestNotes).mockReturnValue(new Promise((r) => (resolve = r)));
    const { onSuggested, button } = renderButton();
    fireEvent.click(button);
    cleanup();
    await act(async () => resolve({ lines: ["x"], notices: [] }));
    expect(onSuggested).not.toHaveBeenCalled();
  });
});
