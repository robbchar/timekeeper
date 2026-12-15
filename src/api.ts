// The UI's only door to the backend. In the Tauri app these are Rust commands;
// opened in a plain browser (`npm run dev`) they fall back to an in-memory mock
// so the UI can be worked on without the native shell.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import * as mock from "./mock";

export interface Project {
  id: number;
  name: string;
  color: string | null;
  archived: boolean;
  /** At most one per kind, in the order they were added. */
  integrations: Integration[];
  /** Step copied durations round to, one of `Snapshot.roundingSteps`; `null` copies them exact. */
  roundingMinutes: number | null;
  /** Kept while rounding is off. */
  roundingMode: RoundingMode;
}

export type RoundingMode = "up" | "nearest" | "down";

export type IntegrationKind = "linear" | "github";

/** What a kind needs to know about a project; `teamKey: null` means any Linear team. */
export type IntegrationConfig =
  { kind: "linear"; teamKey: string | null } | { kind: "github"; owner: string; repos: string[] };

export interface Integration {
  enabled: boolean;
  config: IntegrationConfig;
}

/** What each integration's credential is called. */
export const CREDENTIAL_NOUNS: Record<IntegrationKind, string> = {
  linear: "key",
  github: "token",
};

export const INTEGRATION_LABELS: Record<IntegrationKind, string> = {
  linear: "Linear",
  github: "GitHub",
};

/** Whether the notes editor offers Suggest for this project. */
export const suggestsNotes = (p: Project) => p.integrations.some((i) => i.enabled);

/** A credential that was just checked; the secret itself never reaches the UI. */
export interface Connected {
  hint: string;
  account: string;
  /** RFC 3339, when the provider says the credential lapses. */
  expires: string | null;
  warning: string | null;
}

/** Lines for a day's notes, merged across sources. */
export interface Suggested {
  lines: string[];
  /** Why lines may be missing; shown, never added to the notes. */
  notices: { source: IntegrationKind; message: string }[];
}

export interface Entry {
  id: number;
  projectId: number;
  projectName: string;
  projectColor: string | null;
  day: string; // YYYY-MM-DD, local
  notes: string;
  seconds: number;
  running: boolean;
}

export interface Running {
  entryId: number;
  projectId: number;
  projectName: string;
  intervalStartedAt: string;
  priorSeconds: number;
}

export interface Status {
  running: Running | null;
  elapsedSeconds: number;
}

export interface Totals {
  today: number;
  thisWeek: number;
  thisMonth: number;
  lastMonth: number;
}

export interface ImportReport {
  projects: number;
  entries: number;
  seconds: number;
  unclosedSessions: number;
  missingDurations: number;
  alreadyImported: number;
  orphanedSessions: number;
  unparseableSessions: number;
  stillOpen: number;
}

/** The user came back after going idle while timing (UTC, RFC 3339). */
export interface IdlePrompt {
  since: string;
  returnedAt: string;
}

export interface Snapshot {
  status: Status;
  projects: Project[];
  /** Project color keys; see `projectColor`. */
  palette: string[];
  /** Minutes a project can round copied durations to. */
  roundingSteps: number[];
  /** The last project timed unless it's archived, else the first active one. */
  resumeProjectId: number | null;
  settings: Record<string, string>;
  startup: {
    recovered: { projectName: string; stoppedAt: string } | null;
    imported: ImportReport | null;
    importError: string | null;
  };
  dataDir: string;
  v1ImportedAt: string | null;
  /** Whether idle time can be detected here; the idle setting is hidden when it can't. */
  idleSupported: boolean;
  /** Waiting for Keep or Discard; nothing else can be done until it's answered. */
  idlePrompt: IdlePrompt | null;
}

const inTauri = "__TAURI_INTERNALS__" in window;

function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  return inTauri ? invoke<T>(cmd, args) : mock.invoke<T>(cmd, args);
}

export const api = {
  snapshot: () => call<Snapshot>("snapshot"),
  start: (projectId: number, notes?: string) => call<Status>("start", { projectId, notes }),
  stop: () => call<Status>("stop"),
  /** Keep leaves the idle time on the entry; discard trims it and keeps timing from the return. */
  answerIdlePrompt: (keep: boolean) => call<Status>("answer_idle_prompt", { keep }),
  entries: (from: string, to: string, projectId: number | null) =>
    call<Entry[]>("entries", { from, to, projectId }),
  totals: (projectId: number | null) => call<Totals>("totals", { projectId }),
  setNotes: (entryId: number, notes: string) => call<void>("set_notes", { entryId, notes }),
  /** Adds `seconds` to `day`'s entry for the project, creating it if needed. */
  addManualTime: (projectId: number, day: string, seconds: number, notes?: string) =>
    call<Entry>("add_manual_time", { projectId, day, seconds, notes }),
  setEntrySeconds: (entryId: number, seconds: number) =>
    call<void>("set_entry_seconds", { entryId, seconds }),
  deleteEntry: (entryId: number) => call<void>("delete_entry", { entryId }),
  createProject: (name: string) => call<Project>("create_project", { name }),
  renameProject: (projectId: number, name: string) =>
    call<void>("rename_project", { projectId, name }),
  setProjectColor: (projectId: number, color: string) =>
    call<void>("set_project_color", { projectId, color }),
  setProjectArchived: (projectId: number, archived: boolean) =>
    call<void>("set_project_archived", { projectId, archived }),
  /** Adds `kind` enabled and unconfigured; refused if the project already has it. */
  addIntegration: (projectId: number, kind: IntegrationKind) =>
    call<Integration>("add_integration", { projectId, kind }),
  setIntegrationEnabled: (projectId: number, kind: IntegrationKind, enabled: boolean) =>
    call<void>("set_integration_enabled", { projectId, kind, enabled }),
  /** Resolves to the config as stored: trimmed and normalized, or refused. */
  setIntegrationConfig: (projectId: number, config: IntegrationConfig) =>
    call<IntegrationConfig>("set_integration_config", { projectId, config }),
  /** Deletes the credential, then the integration. */
  removeIntegration: (projectId: number, kind: IntegrationKind) =>
    call<void>("remove_integration", { projectId, kind }),
  /** `minutes: null` turns rounding off; refused unless a step in `Snapshot.roundingSteps`. */
  setProjectRounding: (projectId: number, minutes: number | null, mode: RoundingMode) =>
    call<void>("set_project_rounding", { projectId, minutes, mode }),
  setSetting: (key: string, value: string) => call<void>("set_setting", { key, value }),
  /** Brings in v1 sessions recorded since the last import; still-open ones wait. */
  importV1Again: () => call<ImportReport>("import_v1_again"),
  /** Copies the database to a new timestamped file; resolves to its path. */
  backupNow: () => call<string>("backup_now"),
  /** Whether the app starts hidden in the tray at login; `null` where that isn't supported. */
  startAtLogin: () => call<boolean | null>("start_at_login"),
  setStartAtLogin: (enabled: boolean) => call<void>("set_start_at_login", { enabled }),
  /** The saved credential's last four characters, or `null`; the secret never reaches the UI. */
  integrationCredentialStatus: (projectId: number, kind: IntegrationKind) =>
    call<{ hint: string } | null>("integration_credential_status", { projectId, kind }),
  /** Checks the secret with the provider and stores it only if accepted. */
  saveIntegrationCredential: (projectId: number, kind: IntegrationKind, secret: string) =>
    call<Connected>("save_integration_credential", { projectId, kind, secret }),
  testIntegration: (projectId: number, kind: IntegrationKind) =>
    call<Connected>("test_integration", { projectId, kind }),
  /** What was done on local `day`, from every enabled integration; reads only. */
  suggestNotes: (projectId: number, day: string) =>
    call<Suggested>("suggest_notes", { projectId, day }),

  copy: (text: string) => (inTauri ? writeText(text) : navigator.clipboard.writeText(text)),

  /** Fires when the timer changes outside the window (e.g. from the tray). */
  onTimerChanged: (fn: () => void): Promise<() => void> =>
    inTauri ? listen("timer-changed", fn) : Promise.resolve(() => {}),
};
