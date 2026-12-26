// The acceptance test's hub: sign-in as the contract tests' hub answers it (dynamic client registration, PKCE S256, a token for /api/v1),
// and what the web UI's shell and Sessions page read, in the shapes Spanwire/spanwire's openapi.json and live.md give them.
import { createServer } from "node:http";
import { createHash, randomUUID } from "node:crypto";

const owner = { kind: "person", id: "u-1", name: "marcel" };
const station = (id, name, boundary, extra = {}) => ({
  id,
  name,
  owner,
  boundary,
  online: true,
  outdatedProtocol: null,
  removes: true,
  connectsAgents: boundary === "connected",
  drives: boundary === "connected",
  takesOver: false,
  lastSeenAt: new Date().toISOString(),
  snapshotAt: new Date().toISOString(),
  tokenPrefix: "sws_abc",
  install: { startDir: null, claudeCommand: null, claudeConfigDir: null },
  host: null,
  sessions: 0,
  needsYou: 0,
  leftovers: [],
  failingSources: [],
  update: null,
  tasks: "on",
  tasksAtOnce: null,
  machine: null,
  wake: { forTasks: false, state: null, askedAt: null, blocked: "online", message: null },
  cleanUp: null,
  selfUpdate: {
    by: null,
    state: null,
    askedAt: null,
    givesUpAt: null,
    endedAt: null,
    from: null,
    message: null,
    output: null,
    blocked: "up_to_date",
  },
  ...extra,
});
const session = (id, name, state) => ({
  sessionId: id,
  shortId: id.slice(0, 6),
  name,
  label: name, // what the page shows: the hub computes it (Spanwire/spanwire#404)
  kind: "claude",
  cwd: "/Users/marcel/work",
  startedAt: new Date().toISOString(),
  status: state,
  statusSince: new Date().toISOString(),
  stateReason: "",
  firstRequest: null,
  activity: null,
  title: null,
  remoteUrl: null,
  tmux: null,
  clones: [],
  agent: null,
  runner: null,
  model: null,
  mode: null,
  modes: [],
  requests: [],
  usage: null,
  subagents: [],
  stoppedReason: "",
  continuedAs: null,
  selection: null,
  remoteControl: false,
  label: name,
  state,
  stopped: false,
  reportedState: state,
  stationId: "st-1",
  station: "studio",
  stationOnline: true,
  inRoots: true,
  stationRoots: [],
  codingAgent: { id: "claude", name: "Claude Code" },
  agentWorkspaces: [],
  dismissed: false,
  archived: false,
});

/** The hub's stations and sessions: one connected station with a session, one presence-only station that needs the person twice. */
export const LISTED = {
  stations: [station("st-1", "studio", "connected", { sessions: 1 }), station("st-2", "laptop", "presence", { needsYou: 2 })],
  sessions: [session("se-1-coordinator", "coordinator", "working")],
};
/** What the live stream sends next: a third station came online. */
export const CHANGED = { ...LISTED, stations: [...LISTED.stations, station("st-3", "workbench", "connected")] };

const ME = { id: "u-1", email: "marcel@example.org", handle: "marcel", personAgentId: "a-1" };
const ACCOUNT = { name: "Marcel", email: ME.email, timeZone: null, passkeys: [], sessions: 1, tokens: [], connections: [] };
const CHAT = { you: "marcel", conversations: [], directory: [], workspaceIds: [] };

/** Starts the hub; `token` and `refresh` are what it hands out. */
export function startHub({ token, refresh }) {
  const seen = [];
  const codes = new Map();
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://hub");
    let body = "";
    for await (const chunk of req) body += chunk;
    seen.push({ method: req.method, path: url.pathname, auth: req.headers.authorization ?? null });
    const json = (status, value) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(value));
    };
    if (url.pathname === "/api/auth/oauth2/register") {
      return json(201, { client_id: "client-1", ...JSON.parse(body) });
    }
    if (url.pathname === "/api/auth/oauth2/authorize") {
      // The person signs in and allows the app at once: back to the app's loopback port with a code.
      const q = url.searchParams;
      const code = randomUUID();
      codes.set(code, q.get("code_challenge"));
      const back = new URL(q.get("redirect_uri"));
      back.searchParams.set("code", code);
      back.searchParams.set("state", q.get("state"));
      res.writeHead(302, { location: back.href });
      return res.end();
    }
    if (url.pathname === "/api/auth/oauth2/token") {
      const form = new URLSearchParams(body);
      const challenge = codes.get(form.get("code"));
      const verifier = form.get("code_verifier") ?? "";
      if (!challenge || createHash("sha256").update(verifier).digest("base64url") !== challenge) {
        return json(400, { error: "invalid_grant" });
      }
      codes.delete(form.get("code"));
      return json(200, { access_token: token, refresh_token: refresh, token_type: "Bearer", expires_in: 3600 });
    }
    if (req.headers.authorization !== `Bearer ${token}`) return json(401, { error: "sign in first" });
    const get = req.method === "GET";
    if (get && url.pathname === "/api/v1/me") return json(200, ME);
    if (get && url.pathname === "/api/v1/me/account") return json(200, ACCOUNT);
    if (get && url.pathname === "/api/v1/sessions") return json(200, LISTED);
    if (get && url.pathname === "/api/v1/chat") return json(200, CHAT);
    if (url.pathname.startsWith("/api/live/")) {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      res.write(": connected\n\n");
      const send = (event, data) => res.write(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`);
      if (url.pathname === "/api/live/notifications") return send("notifications", { unread: 0, recent: [] });
      if (url.pathname === "/api/live/sessions") {
        send("sessions", LISTED);
        const later = setTimeout(() => send("sessions", CHANGED), 1500);
        req.on("close", () => clearTimeout(later));
        return;
      }
    }
    json(404, { error: "not here", code: "not_found" });
  });
  return new Promise((resolve) =>
    server.listen(0, "127.0.0.1", () => resolve({ server, seen, base: `http://127.0.0.1:${server.address().port}` })),
  );
}
