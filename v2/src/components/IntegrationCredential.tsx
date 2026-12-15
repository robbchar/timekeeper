import { useEffect, useState } from "react";
import { api, Connected, CREDENTIAL_NOUNS, INTEGRATION_LABELS, IntegrationKind } from "../api";

const capitalize = (word: string) => word.charAt(0).toUpperCase() + word.slice(1);

interface Props {
  projectId: number;
  projectName: string;
  kind: IntegrationKind;
  /** False while the integration can't be verified yet (a GitHub project with no owner). */
  ready: boolean;
  onError: (err: unknown) => void;
}

/** What Save or Test found: who the credential belongs to, or why it was refused. */
type Outcome = { ok: true; connected: Connected } | { ok: false; message: string };

const INPUT_LABEL: Record<IntegrationKind, string> = {
  linear: "Linear API key",
  github: "GitHub token",
};

const messageOf = (err: unknown) =>
  typeof err === "string" ? err : err instanceof Error ? err.message : String(err);

const monthYear = (iso: string) =>
  new Date(iso).toLocaleDateString("en-US", { month: "short", year: "numeric" });

/** One integration's credential. The secret never reaches the UI past the input. */
export function IntegrationCredential({ projectId, projectName, kind, ready, onError }: Props) {
  // `undefined` while loading, `null` when nothing is saved.
  const [hint, setHint] = useState<string | null>();
  const [replacing, setReplacing] = useState(false);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);

  useEffect(() => {
    let live = true;
    api.integrationCredentialStatus(projectId, kind).then(
      (status) => {
        if (live) setHint(status?.hint ?? null);
      },
      (err: unknown) => {
        if (live) setHint(null);
        onError(err);
      },
    );
    return () => {
      live = false;
    };
  }, [projectId, kind, onError]);

  // Save and Test outcomes are expected results, so they stay beside the row, not in the banner.
  const check = async (action: () => Promise<Connected>) => {
    setBusy(true);
    setOutcome(null);
    try {
      setOutcome({ ok: true, connected: await action() });
    } catch (err) {
      setOutcome({ ok: false, message: messageOf(err) });
    } finally {
      setBusy(false);
    }
  };

  const save = () =>
    check(async () => {
      const connected = await api.saveIntegrationCredential(projectId, kind, draft);
      setHint(connected.hint);
      setDraft("");
      setReplacing(false);
      return connected;
    });

  // The credential may have been removed outside the app, so re-read what's saved after testing.
  const test = async () => {
    await check(() => api.testIntegration(projectId, kind));
    try {
      setHint((await api.integrationCredentialStatus(projectId, kind))?.hint ?? null);
    } catch (err) {
      onError(err);
    }
  };

  if (hint === undefined) return null;
  const named = (action: string) => `${action} ${INTEGRATION_LABELS[kind]} for ${projectName}`;

  const asking = hint === null || replacing;
  let body;
  if (asking && !ready) {
    body = <span className="panel__hint">Set the owner first.</span>;
  } else if (asking) {
    body = (
      <form
        className="integration__secret"
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <input
          type="password"
          aria-label={`${INPUT_LABEL[kind]} for ${projectName}`}
          autoComplete="off"
          spellCheck={false}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <button
          type="submit"
          className="btn btn--ghost"
          aria-label={named("Save")}
          disabled={busy || !draft.trim()}
        >
          {busy ? "Checking…" : "Save"}
        </button>
        {replacing && (
          <button
            type="button"
            aria-label={named("Cancel")}
            className="btn btn--ghost"
            disabled={busy}
            onClick={() => {
              setReplacing(false);
              setDraft("");
              setOutcome(null);
            }}
          >
            Cancel
          </button>
        )}
      </form>
    );
  } else {
    body = (
      <div className="integration__secret">
        <span>{`${capitalize(CREDENTIAL_NOUNS[kind])} ••••${hint}`}</span>
        <button
          type="button"
          aria-label={named("Test")}
          className="btn btn--ghost"
          disabled={busy}
          onClick={() => void test()}
        >
          {busy ? "Checking…" : "Test"}
        </button>
        <button
          type="button"
          aria-label={named("Replace")}
          className="btn btn--ghost"
          disabled={busy}
          onClick={() => {
            setReplacing(true);
            setOutcome(null);
          }}
        >
          Replace
        </button>
      </div>
    );
  }

  return (
    <div className="integration__credential">
      {body}
      {asking && ready && kind === "github" && (
        <p className="panel__hint">
          Create a fine-grained token with this org as resource owner, repository access set to all
          or selected repos, and Pull requests and Contents: Read-only at{" "}
          <code>github.com/settings/personal-access-tokens/new</code>
        </p>
      )}
      {outcome && (
        <p className={outcome.ok ? "panel__hint" : "integration-error"} role="status">
          {outcome.ok ? connectedText(outcome.connected) : outcome.message}
        </p>
      )}
    </div>
  );
}

function connectedText({ account, expires, warning }: Connected) {
  const parts = [`Connected as ${account}`];
  if (expires) parts[0] += ` · expires ${monthYear(expires)}`;
  if (warning) parts[0] += ".";
  if (warning) parts.push(warning);
  return parts.join(" ");
}
