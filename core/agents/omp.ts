// VibeConsole for Oh My Pi. VibeConsole installs this file as
// ~/.omp/agent/extensions/vibeconsole.ts (Agents → Oh My Pi status hooks); an edited copy
// shows as out of date there and is backed up before an update.
//
// - Status lights: the main session's events go to `vibeconsole agent-event omp`, one at a
//   time and in order, as Claude Code's and Codex's hooks do. Only the event name, the
//   session id and the folder are sent; prompts and tool input never leave this file.
// - Status line: `vibeconsole statusline` gets Claude Code's status line JSON (folder,
//   context window, transcript) and its output shows under the status bar. It also writes
//   the context file of an agent VibeConsole started. It runs when the session starts,
//   after each turn, and when a file under the project's docs/ folder changes. It adds
//   `host_shows_context: true`: Oh My Pi's own bar already shows the context used.
import { spawn } from "node:child_process";
import { existsSync, type FSWatcher, watch } from "node:fs";
import { dirname, join } from "node:path";
import type { ExtensionAPI, ExtensionContext } from "@oh-my-pi/pi-coding-agent";

const STATUS_KEY = "vibeconsole";
const TIMEOUT_MS = 3000;
const DEBOUNCE_MS = 300;

/** Runs `vibeconsole <args>` with `input` on stdin; its trimmed stdout, or "" on any failure. */
function vibeconsole(args: string[], input: string): Promise<string> {
	const { promise, resolve } = Promise.withResolvers<string>();
	const child = spawn("vibeconsole", args, { stdio: ["pipe", "pipe", "ignore"] });
	let out = "";
	const timer = setTimeout(() => child.kill(), TIMEOUT_MS);
	child.stdout.on("data", chunk => {
		out += chunk;
	});
	child.on("error", () => {
		clearTimeout(timer);
		resolve("");
	});
	child.on("close", code => {
		clearTimeout(timer);
		resolve(code === 0 ? out.trim() : "");
	});
	child.stdin.on("error", () => {});
	child.stdin.end(input);
	return promise;
}

/** The project's docs/ folder: the nearest one from `cwd` up to the repository root. */
function docsFolder(cwd: string): string | undefined {
	for (let dir = cwd; ; dir = dirname(dir)) {
		if (existsSync(join(dir, "docs"))) return join(dir, "docs");
		if (existsSync(join(dir, ".git")) || dirname(dir) === dir) return undefined;
	}
}

export default function vibeconsoleExtension(pi: ExtensionAPI) {
	let reports: Promise<unknown> = Promise.resolve();
	const report = (event: string, ctx: ExtensionContext) => {
		if (ctx.agent?.kind !== "main") return reports;
		const input = JSON.stringify({
			hook_event_name: event,
			session_id: ctx.sessionManager.getSessionId(),
			cwd: ctx.cwd,
		});
		reports = reports.then(() => vibeconsole(["agent-event", "omp"], input));
		return reports;
	};

	let latest: ExtensionContext | undefined;
	let timer: NodeJS.Timeout | undefined;
	let watcher: FSWatcher | undefined;
	let running = false;
	let again = false;
	const refresh = async () => {
		if (running) {
			again = true;
			return;
		}
		running = true;
		try {
			do {
				again = false;
				const ctx = latest;
				if (!ctx) return;
				const usage = ctx.getContextUsage();
				const input = JSON.stringify({
					session_id: ctx.sessionManager.getSessionId(),
					cwd: ctx.cwd,
					workspace: { current_dir: ctx.cwd },
					transcript_path: ctx.sessionManager.getSessionFile(),
					host_shows_context: true,
					context_window: usage
						? { used_percentage: usage.percent, context_window_size: usage.contextWindow }
						: {},
				});
				const line = await vibeconsole(["statusline"], input);
				ctx.ui.setStatus(STATUS_KEY, line || undefined);
			} while (again);
		} finally {
			running = false;
		}
	};
	const schedule = (ctx: ExtensionContext) => {
		if (ctx.agent?.kind !== "main" || !ctx.hasUI) return;
		latest = ctx;
		clearTimeout(timer);
		timer = setTimeout(() => void refresh(), DEBOUNCE_MS);
	};

	pi.on("session_start", (_event, ctx) => {
		schedule(ctx);
		if (ctx.agent?.kind !== "main" || !ctx.hasUI || watcher) return;
		const docs = docsFolder(ctx.cwd);
		if (!docs) return;
		try {
			watcher = watch(docs, { recursive: true }, () => {
				if (latest) schedule(latest);
			});
			watcher.on("error", () => {
				watcher?.close();
				watcher = undefined;
			});
		} catch {
			watcher = undefined;
		}
	});
	pi.on("agent_start", (_event, ctx) => {
		void report("agent_start", ctx);
	});
	pi.on("tool_call", (event, ctx) => {
		if (event.toolName === "ask") void report("tool_call", ctx);
	});
	pi.on("tool_approval_requested", (_event, ctx) => {
		void report("tool_approval_requested", ctx);
	});
	pi.on("tool_result", (_event, ctx) => {
		void report("tool_result", ctx);
	});
	pi.on("turn_end", (_event, ctx) => schedule(ctx));
	pi.on("agent_end", (_event, ctx) => {
		void report("agent_end", ctx);
		schedule(ctx);
	});
	pi.on("session_shutdown", async (_event, ctx) => {
		if (ctx.agent?.kind === "main") {
			clearTimeout(timer);
			watcher?.close();
			watcher = undefined;
			latest = undefined;
		}
		await report("session_shutdown", ctx);
	});
}
