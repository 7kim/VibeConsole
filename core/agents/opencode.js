// VibeConsole for OpenCode 2. VibeConsole installs this file as
// ~/.config/opencode/plugins/vibeconsole/tui.js (3 Agents → OpenCode) and Remove takes it away;
// an edited copy shows as out of date there and is backed up before an update. It changes none
// of OpenCode's settings.
//
// It is a terminal (`tui`) plugin: OpenCode's server plugins run in one background service for
// every window, where nothing says which agent a session belongs to. The service's events
// reach every window too, so this reports only the session its own window shows.
//
// - Status: event names go to `vibeconsole agent-event opencode`, one at a time and in order,
//   with the session id and the folder. Prompts, replies and tool input never leave this file.
// - Numbers: `vibeconsole statusline` gets the context window, tokens, cost and model name.
import { spawn, spawnSync } from "node:child_process";

const TIMEOUT_MS = 3000;
const ENDED = ["session.execution.succeeded", "session.execution.failed", "session.execution.interrupted"];

export default {
	id: "vibeconsole",
	setup(context) {
		const session = context.data.session;
		let calls = Promise.resolve();
		let running;
		let closed = false;
		/** Runs `vibeconsole <args>` with `input` on stdin; settles when it ends, however it ends. */
		const vibeconsole = (args, input) =>
			new Promise(resolve => {
				if (closed) return resolve();
				running = spawn("vibeconsole", args, { stdio: ["pipe", "ignore", "ignore"], timeout: TIMEOUT_MS });
				running.on("error", resolve);
				running.on("close", resolve);
				running.stdin.on("error", () => {});
				running.stdin.end(input);
			});
		let shown;
		// Requests waiting for the user in the shown session or a subagent's of it: id → event.
		const open = new Map();

		const folder = () => session.get(shown)?.location?.directory ?? context.data.location.default().directory;
		const event = name => JSON.stringify({ hook_event_name: name, session_id: shown, cwd: folder() });
		const report = name => {
			const input = event(name);
			calls = calls.then(() => vibeconsole(["agent-event", "opencode"], input));
		};
		const numbers = () => {
			const info = session.get(shown);
			const last = session.message.list(shown).findLast(m => m.type === "assistant" && m.tokens);
			const ref = last?.model ?? info?.model;
			const model = context.data.location.model
				.list(info?.location)
				?.find(m => m.id === ref?.id && m.providerID === ref?.providerID);
			const count = t => t.input + t.output + t.reasoning + t.cache.read + t.cache.write;
			const size = model?.limit.context;
			const input = JSON.stringify({
				session_id: shown,
				cwd: folder(),
				show_nothing: true,
				model: { display_name: model?.name ?? ref?.id },
				cost: { total_cost_usd: info?.cost },
				// Cache reads are the same tokens read again.
				total_tokens: info && count(info.tokens) - info.tokens.cache.read,
				context_window: {
					used_percentage: size && last ? (count(last.tokens) / size) * 100 : undefined,
					context_window_size: size,
				},
			});
			calls = calls.then(() => vibeconsole(["statusline"], input));
		};

		/** Follows the window to another session: the old one ends here, the new one says how it is. */
		const follow = () => {
			const route = context.ui.router.current();
			if (route.type !== "session") return; // home: the last one may still work
			const now = session.root(route.sessionID);
			if (now === shown) return;
			if (shown) report("tui.closed");
			shown = now;
			open.clear();
			for (const id of session.family(now)) {
				for (const request of session.permission.list(id) ?? []) open.set(request.id, "permission.asked");
				for (const form of session.form.list(id) ?? []) open.set(form.id, "form.created");
			}
			if (open.size) report([...open.values()].at(-1));
			else report(session.status(now) === "running" ? "session.execution.started" : "session.shown");
			numbers();
		};
		/** Nothing here may reach OpenCode as an error. */
		const safely = run => {
			try {
				run();
			} catch {}
		};

		const stop = context.data.listen(({ details }) =>
			safely(() => {
				follow();
				const { type, data } = details;
				if (!shown) return;
				// A subagent left in the background can go on after the session itself is done.
				const working = session.status(shown) === "running";
				const id = data?.sessionID ?? data?.form?.sessionID;
				if (!id || session.root(id) !== shown) return;
				if (type === "permission.asked" || type === "form.created") {
					open.set(data.id ?? data.form.id, type);
					report(type);
				} else if (["permission.replied", "form.replied", "form.cancelled"].includes(type)) {
					open.delete(data.requestID ?? data.id);
					if (open.size) report([...open.values()].at(-1));
					else report(working ? type : "session.execution.succeeded");
				} else if (type === "session.tool.success" || type === "session.tool.failed") {
					if (working && !open.size) report(type);
				} else if (id !== shown) {
					return; // a subagent starting or finishing isn't the session's own
				} else if (type === "session.execution.started") {
					report(type);
				} else if (ENDED.includes(type)) {
					open.clear();
					report(type);
					numbers();
				} else if (type === "session.step.ended") {
					numbers();
				}
			}),
		);
		// Changing the session shown sends no event. ponytail: one comparison a second.
		const timer = setInterval(() => safely(follow), 1000);
		timer.unref?.();
		return () => {
			stop();
			clearInterval(timer);
			// OpenCode is closing: nothing started now would get to finish, and a report still under
			// way must not write after this one.
			closed = true;
			running?.kill("SIGKILL");
			if (shown) safely(() => spawnSync("vibeconsole", ["agent-event", "opencode"], { input: event("tui.closed"), timeout: TIMEOUT_MS }));
		};
	},
};
