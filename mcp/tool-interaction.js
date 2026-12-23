// Interactivity is opt-in per request. Never elicit credentials, execution
// options or paths. Only repair a missing search term or context question.
import { createHash } from "node:crypto";
import {
  CLIENT_CAPABILITIES_META_KEY, ProtocolError, ProtocolErrorCode, acceptedContent, inputRequired,
} from "@modelcontextprotocol/server";

export function acceptsForms(req) {
  const cap = req.envelope?.[CLIENT_CAPABILITIES_META_KEY]?.elicitation;
  return Boolean(cap && (cap.form || Object.keys(cap).length === 0));
}

const families = new Map([
  ["leio_code_context", "context"], ["prepare_repository_context", "context"],
  ["leio_code_find", "find"], ["search_repository", "find"],
  ["leio_code_explain", "explain"], ["explain_repository", "explain"],
  ["leio_code_graph", "graph"], ["graph_repository", "graph"],
]);

function missingField(family, args) {
  if (family === "context") return args.task === undefined && args.diff !== true ? "task" : null;
  if (!args.kind || typeof args.kind !== "string" || args.needle !== undefined) return null;
  if (family === "find" && ["binary", "route"].includes(args.kind)) return null;
  if (family === "graph" && args.kind === "dead-code") return null;
  return "needle";
}

// These tools accept flat JSON arguments. Bind even unrecognized fields
// without putting raw paths or user-supplied content in the state token.
function fingerprint(name, args) {
  const sorted = Object.keys(args).sort().map(key => [key, args[key]]);
  return createHash("sha256").update(JSON.stringify([name, sorted])).digest("hex");
}

const invalid = () => new ProtocolError(ProtocolErrorCode.InvalidParams, "Invalid tool continuation");

export async function toolInput(request, ctx, states, otherInteractive, hosted) {
  const { name, arguments: args = {} } = request.params;
  const req = ctx.mcpReq;
  const token = req.requestState();
  const answers = req.inputResponses;
  const retry = token !== undefined || answers !== undefined;
  // Do not expose a tool from the other catalog through elicitation.
  const family = name.startsWith("leio_code_") === hosted ? undefined : families.get(name);
  if (!family) {
    if (retry && !otherInteractive.includes(name)) throw invalid();
    return { request };
  }
  const field = missingField(family, args);
  if (!field || !acceptsForms(req)) {
    if (retry) throw invalid();
    return { request };
  }
  const scope = fingerprint(name, args);
  // SDK middleware sees the raw wire token before handler verification.
  // Authenticate it here too, including on paths that return without next().
  if (retry) {
    if (typeof token !== "string") throw invalid();
    const state = await states.verify(token, ctx).catch(() => { throw invalid(); });
    if (state?.scope !== scope || state?.field !== field) throw invalid();
  }
  const answer = answers?.[field];
  if (answer === undefined) {
    const message = field === "task"
      ? "What should LEIO investigate in this repository?"
      : "Which symbol or search term should LEIO look up?";
    return { pending: inputRequired({
      inputRequests: {
        [field]: inputRequired.elicit({
          message,
          requestedSchema: {
            type: "object", required: [field],
            properties: { [field]: { type: "string", minLength: 1, maxLength: 4096 } },
          },
        }),
      },
      requestState: await states.mint({ field, scope }, ctx),
    }) };
  }
  if (answer?.action === "cancel" || answer?.action === "decline") {
    return { declined: "Input declined. No repository query ran. Supply " + field + " to retry." };
  }
  const value = acceptedContent(answers, field)?.[field];
  if (typeof value !== "string" || !value.trim() || value.length > 4096 || value.includes("\0")) throw invalid();
  return { request: {
    ...request, params: { ...request.params, arguments: { ...args, [field]: value } },
  } };
}

// Three real milestones at most, regardless of how many CLI processes run.
// Each request has its own counter. No timer, caller input or repository path.
export function toolProgress(req, active) {
  const progressToken = req._meta?.progressToken;
  if (progressToken === undefined || active.has(progressToken)) return undefined;
  active.add(progressToken);
  let last = 0;
  return async (progress, message) => {
    if (req.signal.aborted || progress <= last) return;
    last = progress;
    await req.notify({
      method: "notifications/progress",
      params: { progressToken, progress, total: 3, message },
    });
  };
}
