// VibeConsole for Pi. VibeConsole installs this file as ~/.pi/agent/extensions/vibeconsole-pi.ts
// (3 Agents → Pi) and Remove takes it away; an edited copy shows as out of date there and is
// backed up before an update. It changes none of Pi's settings.
//
// - Status: the session's events go to `vibeconsole agent-event pi`, one at a time and in
//   order. Only the event name, the session id and the folder are sent; prompts, replies and
//   tool input never leave this file. A run nobody watches (`pi -p`, JSON mode) sends nothing.
// - Numbers: `vibeconsole statusline` gets Claude Code's status line JSON (context window,
//   model, cost, session file) and its output, if any, shows under Pi's own bar.
import { spawn } from "node:child_process";
import type { ExtensionAPI, ExtensionContext } from "@earendil-works/pi-coding-agent";

const TIMEOUT_MS = 3000;

/** Runs `vibeconsole <args>` with `input` on stdin; its trimmed stdout, or "" on any failure. */
function vibeconsole(args: string[], input: string): Promise<string> {
	return new Promise(resolve => {
		const child = spawn("vibeconsole", args, { stdio: ["pipe", "pipe", "ignore"] });
		let out = "";
		const done = (text: string) => {
			clearTimeout(timer);
			resolve(text);
		};
		// Settled here too: a status line command left hanging keeps the pipe open past the kill.
		const timer = setTimeout(() => {
			child.kill();
			done("");
		}, TIMEOUT_MS);
		child.stdout.on("data", chunk => {
			out += chunk;
		});
		child.on("error", () => done(""));
		child.on("close", code => done(code === 0 ? out.trim() : ""));
		child.stdin.on("error", () => {});
		child.stdin.end(input);
	});
}

export default function vibeconsoleExtension(pi: ExtensionAPI) {
	// Two queues: the user's own status line command may be slow, and no state waits for it.
	let reports: Promise<unknown> = Promise.resolve();
	let lines: Promise<unknown> = Promise.resolve();
	// Dialogs open now: a tool finishing beside one doesn't mean nobody is asked any more.
	let asking = 0;
	// Oh My Pi reads the same folder when PI_CODING_AGENT_DIR is set; it has its own extension
	// and, unlike Pi, `ctx.agent`.
	const watched = (ctx: ExtensionContext) => ctx.hasUI && !("agent" in ctx);

	const report = (event: string, ctx: ExtensionContext) => {
		if (!watched(ctx)) return reports;
		const input = JSON.stringify({
			hook_event_name: event,
			session_id: ctx.sessionManager.getSessionId(),
			cwd: ctx.cwd,
		});
		reports = reports.then(() => vibeconsole(["agent-event", "pi"], input));
		return reports;
	};
	const numbers = (ctx: ExtensionContext) => {
		if (!watched(ctx)) return;
		// Read now: a `ctx` kept past its session throws.
		const usage = ctx.getContextUsage();
		let cost = 0;
		for (const entry of ctx.sessionManager.getEntries()) {
			if (entry.type === "message" && entry.message.role === "assistant") cost += entry.message.usage?.cost?.total ?? 0;
		}
		const input = JSON.stringify({
			session_id: ctx.sessionManager.getSessionId(),
			cwd: ctx.cwd,
			workspace: { current_dir: ctx.cwd },
			transcript_path: ctx.sessionManager.getSessionFile(),
			host_shows_context: true,
			model: { display_name: ctx.model?.name },
			cost: { total_cost_usd: cost },
			context_window: usage ? { used_percentage: usage.percent, context_window_size: usage.contextWindow } : {},
		});
		lines = lines
			.then(() => vibeconsole(["statusline"], input))
			.then(line => ctx.ui.setStatus("vibeconsole", line || undefined))
			.catch(() => {});
	};

	pi.on("session_start", (_event, ctx) => {
		void report("session_start", ctx); // names the session, so its numbers are the ones shown
		numbers(ctx);
	});
	pi.on("agent_start", (_event, ctx) => void report("agent_start", ctx));
	pi.on("tool_result", (_event, ctx) => {
		if (!asking) void report("tool_result", ctx);
	});
	// A dialog in the middle of a run waits for the user; one the user opened (a command's) doesn't.
	pi.on("ui_prompt_start", (_event, ctx) => {
		asking++;
		if (!ctx.isIdle()) void report("ui_prompt_start", ctx);
	});
	pi.on("ui_prompt_end", (_event, ctx) => {
		asking = Math.max(0, asking - 1);
		if (!asking && !ctx.isIdle()) void report("ui_prompt_end", ctx);
	});
	pi.on("turn_end", (_event, ctx) => numbers(ctx));
	pi.on("session_compact", (_event, ctx) => numbers(ctx));
	// Not agent_end: a retry, a compaction or a queued message can still follow that.
	pi.on("agent_settled", (_event, ctx) => void report("agent_settled", ctx));
	pi.on("session_shutdown", async (_event, ctx) => {
		await report("session_shutdown", ctx);
	});
}
