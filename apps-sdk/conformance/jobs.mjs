// Exercise the actual SDK Tasks extension across independent HTTP requests.
// The process owns the store. Its synthetic jobs never touch the filesystem.
import { setTimeout as wait } from "node:timers/promises";
import { acceptedContent, inputRequired } from "@modelcontextprotocol/server";
import { TasksExtension, InMemoryTaskStore, declaresTasksExtension } from "@modelcontextprotocol/server/ext/tasks";
import { z } from "zod";
import { form, nameQuery, result } from "./rounds.mjs";

const store = new InMemoryTaskStore();
export const jobs = new TasksExtension(store, { defaultTtlMs: 180000, defaultPollIntervalMs: 100 });

async function submit(ctx, run) {
  const task = await jobs.create(ctx);
  const handle = store.handle(task.taskId);
  void run(handle).catch(async () => {
    if (!handle.signal.aborted) await handle.fail({ code: -32603, message: "Job failed" });
  });
  return task;
}

export function registerJobs(tool) {
  tool("greet", ({ name }) => result("Hello, " + name + "!"), z.object({ name: z.string() }));
  tool("slow_compute", async ({ seconds, label }, ctx) => {
    const value = result("Computed " + (label ?? "sample") + " in " + seconds + "s");
    if (!declaresTasksExtension(ctx)) {
      await wait(seconds * 1000, undefined, { signal: ctx.mcpReq.signal });
      return value;
    }
    return submit(ctx, async handle => {
      await handle.status("Computing");
      await wait(seconds * 1000, undefined, { signal: handle.signal });
      await handle.complete(value);
    });
  }, z.object({ seconds: z.number().min(0).max(120), label: z.string().optional() }));
  tool("failing_job", (_, ctx) => submit(ctx, async handle => {
    await handle.complete({ isError: true, ...result("Invalid input document") });
  }));
  tool("protocol_error_job", (_, ctx) => submit(ctx, async handle => {
    await handle.fail({ code: -32603, message: "Processing unavailable" });
  }));
  tool("confirm_delete", ({ filename }, ctx) => submit(ctx, async handle => {
    const reply = await handle.requireInput({ confirm: form("confirm", "Simulate removal of " + filename + "?", "boolean") });
    const choice = acceptedContent(reply, "confirm")?.confirm;
    await handle.complete(result(choice === true ? "Confirmed simulation" : "Cancelled simulation"));
  }), z.object({ filename: z.string() }));
  tool("multi_input", (_, ctx) => submit(ctx, async handle => {
    const replies = await handle.requireInput({
      first: form("confirm", "Approve stage one?", "boolean"),
      second: form("confirm", "Approve stage two?", "boolean"),
    });
    await handle.complete(result(Object.keys(replies).sort().join(", ")));
  }));
  tool("test_tool_with_task", (_, ctx) => {
    const name = acceptedContent(ctx.mcpReq.inputResponses, "user_name")?.name;
    if (typeof name !== "string") return inputRequired({ inputRequests: nameQuery });
    return submit(ctx, async handle => handle.complete(result("Welcome " + name)));
  });
}
