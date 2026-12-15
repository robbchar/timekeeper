import { MouseEvent, useLayoutEffect, useRef, useState } from "react";
import { api, Entry, Project, suggestsNotes } from "../api";
import {
  dayHeading,
  DateFormat,
  DurationFormat,
  formatClock,
  formatDate,
  formatDuration,
  formatShort,
  parseDuration,
  roundSeconds,
} from "../format";
import { projectColor } from "../palette";
import { appendLines, SuggestButton } from "./SuggestButton";
import { useInlineEdit } from "./useInlineEdit";

interface Props {
  entries: Entry[];
  /** Per-project Linear suggestions and copy rounding. */
  projects: Project[];
  today: string;
  runningProjectId: number | null;
  durationFormat: DurationFormat;
  dateFormat: DateFormat;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}

export function DayList({
  entries,
  projects,
  today,
  runningProjectId,
  durationFormat,
  dateFormat,
  onChanged,
  onError,
}: Props) {
  const days: [string, Entry[]][] = [];
  for (const e of entries) {
    const last = days[days.length - 1];
    if (last && last[0] === e.day) last[1].push(e);
    else days.push([e.day, [e]]);
  }

  // Start adds to a project's newest entry for today (listed first), so only that row offers it.
  const startable = new Map<number, number>();
  for (const e of entries) {
    if (e.day === today && !startable.has(e.projectId)) startable.set(e.projectId, e.id);
  }
  const canStart = (e: Entry, project: Project | undefined) =>
    startable.get(e.projectId) === e.id &&
    project?.archived === false &&
    e.projectId !== runningProjectId;

  if (days.length === 0) {
    return <p className="empty">No time recorded in this range yet.</p>;
  }

  return (
    <section className="days">
      {days.map(([day, list]) => (
        <div className="day" key={day}>
          <div className="day__head">
            <h3>{dayHeading(day, today)}</h3>
            <span className="day__total">
              {formatShort(list.reduce((n, e) => n + e.seconds, 0))}
            </span>
          </div>
          {list.map((e) => {
            const project = projects.find((p) => p.id === e.projectId);
            return (
              <EntryRow
                key={e.id}
                entry={e}
                project={project}
                startable={canStart(e, project)}
                durationFormat={durationFormat}
                dateFormat={dateFormat}
                onChanged={onChanged}
                onError={onError}
              />
            );
          })}
        </div>
      ))}
    </section>
  );
}

function EntryRow({
  entry,
  project,
  startable,
  durationFormat,
  dateFormat,
  onChanged,
  onError,
}: {
  entry: Entry;
  project: Project | undefined;
  startable: boolean;
  durationFormat: DurationFormat;
  dateFormat: DateFormat;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}) {
  const notes = useInlineEdit(
    entry.notes,
    (n) => n,
    async (draft) => {
      if (draft.trim() === entry.notes) return;
      await api.setNotes(entry.id, draft);
      void onChanged();
    },
    onError,
  );
  // Where the editor shows on its next render: the read view's scroll and clicked spot, or the end.
  const editor = useRef<HTMLTextAreaElement>(null);
  const reveal = useRef<{ scrollTop: number; caret: number | null } | "end" | null>(null);
  useLayoutEffect(() => {
    const box = editor.current;
    const at = reveal.current;
    if (!box || !at) return;
    reveal.current = null;
    if (at === "end") {
      box.scrollTop = box.scrollHeight;
      return;
    }
    if (at.caret !== null) box.setSelectionRange(at.caret, at.caret);
    box.scrollTop = at.scrollTop;
  }, [notes.editing, notes.draft]);
  const openNotes = (e: MouseEvent<HTMLButtonElement>) => {
    reveal.current = { scrollTop: e.currentTarget.scrollTop, caret: clickedOffset(e) };
    notes.open();
  };
  // Lands in the open draft (or opens one), so it's reviewed before blur saves it.
  const addSuggestion = (text: string) => {
    reveal.current = "end";
    if (!notes.editing) notes.open();
    notes.setDraft((draft) => appendLines(draft, text));
  };
  // A duration being saved, keyed to the seconds it was edited from; dropped once they change.
  const [pending, setPending] = useState<Pending | null>(null);
  if (pending && pending.base !== entry.seconds) setPending(null);
  const seconds = pending?.seconds ?? entry.seconds;
  const exactTime = formatDuration(seconds, durationFormat);
  const copiedTime = project
    ? formatDuration(
        roundSeconds(seconds, project.roundingMinutes, project.roundingMode),
        durationFormat,
      )
    : exactTime;
  const [confirming, setConfirming] = useState(false);
  const [deleting, setDeleting] = useState(false);
  // Hidden once deleted, so a stale or failed refresh can't offer it again.
  const [deleted, setDeleted] = useState(false);
  const row = useRef<HTMLDivElement>(null);
  // Set when the confirm closes, so focus goes back to the Delete button instead of the body.
  const restoreFocus = useRef(false);

  const closeConfirm = () => {
    restoreFocus.current = true;
    setConfirming(false);
  };

  const remove = async () => {
    setDeleting(true);
    try {
      await api.deleteEntry(entry.id);
    } catch (err) {
      setDeleting(false);
      closeConfirm();
      onError(err);
      return;
    }
    focusNeighbour();
    setDeleted(true);
    void onChanged();
  };

  // Hands focus to the next row's Delete (or the previous one), not the body.
  const focusNeighbour = () => {
    const self = row.current;
    if (!self) return;
    const others = Array.from(
      self.closest(".days")?.querySelectorAll<HTMLButtonElement>(".copy--delete") ?? [],
    ).filter((b) => !self.contains(b));
    const next =
      others.find((b) => self.compareDocumentPosition(b) & Node.DOCUMENT_POSITION_FOLLOWING) ??
      others[others.length - 1];
    next?.focus();
  };

  if (deleted) return null;

  return (
    <div ref={row} className={`entry ${entry.running ? "entry--running" : ""}`}>
      <span className="entry__dot" style={{ background: projectColor(entry.projectColor) }} />
      <div className="entry__body">
        <div className="entry__project">{entry.projectName}</div>
        {notes.editing ? (
          <textarea
            ref={editor}
            className="entry__edit"
            autoFocus
            rows={2}
            value={notes.draft}
            onChange={(e) => notes.setDraft(e.target.value)}
            onBlur={() => void notes.finish()}
            onKeyDown={(e) => {
              // Both keys exit through blur, so finish() runs exactly once.
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                e.currentTarget.blur();
              }
              if (e.key === "Escape") notes.cancel(e);
            }}
          />
        ) : (
          <button
            className={`entry__notes ${notes.unsaved ? "entry__notes--unsaved" : entry.notes ? "" : "entry__notes--empty"}`}
            title="Edit notes"
            onClick={openNotes}
          >
            {notes.unsaved ? notes.draft : entry.notes || "Add notes"}
          </button>
        )}
        {project && suggestsNotes(project) && (
          <SuggestButton
            projectId={entry.projectId}
            day={entry.day}
            onSuggested={addSuggestion}
            onError={onError}
          />
        )}
      </div>
      <DurationCell
        entry={entry}
        shown={seconds}
        setPending={setPending}
        durationFormat={durationFormat}
        onChanged={onChanged}
        onError={onError}
      />
      <div className="entry__copy">
        {confirming ? (
          <DeleteConfirm busy={deleting} onConfirm={() => void remove()} onCancel={closeConfirm} />
        ) : (
          <>
            {(entry.running || startable) && (
              <TimerButton
                running={entry.running}
                projectId={entry.projectId}
                projectName={entry.projectName}
                onChanged={onChanged}
                onError={onError}
              />
            )}
            <CopyButton
              label="Time"
              text={copiedTime}
              title={
                copiedTime === exactTime
                  ? undefined
                  : `Copy: ${copiedTime} (rounded from ${exactTime})`
              }
            />
            <CopyButton label="Notes" text={entry.notes} />
            <CopyButton label="Date" text={formatDate(entry.day, dateFormat)} />
            <button
              ref={(el) => {
                if (el && restoreFocus.current) {
                  restoreFocus.current = false;
                  el.focus();
                }
              }}
              className="copy copy--delete"
              title="Delete entry"
              onClick={() => setConfirming(true)}
            >
              Delete
            </button>
          </>
        )}
      </div>
    </div>
  );
}

/** The notes offset a pointer click landed on, or null for a keyboard click or outside the text. */
function clickedOffset(e: MouseEvent<HTMLButtonElement>) {
  if (e.detail === 0 || !("caretPositionFromPoint" in document)) return null;
  const pos = document.caretPositionFromPoint(e.clientX, e.clientY);
  return pos && e.currentTarget.contains(pos.offsetNode) ? pos.offset : null;
}

interface Pending {
  seconds: number;
  base: number;
}

function DurationCell({
  entry,
  shown,
  setPending,
  durationFormat,
  onChanged,
  onError,
}: {
  entry: Entry;
  shown: number;
  setPending: (pending: Pending | null) => void;
  durationFormat: DurationFormat;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}) {
  const [invalid, setInvalid] = useState(false);
  const [saving, setSaving] = useState(false);
  const edit = useInlineEdit(
    shown,
    formatClock,
    async (draft) => {
      const seconds = parseDuration(draft);
      if (seconds === null) {
        throw new Error(`"${draft}" isn't a duration: use h:mm or h:mm:ss, up to 24:00:00`);
      }
      if (seconds === shown) return;
      const before = shown === entry.seconds ? null : { seconds: shown, base: entry.seconds };
      setPending({ seconds, base: entry.seconds });
      setSaving(true);
      try {
        await api.setEntrySeconds(entry.id, seconds);
      } catch (err) {
        setPending(before);
        throw err;
      } finally {
        setSaving(false);
      }
      void onChanged();
    },
    onError,
  );

  if (entry.running) {
    return <div className="entry__duration">{formatDuration(entry.seconds, durationFormat)}</div>;
  }

  return edit.editing ? (
    <input
      className={`entry__duration entry__duration-edit ${invalid ? "entry__duration-edit--invalid" : ""}`}
      aria-label="Duration"
      aria-invalid={invalid}
      autoFocus
      value={edit.draft}
      onChange={(e) => {
        edit.setDraft(e.target.value);
        setInvalid(false);
      }}
      onBlur={() => {
        setInvalid(false);
        void edit.finish();
      }}
      onKeyDown={(e) => {
        // Both keys exit through blur, so finish() runs exactly once.
        if (e.key === "Enter") {
          e.preventDefault();
          if (parseDuration(edit.draft) === null) setInvalid(true);
          else e.currentTarget.blur();
        }
        if (e.key === "Escape") edit.cancel(e);
      }}
    />
  ) : (
    <button
      className="entry__duration entry__duration-button"
      title="Edit duration (h:mm or h:mm:ss)"
      disabled={saving}
      onClick={edit.open}
    >
      {formatDuration(shown, durationFormat)}
    </button>
  );
}

function DeleteConfirm({
  busy,
  onConfirm,
  onCancel,
}: {
  busy: boolean;
  onConfirm: () => void;
  onCancel: () => void;
}) {
  return (
    <div
      className="entry__confirm"
      role="group"
      aria-label="Confirm delete"
      onKeyDown={(e) => {
        if (e.key === "Escape" && !busy) onCancel();
      }}
    >
      <span>Delete entry?</span>
      <button className="copy copy--delete" disabled={busy} onClick={onConfirm}>
        Delete
      </button>
      <button className="copy" autoFocus disabled={busy} onClick={onCancel}>
        Cancel
      </button>
    </div>
  );
}

/** Stops the running row, or switches the timer to this one with no gap. */
function TimerButton({
  running,
  projectId,
  projectName,
  onChanged,
  onError,
}: {
  running: boolean;
  projectId: number;
  projectName: string;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}) {
  const [busy, setBusy] = useState(false);
  const label = running ? "Stop" : "Start";
  const toggle = async () => {
    setBusy(true);
    try {
      await (running ? api.stop() : api.start(projectId));
    } catch (err) {
      onError(err);
      return;
    } finally {
      setBusy(false);
    }
    void onChanged();
  };
  return (
    <button
      className={`copy ${running ? "copy--stop" : "copy--start"}`}
      aria-label={`${label} ${projectName}`}
      disabled={busy}
      onClick={() => void toggle()}
    >
      {label}
    </button>
  );
}

function CopyButton({ label, text, title }: { label: string; text: string; title?: string }) {
  const [state, setState] = useState<"idle" | "done" | "failed">("idle");
  return (
    <button
      className={`copy ${state === "done" ? "copy--done" : ""}`}
      title={title ?? `Copy: ${text}`}
      disabled={!text}
      onClick={() =>
        void api
          .copy(text)
          .then(
            () => setState("done"),
            () => setState("failed"),
          )
          .finally(() => setTimeout(() => setState("idle"), 1200))
      }
    >
      {state === "done" ? "Copied" : state === "failed" ? "Failed" : label}
    </button>
  );
}
