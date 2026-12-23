// Public, finite suggestions only. No repository lookup, paths or caller data.
import { acceptsForms } from "./tool-interaction.js";
import {
  ProtocolError, ProtocolErrorCode, ResourceTemplate,
  acceptedContent, completable, inputRequired,
} from "@modelcontextprotocol/server";
import { z } from "zod";

export const REVIEW_URI = "leio://review/{language}";
export const REVIEW_PROMPT = "code_review";
const profiles = new Map([
  ["rust", [["axum", "actix-web", "rocket", "tokio"], "Check ownership, error propagation and cancellation at await points."]],
  ["python", [["flask", "django", "fastapi", "pytorch", "pyside"], "Check exceptions, mutable defaults and resource cleanup."]],
  ["typescript", [["react", "vue", "angular", "express"], "Check type narrowing and rejected promises."]],
  ["javascript", [["react", "vue", "express"], "Check asynchronous errors and untrusted input."]],
  ["go", [["gin", "echo"], "Check error paths, goroutine shutdown and context cancellation."]],
  ["java", [["spring", "quarkus"], "Check exception boundaries and thread safety."]],
  ["tsx", [["react", "preact"], "Check rendering, effect cleanup and stable component keys."]],
  ["csharp", [["aspnet", "blazor"], "Check nullable values and disposal of asynchronous resources."]],
  ["bash", [[], "Check quoting, exit statuses and temporary file cleanup."]],
  ["html", [[], "Check accessible names, document structure and output escaping."]],
  ["css", [[], "Check selector scope, focus states and responsive layouts."]],
  ["swift", [["swiftui", "uikit"], "Check actor isolation, optional values and reference cycles."]],
  ["c", [[], "Check bounds, object lifetimes and cleanup on early returns."]],
  ["cpp", [["qt"], "Check ownership, iterator invalidation and exception safety."]],
]);
const languages = [...profiles.keys()];
const frameworks = [...new Set([...profiles.values()].flatMap(([names]) => names))];
const invalid = () => new ProtocolError(ProtocolErrorCode.InvalidParams, "Invalid code review reference or argument");

function suggest(values, input) {
  const query = input.toLowerCase();
  const rank = value => value === query ? 0 : value.startsWith(query) ? 1 : 2;
  return values.filter(value => value.includes(query)).sort((a, b) => rank(a) - rank(b));
}

function checklist(language, framework) {
  const [allowed, focus] = profiles.get(language) ?? [];
  if (!allowed || (framework !== undefined && !allowed.includes(framework))) throw invalid();
  return [
    "Review the selected " + language + (framework ? " (" + framework + ")" : "") + " changes.",
    focus,
    "Prioritize observable regressions. Cite file and line evidence, show a reproducer and identify missing tests.",
  ].join(" ");
}

export function registerReview(server, allowCompletion, states) {
  const language = value => suggest(languages, value);
  server.registerPrompt(REVIEW_PROMPT, {
    title: "Review code changes",
    description: "Generate a language-specific code review checklist for the selected changes.",
    argsSchema: z.object({
      language: completable(z.string(), language).optional(),
      framework: completable(z.string(), (value, context) => {
        const selected = context?.arguments?.language;
        const candidates = selected === undefined ? frameworks : profiles.get(selected)?.[0];
        if (!candidates) throw invalid();
        return suggest(candidates, value);
      }).optional(),
    }).strict(),
  }, async ({ language, framework }, ctx) => {
    const req = ctx.mcpReq;
    const state = req.requestState();
    if (state !== undefined || req.inputResponses !== undefined) {
      if (state?.prompt !== REVIEW_PROMPT || state.framework !== framework || language !== undefined) {
        throw invalid();
      }
      const answer = req.inputResponses?.language;
      if (answer !== undefined) {
        language = acceptedContent(req.inputResponses, "language")?.language;
        if (!profiles.has(language)) throw invalid();
      }
    }
    if (language === undefined) {
      if (!acceptsForms(req)) throw invalid();
      const choices = languages.filter(key => framework === undefined || profiles.get(key)[0].includes(framework));
      if (!choices.length) throw invalid();
      return inputRequired({
        requestState: await states.mint({ prompt: REVIEW_PROMPT, framework }, ctx),
        inputRequests: {
          language: inputRequired.elicit({
            message: "Which language should the review cover?",
            requestedSchema: {
              type: "object", required: ["language"],
              properties: { language: { type: "string", enum: choices } },
            },
          }),
        },
      });
    }
    return { messages: [{ role: "user", content: { type: "text", text: checklist(language, framework) } }] };
  });
  server.registerResource("review-checklist", new ResourceTemplate(REVIEW_URI, {
    list: undefined, complete: { language },
  }), { title: "Code review checklist", mimeType: "text/plain" }, (uri, variables) => ({
    contents: [{ uri: uri.href, text: checklist(variables.language), mimeType: "text/plain" }],
  }));

  server.server.use("completion/complete", async (request, ctx, next) => {
    if (!allowCompletion()) throw new ProtocolError(ProtocolErrorCode.InternalError, "Completion rate limit reached");
    const { ref, argument, context } = request.params ?? {};
    const prompt = ref?.type === "ref/prompt" && ref.name === REVIEW_PROMPT;
    const template = ref?.type === "ref/resource" && ref.uri === REVIEW_URI;
    const selected = context?.arguments;
    // Other registered prompts and templates have their own argument schemas.
    if (!prompt && !template) return next(request, ctx);
    if (!argument ||
        (selected?.language && selected?.framework && !profiles.get(selected.language)?.[0].includes(selected.framework)) ||
        !(argument.name === "language" || (prompt && argument.name === "framework")) ||
        typeof argument.value !== "string" || argument.value.length > 128 ||
        /[\x00-\x1f\x7f]/.test(argument.value) ||
        Object.entries(selected ?? {}).some(([key, value]) =>
          key === "language" ? !profiles.has(value) : key !== "framework" || !prompt || !frameworks.includes(value))) {
      throw invalid();
    }
    return next(request, ctx);
  });
}
