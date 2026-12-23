import { spawn } from "node:child_process";
import { AsyncLocalStorage } from "node:async_hooks";

// Scope cancellation to the current tool, including nested CLI invocations.
const request = new AsyncLocalStorage();
export function withRequestSignal(signal, run, progress) {
  return request.run({ signal, progress }, run);
}

export function activeSignal(other) {
  const signal = request.getStore()?.signal;
  return signal && other ? AbortSignal.any([signal, other]) : signal ?? other;
}

export function reportAnalysis() {
  return request.getStore()?.progress?.(2, "Running repository analysis");
}

// A checkout or index build may serve multiple concurrent HTTP calls.
// Each caller can leave immediately. Only the last one can stop the job.
export async function shareWork(jobs, key, run) {
  const signal = activeSignal();
  signal?.throwIfAborted();
  await reportAnalysis();
  signal?.throwIfAborted();
  let job = jobs.get(key);
  if (job?.controller.signal.aborted) {
    await job.result.catch(() => {});
    return shareWork(jobs, key, run);
  }
  if (!job) {
    const controller = new AbortController();
    const result = withRequestSignal(controller.signal, async () => run())
      .finally(() => jobs.delete(key));
    job = { controller, result, waiters: 0 };
    jobs.set(key, job);
  }
  job.waiters++;
  let leave;
  try {
    if (!signal) return await job.result;
    return await Promise.race([job.result, new Promise((_, reject) => {
      leave = () => reject(signal.reason);
      signal.addEventListener("abort", leave, { once: true });
      if (signal.aborted) leave();
    })]);
  } finally {
    if (leave) signal.removeEventListener("abort", leave);
    if (--job.waiters === 0 && jobs.has(key)) job.controller.abort();
  }
}

export async function runProcess(command, args, cwd, timeoutMs, envOverrides = {}) {
  const signal = activeSignal();
  signal?.throwIfAborted();
  await reportAnalysis();
  return new Promise((resolve, reject) => {
    signal?.throwIfAborted();
    const child = spawn(command, args, {
      signal,
      cwd,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, ...envOverrides },
    });

    let stdout = "";
    let stderr = "";
    let settled = false;
    let timer = null;
    let escalation;
    const forceAfterGrace = () => {
      if (escalation || child.exitCode !== null || child.signalCode !== null) return;
      escalation = setTimeout(() => {
        if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
      }, 1000);
      escalation.unref();
    };
    signal?.addEventListener("abort", forceAfterGrace, { once: true });

    if (timeoutMs > 0) {
      timer = setTimeout(() => {
        if (settled) {
          return;
        }
        settled = true;
        child.kill("SIGTERM");
        forceAfterGrace();
        reject(new Error(`leio-code timed out after ${timeoutMs}ms`));
      }, timeoutMs);
    }

    child.stdout.setEncoding("utf8").on("data", (chunk) => {
      stdout += chunk;
    });

    child.stderr.setEncoding("utf8").on("data", (chunk) => {
      stderr += chunk;
    });

    child.on("error", (error) => {
      if (settled) {
        return;
      }
      settled = true;
      if (timer) {
        clearTimeout(timer);
      }
      reject(error);
    });

    child.on("close", (code, exitSignal) => {
      clearTimeout(escalation);
      signal?.removeEventListener("abort", forceAfterGrace);
      if (settled) {
        return;
      }
      settled = true;
      if (timer) {
        clearTimeout(timer);
      }
      resolve({
        code: code ?? 1,
        signal: exitSignal ?? null,
        stdout,
        stderr,
      });
    });
  });
}

export function extractTrailingJson(stdout) {
  const trimmed = stdout.trim();
  if (!trimmed) {
    return null;
  }

  try {
    return JSON.parse(trimmed);
  } catch {
    // LEIO Code may print indexing progress before the final JSON envelope.
  }

  const lines = trimmed.split(/\r?\n/);
  for (let i = lines.length - 1; i >= 0; i -= 1) {
    if (!lines[i].trim().startsWith("{")) {
      continue;
    }

    const candidate = lines.slice(i).join("\n");
    try {
      return JSON.parse(candidate);
    } catch {
      // Continue searching upward.
    }
  }

  return null;
}
