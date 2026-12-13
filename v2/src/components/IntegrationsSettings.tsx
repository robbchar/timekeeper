import { useEffect, useRef, useState } from "react";
import {
  api,
  CREDENTIAL_NOUNS,
  INTEGRATION_LABELS,
  Integration,
  IntegrationConfig,
  IntegrationKind,
  Project,
} from "../api";
import { IntegrationCredential } from "./IntegrationCredential";
import { useInlineEdit } from "./useInlineEdit";
import { usePending } from "./usePending";

interface Props {
  projects: Project[];
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}

const KINDS = Object.keys(INTEGRATION_LABELS) as IntegrationKind[];

/** Which projects use which integrations, and each one's settings and credential. */
export function IntegrationsSettings({ projects, onChanged, onError }: Props) {
  // Creation order, like ProjectSettings, so blocks don't move mid-edit.
  const active = projects.filter((p) => !p.archived).sort((a, b) => a.id - b.id);
  return (
    <section className="panel">
      <h2>Integrations</h2>
      <p className="panel__hint">
        Where Suggest finds what you did each day. Credentials are kept in your system's credential
        store, not in TimeKeeper's database.
      </p>
      {active.length === 0 && <p className="panel__hint">No active projects yet.</p>}
      {active.map((p) => (
        <ProjectIntegrations key={p.id} project={p} onChanged={onChanged} onError={onError} />
      ))}
    </section>
  );
}

function ProjectIntegrations({
  project,
  onChanged,
  onError,
}: {
  project: Project;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}) {
  const missing = KINDS.filter((k) => !project.integrations.some((i) => i.config.kind === k));

  const add = async (kind: IntegrationKind) => {
    try {
      await api.addIntegration(project.id, kind);
    } catch (err) {
      onError(err);
      return;
    }
    void onChanged();
  };

  return (
    <div className="integration-project">
      <h3>{project.name}</h3>
      {project.integrations.map((i) => (
        <IntegrationRow
          key={i.config.kind}
          project={project}
          integration={i}
          onChanged={onChanged}
          onError={onError}
        />
      ))}
      {missing.length > 0 && (
        <select
          aria-label={`Add integration to ${project.name}`}
          value=""
          onChange={(e) => void add(e.target.value as IntegrationKind)}
        >
          <option value="">Add integration</option>
          {missing.map((k) => (
            <option key={k} value={k}>
              {INTEGRATION_LABELS[k]}
            </option>
          ))}
        </select>
      )}
    </div>
  );
}

function IntegrationRow({
  project,
  integration,
  onChanged,
  onError,
}: {
  project: Project;
  integration: Integration;
  onChanged: () => Promise<void>;
  onError: (err: unknown) => void;
}) {
  const kind = integration.config.kind;
  const label = INTEGRATION_LABELS[kind];
  const enabled = usePending(integration.enabled);
  const config = usePending(integration.config);
  const [confirming, setConfirming] = useState(false);
  const removeRef = useRef<HTMLButtonElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef(false);

  // The Remove button unmounts while confirming: focus Cancel, then bring focus back.
  useEffect(() => {
    if (confirming) cancelRef.current?.focus();
    else if (restoreFocus.current) {
      restoreFocus.current = false;
      removeRef.current?.focus();
    }
  }, [confirming]);
  const closeConfirm = () => {
    restoreFocus.current = true;
    setConfirming(false);
  };

  const toggle = async (on: boolean) => {
    enabled.hold(on);
    try {
      await api.setIntegrationEnabled(project.id, kind, on);
    } catch (err) {
      enabled.drop();
      onError(err);
      return;
    }
    void onChanged();
  };

  // Saves the whole config; the shell returns it normalized, which is what we then show.
  const saveConfig = async (next: IntegrationConfig) => {
    if (JSON.stringify(next) === JSON.stringify(config.shown)) return;
    try {
      config.hold(await api.setIntegrationConfig(project.id, next));
    } catch (err) {
      config.drop();
      throw err;
    }
    void onChanged();
  };

  const remove = async () => {
    try {
      await api.removeIntegration(project.id, kind);
    } catch (err) {
      closeConfirm();
      onError(err);
      return;
    }
    void onChanged();
  };

  const question = `Remove ${label} from ${project.name}? Its ${CREDENTIAL_NOUNS[kind]} is deleted too.`;
  const shown = config.shown;
  return (
    <div className="integration" role="group" aria-label={`${label} for ${project.name}`}>
      <label className="check integration__name">
        <input
          type="checkbox"
          aria-label={`${label} enabled for ${project.name}`}
          checked={enabled.shown}
          onChange={(e) => void toggle(e.target.checked)}
        />
        {label}
      </label>
      {shown.kind === "linear" ? (
        <ConfigField
          label="Team key"
          ariaLabel={`Linear team key for ${project.name}`}
          placeholder="Any"
          width="9ch"
          value={shown.teamKey ?? ""}
          onCommit={(draft) =>
            saveConfig({ kind: "linear", teamKey: draft.trim().toUpperCase() || null })
          }
          onError={onError}
        />
      ) : (
        <>
          <ConfigField
            label="Owner"
            placeholder="Org or user"
            ariaLabel={`GitHub owner for ${project.name}`}
            width="14ch"
            value={shown.owner}
            onCommit={(draft) => saveConfig({ ...shown, owner: draft.trim() })}
            onError={onError}
          />
          <ConfigField
            label="Repos"
            ariaLabel={`GitHub repos for ${project.name}`}
            placeholder="All"
            width="22ch"
            value={shown.repos.join(", ")}
            onCommit={(draft) =>
              saveConfig({
                ...shown,
                repos: draft
                  .split(",")
                  .map((r) => r.trim())
                  .filter(Boolean),
              })
            }
            onError={onError}
          />
        </>
      )}
      <IntegrationCredential
        projectId={project.id}
        projectName={project.name}
        kind={kind}
        ready={shown.kind === "linear" || shown.owner !== ""}
        onError={onError}
      />
      {confirming ? (
        <span className="integration__confirm" role="group" aria-label={question}>
          <span>{question}</span>
          <button type="button" className="btn btn--ghost" onClick={() => void remove()}>
            Remove
          </button>
          <button ref={cancelRef} type="button" className="btn btn--ghost" onClick={closeConfirm}>
            Cancel
          </button>
        </span>
      ) : (
        <button
          type="button"
          className="btn btn--ghost"
          ref={removeRef}
          aria-label={`Remove ${label} from ${project.name}`}
          onClick={() => setConfirming(true)}
        >
          Remove
        </button>
      )}
    </div>
  );
}

function ConfigField({
  label,
  ariaLabel,
  placeholder,
  width,
  value,
  onCommit,
  onError,
}: {
  label: string;
  ariaLabel: string;
  placeholder?: string;
  width: string;
  value: string;
  onCommit: (draft: string) => Promise<void>;
  onError: (err: unknown) => void;
}) {
  // String drafts, never null: useInlineEdit treats a null value as "no failed save".
  const edit = useInlineEdit(value, (v) => v, onCommit, onError);
  return (
    <label className="integration__field">
      {label}
      <input
        aria-label={ariaLabel}
        className={edit.unsaved ? "integration__field--unsaved" : undefined}
        placeholder={placeholder}
        style={{ width }}
        value={edit.editing || edit.unsaved ? edit.draft : value}
        onFocus={edit.open}
        onChange={(e) => edit.setDraft(e.target.value)}
        onBlur={() => void edit.finish()}
        onKeyDown={(e) => {
          // Both keys exit through blur, so finish() runs exactly once.
          if (e.key === "Enter") e.currentTarget.blur();
          if (e.key === "Escape") edit.cancel(e);
        }}
      />
    </label>
  );
}
