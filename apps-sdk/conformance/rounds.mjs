import {
  CLIENT_CAPABILITIES_META_KEY, ProtocolError, ProtocolErrorCode, acceptedContent, inputRequired,
} from "@modelcontextprotocol/server";
import { requestStates } from "../../mcp/mcp-spec-2025-11-25.js";

export const result = text => ({ content: [{ type: "text", text }] });
export const form = (field, message, type = "string") => inputRequired.elicit({
  message,
  requestedSchema: { type: "object", properties: { [field]: { type } }, required: [field] },
});
const sample = text => inputRequired.createMessage({
  messages: [{ role: "user", content: { type: "text", text } }], maxTokens: 64,
});
export const nameQuery = { user_name: form("name", "What name should appear in the greeting?") };

export function registerRounds(server, tool) {
  const tools = [];
  const prompts = ["test_input_required_result_prompt"];
  const add = (suffix, execute) => {
    const name = "test_input_required_result_" + suffix;
    tools.push(name);
    tool(name, (_, ctx) => {
      const state = ctx.mcpReq.requestState();
      if (state !== undefined && state.name !== name) {
        throw new ProtocolError(ProtocolErrorCode.InvalidParams, "Wrong request state");
      }
      const ask = async (inputRequests, step) => inputRequired({
        inputRequests,
        ...(step && { requestState: await requestStates.mint({ name, ...step }, ctx) }),
      });
      return execute(ctx.mcpReq.inputResponses ?? {}, ask, state, ctx.mcpReq.envelope[CLIENT_CAPABILITIES_META_KEY]);
    });
  };
  const greeting = sample("Write a short greeting.");
  const roots = inputRequired.listRoots();
  const username = answers => acceptedContent(answers, "user_name")?.name;
  add("elicitation", (answers, ask) => typeof username(answers) === "string"
    ? result("Welcome " + username(answers)) : ask(nameQuery));
  add("sampling", (answers, ask) => {
    const message = answers.capital_question?.content?.text;
    return typeof message === "string" ? result(message) : ask({ capital_question: sample("Name the capital of France.") });
  });
  add("list_roots", (answers, ask) => Array.isArray(answers.client_roots?.roots)
    ? result(answers.client_roots.roots.map(root => root.uri).join(", ") || "No roots")
    : ask({ client_roots: roots }));
  for (const suffix of ["request_state", "tampered_state"]) {
    add(suffix, (answers, ask, state) => {
      const ok = acceptedContent(answers, "confirm")?.ok;
      if (state && typeof ok === "boolean") return result(ok ? "Confirmed" : "Declined");
      return ask({ confirm: form("ok", "Continue with the review?", "boolean") }, { round: 1 });
    });
  }
  add("multi_round", (answers, ask, state) => {
    const name = acceptedContent(answers, "step1")?.name;
    if (state?.round === 2) {
      const color = acceptedContent(answers, "step2")?.color;
      if (typeof color === "string") return result(state.nameValue + " chose " + color);
    }
    if (state?.round === 2 || (state?.round === 1 && typeof name === "string")) {
      return ask({ step2: form("color", "Choose a color.") }, { round: 2, nameValue: state.nameValue ?? name });
    }
    return ask({ step1: form("name", "Choose a display name.") }, { round: 1 });
  });
  add("multiple_inputs", (answers, ask, state) => {
    const name = username(answers);
    const message = answers.greeting?.content?.text;
    const list = answers.client_roots?.roots;
    return state && typeof name === "string" && typeof message === "string" && Array.isArray(list)
      ? result([message, name, list.length].join(" "))
      : ask({ ...nameQuery, greeting, client_roots: roots }, { round: 1 });
  });
  add("capabilities", (answers, ask, _, caps) => {
    const questions = {
      ...(caps.elicitation && nameQuery),
      ...(caps.sampling && { greeting }),
      ...(caps.roots && { client_roots: roots }),
    };
    const missing = Object.entries(questions).filter(([key]) => !Object.hasOwn(answers, key));
    return missing.length ? ask(Object.fromEntries(missing)) : result("All supported inputs received");
  });
  tools.push("test_missing_capability");
  tool("test_missing_capability", (_, { mcpReq }) => mcpReq.inputResponses?.greeting
    ? result("Greeting received") : inputRequired({ inputRequests: { greeting } }));
  server.registerPrompt(prompts[0], { description: "Request the review context" }, ({ mcpReq }) => {
    const value = acceptedContent(mcpReq.inputResponses, "user_context")?.context;
    return typeof value === "string"
      ? { messages: [{ role: "user", content: { type: "text", text: "Review " + value } }] }
      : inputRequired({ inputRequests: { user_context: form("context", "Which changes should be reviewed?") } });
  });
  return { tools, prompts };
}
