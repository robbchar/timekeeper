// In-memory stand-in for the Rust backend, used only when the UI is opened in
// a plain browser. Synthetic data; no real records.

import type {
  Connected,
  Entry,
  IdlePrompt,
  ImportReport,
  Integration,
  IntegrationConfig,
  IntegrationKind,
  Project,
  RoundingMode,
  Snapshot,
  Status,
  Suggested,
  Totals,
} from "./api";
import { addDays, localDay } from "./format";

const projects: Project[] = [
  {
    id: 1,
    name: "Acme Portal",
    color: "teal",
    archived: false,
    integrations: [
      { enabled: true, config: { kind: "linear", teamKey: null } },
      { enabled: true, config: { kind: "github", owner: "acme-co", repos: ["web"] } },
    ],
    roundingMinutes: null,
    roundingMode: "nearest",
  },
  {
    id: 2,
    name: "Side project",
    color: "gold",
    archived: false,
    integrations: [],
    roundingMinutes: null,
    roundingMode: "nearest",
  },
];

const palette = ["teal", "coral", "blue", "gold", "purple", "green"];
const roundingSteps = [5, 6, 10, 15, 30, 60];

function project(id: unknown): Project {
  const p = projects.find((x) => x.id === id);
  if (!p) throw new Error(`project ${String(id)} not found`);
  return p;
}

const notes = [
  "ACME-112 auth callback; review PR feedback",
  "ACME-118 dashboard filters, pairing on ACME-120",
  "standup, planning, ACME-121 spike on charts",
  "ACME-125 timeline notes; bug bash",
  "demo prep (ACME-130, ACME-131)",
];

interface MockEntry extends Entry {
  closedSeconds: number;
}

const today = localDay();
const entries: MockEntry[] = [];
let nextId = 1;
for (let i = 1; i <= 40; i++) {
  const day = addDays(today, -i);
  const dow = new Date(day + "T12:00:00").getDay();
  if (dow === 0) continue;
  const secs = 3600 * (2 + ((i * 7) % 5)) + 60 * ((i * 13) % 60);
  entries.push({
    id: nextId++,
    projectId: 1,
    projectName: projects[0].name,
    projectColor: projects[0].color,
    day,
    notes: notes[i % notes.length],
    seconds: secs,
    closedSeconds: secs,
    running: false,
  });
  if (i % 9 === 0) {
    entries.push({
      id: nextId++,
      projectId: 2,
      projectName: projects[1].name,
      projectColor: projects[1].color,
      day,
      notes: "kata: filterable list",
      seconds: 1800,
      closedSeconds: 1800,
      running: false,
    });
  }
}

let running: { entryId: number; startedAt: number } | null = null;
let lastProjectId: number | null = 1;
const settings: Record<string, string> = {};
let v1ImportedAt: string | null = null;
let startAtLogin = false;
let idlePrompt: IdlePrompt | null = null;
// Secrets held in memory only, keyed `${projectId}:${kind}`; a browser preview never calls a provider.
const credentials = new Map<string, string>();
const credentialKey = (projectId: unknown, kind: unknown) => `${String(projectId)}:${String(kind)}`;
const NO_CREDENTIAL: Record<IntegrationKind, string> = {
  linear: "No Linear API key is saved.",
  github: "No GitHub token is saved.",
};
const EMPTY_SECRET: Record<IntegrationKind, string> = {
  linear: "Paste a Linear API key first.",
  github: "Paste a GitHub token first.",
};
const SECRET_PREFIX: Record<IntegrationKind, string> = {
  linear: "lin_api_",
  github: "github_pat_",
};
const UNAUTHORIZED: Record<IntegrationKind, string> = {
  linear:
    "Linear didn't accept this key. Check that it's a personal API key that hasn't been revoked.",
  github:
    "GitHub didn't accept this token. Check that it's a fine-grained token that hasn't expired.",
};
const CANNED_LINE: Record<IntegrationKind, string> = {
  linear: "access (LABS-1)",
  github: "review (PR 302)",
};

function integration(projectId: unknown, kind: unknown): Integration {
  const found = project(projectId).integrations.find((i) => i.config.kind === kind);
  if (!found) throw new Refused(`project ${String(projectId)} has no ${String(kind)} integration`);
  return found;
}

// Mirrors the core's normalization and messages.
function validated(config: IntegrationConfig): IntegrationConfig {
  if (config.kind === "linear") {
    const key = (config.teamKey ?? "").trim();
    if (key && !/^[a-z0-9]+$/i.test(key)) {
      throw new Refused(`a Linear team key is letters and digits, like LABS (got "${key}")`);
    }
    return { kind: "linear", teamKey: key ? key.toUpperCase() : null };
  }
  const owner = config.owner.trim();
  if (!/^(?!-)(?!.*--)[a-z0-9-]{1,39}(?<!-)$/i.test(owner)) {
    throw new Refused(
      `a GitHub owner is the org or user name from its URL, like acme-co (got "${owner}")`,
    );
  }
  const repos: string[] = [];
  for (const raw of config.repos.map((r) => r.trim()).filter(Boolean)) {
    const [head, tail] = raw.split("/", 2);
    const name = tail !== undefined && head.toLowerCase() === owner.toLowerCase() ? tail : raw;
    if (!/^[a-z0-9._-]{1,100}$/i.test(name)) {
      throw new Refused(`a repo is a name in ${owner}, like web (got "${raw}")`);
    }
    if (!repos.some((r) => r.toLowerCase() === name.toLowerCase())) repos.push(name);
  }
  return { kind: "github", owner, repos };
}

function connected(secret: string): Connected {
  return { hint: secret.slice(-4), account: "Mock Viewer", expires: null, warning: null };
}

function secondsOf(e: MockEntry): number {
  const live = running?.entryId === e.id ? (Date.now() - running.startedAt) / 1000 : 0;
  return Math.round(e.closedSeconds + live);
}

function status(): Status {
  if (!running) return { running: null, elapsedSeconds: 0 };
  const e = entries.find((x) => x.id === running!.entryId)!;
  return {
    running: {
      entryId: e.id,
      projectId: e.projectId,
      projectName: e.projectName,
      intervalStartedAt: new Date(running.startedAt).toISOString(),
      priorSeconds: e.closedSeconds,
    },
    elapsedSeconds: secondsOf(e),
  };
}

function stop() {
  if (!running) return;
  const e = entries.find((x) => x.id === running!.entryId)!;
  e.closedSeconds = secondsOf(e);
  running = null;
}

function sum(from: string, to: string, projectId: number | null) {
  return entries
    .filter((e) => e.day >= from && e.day <= to && (projectId == null || e.projectId === projectId))
    .reduce((n, e) => n + secondsOf(e), 0);
}

// A refusal the real core would return; only these become Tauri-style string rejections.
class Refused extends Error {}

// Async like real IPC, so throws surface as rejections; Tauri rejects with the message string.
export function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  return (
    Promise.resolve()
      .then(() => handle<T>(cmd, args))
      // eslint-disable-next-line @typescript-eslint/prefer-promise-reject-errors -- matches Tauri's string rejections
      .catch((err: unknown) => Promise.reject(err instanceof Refused ? err.message : err))
  );
}

function handle<T>(cmd: string, a: Record<string, unknown>): T {
  switch (cmd) {
    case "snapshot": {
      // Copies, ordered like the backend: active first, then by name in SQLite's binary order.
      const sorted = projects
        .map((p) => ({ ...p }))
        .sort(
          (x, y) =>
            Number(x.archived) - Number(y.archived) ||
            (x.name < y.name ? -1 : x.name > y.name ? 1 : 0),
        );
      const active = sorted.filter((p) => !p.archived);
      return {
        status: status(),
        projects: sorted,
        palette,
        roundingSteps,
        resumeProjectId: (active.find((p) => p.id === lastProjectId) ?? active[0])?.id ?? null,
        settings,
        startup: { recovered: null, imported: null, importError: null },
        dataDir: "(browser preview: in-memory sample data)",
        v1ImportedAt,
        idleSupported: true,
        idlePrompt,
      } satisfies Snapshot as T;
    }
    case "start": {
      const projectId = a.projectId as number;
      if (running && entries.find((e) => e.id === running!.entryId)!.projectId === projectId)
        return status() as T;
      stop();
      let e = entries.find((x) => x.projectId === projectId && x.day === localDay());
      if (!e) {
        const p = projects.find((x) => x.id === projectId)!;
        e = {
          id: nextId++,
          projectId,
          projectName: p.name,
          projectColor: p.color,
          day: localDay(),
          notes: (a.notes as string | undefined)?.trim() ?? "",
          seconds: 0,
          closedSeconds: 0,
          running: false,
        };
        entries.unshift(e);
      }
      running = { entryId: e.id, startedAt: Date.now() };
      lastProjectId = projectId;
      return status() as T;
    }
    case "stop":
      stop();
      idlePrompt = null;
      return status() as T;
    case "answer_idle_prompt": {
      if (idlePrompt && running && !(a.keep as boolean)) {
        // Keep what was timed before going idle; time again from the return.
        const e = entries.find((x) => x.id === running!.entryId)!;
        const kept = (Date.parse(idlePrompt.since) - running.startedAt) / 1000;
        e.closedSeconds += Math.max(0, kept);
        running.startedAt = Date.parse(idlePrompt.returnedAt);
      }
      idlePrompt = null;
      return status() as T;
    }
    case "entries":
      return entries
        .filter(
          (e) =>
            e.day >= (a.from as string) &&
            e.day <= (a.to as string) &&
            (a.projectId == null || e.projectId === a.projectId),
        )
        .sort((x, y) => (x.day < y.day ? 1 : x.day > y.day ? -1 : y.id - x.id))
        .map((e) => ({ ...e, seconds: secondsOf(e), running: running?.entryId === e.id })) as T;
    case "totals": {
      const t = localDay();
      const sundayWeeks = settings.week_start === "sunday";
      const dow = sundayWeeks ? new Date().getDay() : (new Date().getDay() + 6) % 7;
      const pid = (a.projectId as number | null) ?? null;
      const monthFirst = t.slice(0, 8) + "01";
      const lastMonthEnd = addDays(monthFirst, -1);
      const lastMonthFirst = lastMonthEnd.slice(0, 8) + "01";
      return {
        today: sum(t, t, pid),
        thisWeek: sum(addDays(t, -dow), t, pid),
        thisMonth: sum(monthFirst, t, pid),
        lastMonth: sum(lastMonthFirst, lastMonthEnd, pid),
      } satisfies Totals as T;
    }
    case "set_notes": {
      const e = entries.find((x) => x.id === a.entryId);
      if (e) e.notes = (a.notes as string).trim();
      return undefined as T;
    }
    case "add_manual_time": {
      const projectId = a.projectId as number;
      const day = a.day as string;
      const seconds = a.seconds as number;
      const note = (a.notes as string | undefined)?.trim() ?? "";
      if (!(seconds > 0 && seconds <= 24 * 3600))
        throw new Error("manual time must be between 1 second and 24 hours");
      if (day > localDay()) throw new Error(`can't add time to a future day (${day})`);
      const p = projects.find((x) => x.id === projectId);
      if (!p) throw new Error(`project ${projectId} not found`);
      let e = entries.find((x) => x.projectId === projectId && x.day === day);
      if (!e) {
        e = {
          id: nextId++,
          projectId,
          projectName: p.name,
          projectColor: p.color,
          day,
          notes: note,
          seconds: 0,
          closedSeconds: 0,
          running: false,
        };
        entries.unshift(e);
      } else if (note) {
        e.notes = e.notes ? `${e.notes}\n${note}` : note;
      }
      e.closedSeconds += seconds;
      return { ...e, seconds: secondsOf(e), running: running?.entryId === e.id } as T;
    }
    case "set_entry_seconds": {
      const e = entries.find((x) => x.id === a.entryId);
      if (!e) throw new Error(`entry ${String(a.entryId)} not found`);
      if (running?.entryId === e.id) throw new Error("stop the timer before editing its duration");
      const seconds = a.seconds as number;
      if (seconds < 0) throw new Error("duration can't be negative");
      if (seconds > 24 * 3600) throw new Error("duration can't exceed 24 hours");
      e.closedSeconds = seconds;
      return undefined as T;
    }
    case "delete_entry": {
      const id = a.entryId as number;
      const i = entries.findIndex((x) => x.id === id);
      if (i < 0) throw new Refused(`entry ${id} not found`);
      if (running?.entryId === id) throw new Refused(`stop the timer before deleting entry ${id}`);
      entries.splice(i, 1);
      return undefined as T;
    }
    case "create_project": {
      const p: Project = {
        id: projects.length + 1,
        name: (a.name as string).trim(),
        color: palette[projects.length % palette.length],
        archived: false,
        integrations: [],
        roundingMinutes: null,
        roundingMode: "nearest",
      };
      projects.push(p);
      return p as T;
    }
    case "rename_project": {
      const name = (a.name as string).trim();
      if (!name) throw new Error("project name is empty");
      project(a.projectId).name = name;
      for (const e of entries) if (e.projectId === a.projectId) e.projectName = name;
      return undefined as T;
    }
    case "set_project_color": {
      const color = a.color as string;
      if (!palette.includes(color)) throw new Error(`unknown project color "${color}"`);
      project(a.projectId).color = color;
      for (const e of entries) if (e.projectId === a.projectId) e.projectColor = color;
      return undefined as T;
    }
    case "set_project_archived":
      project(a.projectId).archived = a.archived as boolean;
      return undefined as T;
    case "set_setting":
      settings[a.key as string] = a.value as string;
      return undefined as T;
    case "import_v1_again":
      // No v1 database in the browser preview, so there's never anything new.
      v1ImportedAt = new Date().toISOString();
      return {
        projects: 0,
        entries: 0,
        seconds: 0,
        unclosedSessions: 0,
        missingDurations: 0,
        alreadyImported: 0,
        orphanedSessions: 0,
        unparseableSessions: 0,
        stillOpen: 0,
      } satisfies ImportReport as T;
    case "backup_now":
      return "(browser preview: nothing written)" as T;
    case "start_at_login":
      return startAtLogin as T;
    case "set_start_at_login":
      startAtLogin = a.enabled as boolean;
      return undefined as T;
    case "add_integration": {
      const p = project(a.projectId);
      const kind = a.kind as IntegrationKind;
      if (p.integrations.some((i) => i.config.kind === kind)) {
        throw new Refused(`project ${p.id} already has a ${kind} integration`);
      }
      const added: Integration = {
        enabled: true,
        config: kind === "linear" ? { kind, teamKey: null } : { kind, owner: "", repos: [] },
      };
      p.integrations.push(added);
      return { ...added } as T;
    }
    case "set_integration_enabled":
      integration(a.projectId, a.kind).enabled = a.enabled as boolean;
      return undefined as T;
    case "set_integration_config": {
      const config = validated(a.config as IntegrationConfig);
      integration(a.projectId, config.kind).config = config;
      return config as T;
    }
    case "remove_integration": {
      integration(a.projectId, a.kind);
      const p = project(a.projectId);
      p.integrations = p.integrations.filter((i) => i.config.kind !== a.kind);
      credentials.delete(credentialKey(a.projectId, a.kind));
      return undefined as T;
    }
    case "set_project_rounding": {
      const minutes = a.minutes as number | null;
      if (minutes !== null && !roundingSteps.includes(minutes)) {
        throw new Refused(
          `rounding step must be one of [${roundingSteps.join(", ")}] minutes (got ${minutes})`,
        );
      }
      const mode = a.mode as RoundingMode;
      if (!["up", "nearest", "down"].includes(mode)) {
        throw new Refused(`unknown rounding mode "${mode}"`);
      }
      const p = project(a.projectId);
      p.roundingMinutes = minutes;
      p.roundingMode = mode;
      return undefined as T;
    }
    case "integration_credential_status": {
      const secret = credentials.get(credentialKey(a.projectId, a.kind));
      return (secret ? { hint: secret.slice(-4) } : null) as T;
    }
    case "save_integration_credential": {
      const kind = a.kind as IntegrationKind;
      const secret = (a.secret as string).trim();
      if (!secret) throw new Refused(EMPTY_SECRET[kind]);
      const { config } = integration(a.projectId, kind);
      if (config.kind === "github" && !config.owner)
        throw new Refused("Set the GitHub owner first.");
      if (!secret.startsWith(SECRET_PREFIX[kind])) throw new Refused(UNAUTHORIZED[kind]);
      credentials.set(credentialKey(a.projectId, kind), secret);
      return connected(secret) as T;
    }
    case "test_integration": {
      const secret = credentials.get(credentialKey(a.projectId, a.kind));
      if (!secret) throw new Refused(NO_CREDENTIAL[a.kind as IntegrationKind]);
      return connected(secret) as T;
    }
    case "suggest_notes": {
      // A missing credential is a notice, not a failure; notices never become lines.
      const out: Suggested = { lines: [], notices: [] };
      for (const { enabled, config } of project(a.projectId).integrations) {
        if (!enabled) continue;
        if (credentials.has(credentialKey(a.projectId, config.kind))) {
          out.lines.push(CANNED_LINE[config.kind]);
        } else {
          out.notices.push({ source: config.kind, message: NO_CREDENTIAL[config.kind] });
        }
      }
      return out as T;
    }
  }
  throw new Error(`mock: unknown command ${cmd}`);
}

// `?idle` previews the idle prompt: timing for 40 minutes, away for 30 of them.
if (new URLSearchParams(window.location.search).has("idle")) {
  const minutesAgo = (m: number) => Date.now() - m * 60_000;
  const { entryId } = handle<Status>("start", { projectId: 1 }).running!;
  running = { entryId, startedAt: minutesAgo(40) };
  idlePrompt = {
    since: new Date(minutesAgo(31)).toISOString(),
    returnedAt: new Date(minutesAgo(1)).toISOString(),
  };
}
