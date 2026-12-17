// A client of the hotswap daemon's API in plain JavaScript: Node.js 20 or later, and Node's own modules
// only. docs/api.md is the reference, and api/schema.json describes every message.
//
// As a module:
//
//   import { createClient } from "./hotswap.mjs";
//
//   const hotswap = createClient({ hotswap: "/path/to/hotswap", client: { name: "example-app", version: "1.2.0" } });
//   const accounts = await hotswap.listAccounts({ refresh: true });
//   const unsubscribe = hotswap.subscribe({ onSnapshot: show, onEvent: update });
//   const verdict = await hotswap.request("session.turn_ended", { app: "claude-code", session, outcome });
//
// From a terminal, against the daemon that the given hotswap binary uses:
//
//   node hotswap.mjs <hotswap> list [--refresh]
//   node hotswap.mjs <hotswap> subscribe [<app>...]
//   node hotswap.mjs <hotswap> request <kind> [<fields as JSON>]

import { execFile } from "node:child_process";
import { once } from "node:events";
import { realpathSync } from "node:fs";
import net from "node:net";
import process from "node:process";
import { setTimeout as sleep } from "node:timers/promises";
import { pathToFileURL } from "node:url";
import { promisify } from "node:util";

/** The API version this client speaks. */
export const API_VERSION = 1;

/** Either side closes the connection on a longer message. */
const MAX_MESSAGE_BYTES = 8 * 1024 * 1024;

/** A subscription that ended waits this long before it subscribes again, doubling up to the longest. */
const RETRY_FIRST_MS = 500;
const RETRY_LONGEST_MS = 30_000;

/**
 * The optional request fields added after their request kind, as `<request kind>.<field>`. A daemon that
 * doesn't list one among its capabilities ignores the field, and would carry out another request.
 */
const ADDED_FIELDS = ["accounts.reset.kind"];

const run = promisify(execFile);

/**
 * A request the daemon refused, or one this client knows it would refuse. React to `code`, and show
 * `message`: it is what hotswap's own CLI prints. Codes are open, so show the message for one you don't
 * know.
 */
export class ApiError extends Error {
  /** @param {{ code: string, message: string, details?: object | null }} error */
  constructor({ code, message, details = null }) {
    super(message);
    this.name = "ApiError";
    /** @type {string} */
    this.code = code;
    /** @type {object | null} The facts behind the codes that have them; its `type` is the code. */
    this.details = details;
  }
}

/**
 * Where the daemon listens, as `net.connect` takes it: a Unix socket's path or a named pipe's name. The
 * daemon is started first when none answers.
 *
 * Ask before every connection: the daemon may have restarted, and on Windows only hotswap can check that
 * the pipe belongs to this user, so a pipe it couldn't check is never used.
 *
 * @param {string} hotswap The hotswap binary, as a path or a name on `PATH`. It runs with this process's
 *   environment, so a `HOTSWAP_HOME` set here reaches it.
 * @param {{ signal?: AbortSignal }} [options]
 * @returns {Promise<string>}
 */
export async function findEndpoint(hotswap, { signal } = {}) {
  let stdout;
  try {
    ({ stdout } = await run(hotswap, ["api", "endpoint", "--start"], { signal }));
  } catch (error) {
    signal?.throwIfAborted();
    // hotswap says what went wrong on standard error, as `hotswap: <message>`.
    throw new Error(error.stderr?.trim() || error.message, { cause: error });
  }
  const { endpoint, owner_checked } = JSON.parse(stdout);
  if (!owner_checked) {
    throw new Error("hotswap couldn't confirm that the daemon's endpoint is yours");
  }
  switch (endpoint.type) {
    case "unix":
      return endpoint.path;
    case "pipe":
      return endpoint.name;
    default:
      throw new Error(`hotswap named an endpoint of a kind this client doesn't know: ${endpoint.type}`);
  }
}

/**
 * The `environment` a request carries: the names, never the values, of the variables set where this
 * program runs the apps. Claude Code bypasses hotswap's saved login when some of them are set, and the
 * daemon can't see this environment itself.
 *
 * @param {Record<string, string | undefined>} [env]
 * @returns {{ set_variables: string[] }}
 */
export function environment(env = process.env) {
  return { set_variables: Object.keys(env).filter((name) => env[name]) };
}

/**
 * A client of the daemon that `hotswap` reaches. Each request opens its own connection, as the API has
 * one request per connection.
 *
 * @param {object} options
 * @param {string} options.hotswap The hotswap binary, as for `findEndpoint`.
 * @param {{ name: string, version: string }} [options.client] Who this is; it goes only into hotswap's log.
 */
export function createClient({ hotswap, client = { name: "hotswap.mjs", version: "1.0.0" } }) {
  /**
   * Sends one request and resolves with its result, such as `{ type: "accounts", accounts }`. Progress
   * goes to `onProgress`. Rejects with an `ApiError` when the daemon refuses. Aborting `signal` closes
   * the connection, which cancels whatever the daemon still holds for the request.
   *
   * @param {string} kind The request kind, such as `accounts.use`.
   * @param {object} [fields] The request's other fields.
   * @param {{ onProgress?: (progress: object) => void, signal?: AbortSignal }} [options]
   * @returns {Promise<object>}
   */
  async function request(kind, fields = {}, { onProgress, signal } = {}) {
    const connection = await connect(hotswap, client, { ...fields, type: kind }, signal);
    try {
      for await (const message of connection.messages) {
        if (message.type === "progress") onProgress?.(message.progress);
        else if (message.type === "result") return message.result;
        else if (message.type === "error") throw new ApiError(message.error);
        // A message of another kind comes from a newer daemon; a tolerant reader skips it.
      }
      throw new Error("the daemon closed the connection without answering");
    } catch (error) {
      signal?.throwIfAborted();
      throw error;
    } finally {
      connection.close();
    }
  }

  /**
   * The accounts snapshot: each app, its saved accounts, and their usage. Refresh only when a person
   * asks, such as when they open an accounts panel: the services rate-limit each login. Subscribe for
   * live updates instead of polling.
   *
   * @param {{ apps?: string[] | null, refresh?: boolean, signal?: AbortSignal }} [options]
   * @returns {Promise<object>}
   */
  async function listAccounts({ apps = null, refresh = false, signal } = {}) {
    const result = await request("accounts.list", { apps, refresh, environment: environment() }, { signal });
    return result.accounts;
  }

  /**
   * Follows the daemon's events until the returned function is called.
   *
   * `onSnapshot` gets the `subscribed` result: the run ID, the settings, and the accounts snapshot. Keep
   * it, and replace an app's entry with each `app_changed` and the settings with each
   * `settings_changed`. `onEvent` gets each event, with its `seq` and `at`.
   *
   * Whenever the connection ends, because the daemon stopped or restarted or this client fell behind,
   * events in between are lost, so it subscribes again, after a pause that grows while it keeps failing,
   * and `onSnapshot` gets a fresh snapshot to start from. A new `run_id` means the daemon restarted.
   * `onError` hears why an attempt failed.
   *
   * @param {object} [options]
   * @param {string[] | null} [options.apps] Only these apps' entries and events; `null` for every app.
   * @param {(subscribed: object) => void} [options.onSnapshot]
   * @param {(event: object, envelope: { seq: number, at: string }) => void} [options.onEvent]
   * @param {(error: Error) => void} [options.onError]
   * @returns {() => Promise<void>} Stops following; resolves once the connection is closed.
   */
  function subscribe({ apps = null, onSnapshot = () => {}, onEvent = () => {}, onError = () => {} } = {}) {
    const stop = new AbortController();
    const { signal } = stop;
    const following = (async () => {
      let pause = RETRY_FIRST_MS;
      while (!signal.aborted) {
        try {
          const subscription = { type: "events.subscribe", apps, environment: environment() };
          const connection = await connect(hotswap, client, subscription, signal);
          try {
            for await (const message of connection.messages) {
              if (message.type === "result" && message.result.type === "subscribed") {
                pause = RETRY_FIRST_MS;
                onSnapshot(message.result);
              } else if (message.type === "event") {
                onEvent(message.event, { seq: message.seq, at: message.at });
              } else if (message.type === "error") {
                throw new ApiError(message.error);
              }
            }
          } finally {
            connection.close();
          }
        } catch (error) {
          if (!signal.aborted) onError(error);
        }
        // An abort ends the pause early, and the loop with it.
        await sleep(pause, undefined, { signal }).catch(() => {});
        pause = Math.min(pause * 2, RETRY_LONGEST_MS);
      }
    })();
    return () => {
      stop.abort();
      return following;
    };
  }

  /**
   * Holds a session this host runs, so the daemon leaves it to the host, until the returned function is
   * called: call it when the session starts, and the returned function when it ends. `request` can't hold,
   * since it closes the connection once the result arrives, and closing ends the hold.
   *
   * Holds aren't kept across a daemon restart, so whenever the connection ends it holds again, after a
   * pause that grows while it keeps failing. `onHeld` gets each `session_held` result; `onError` hears why
   * an attempt failed.
   *
   * @param {object} options
   * @param {string} options.app `claude-code` or `codex`.
   * @param {string} options.session The session's ID; a Codex session's is its thread's.
   * @param {(held: object) => void} [options.onHeld]
   * @param {(error: Error) => void} [options.onError]
   * @returns {() => Promise<void>} Ends the hold; resolves once the connection is closed.
   */
  function hold({ app, session, onHeld = () => {}, onError = () => {} }) {
    const stop = new AbortController();
    const { signal } = stop;
    const holding = (async () => {
      let pause = RETRY_FIRST_MS;
      while (!signal.aborted) {
        try {
          const connection = await connect(hotswap, client, { type: "session.hold", app, session: { id: session } }, signal);
          try {
            // The daemon sends nothing after the result, so this waits until the connection ends.
            for await (const message of connection.messages) {
              if (message.type === "result") {
                pause = RETRY_FIRST_MS;
                onHeld(message.result);
              } else if (message.type === "error") {
                throw new ApiError(message.error);
              }
            }
          } finally {
            connection.close();
          }
        } catch (error) {
          if (!signal.aborted) onError(error);
        }
        // An abort ends the pause early, and the loop with it.
        await sleep(pause, undefined, { signal }).catch(() => {});
        pause = Math.min(pause * 2, RETRY_LONGEST_MS);
      }
    })();
    return () => {
      stop.abort();
      return holding;
    };
  }

  // Keep one claim (crypto.randomUUID()) per accepted private turn. Use the
  // same fields for track, limit, retry, confirm and cancel. Only a continue
  // reply authorizes sending, and confirm follows acceptance by the server.
  function recovery({ session, turnId, claim, action, environment }, options) {
    return request("session.recovery", { app: "codex", session, turn_id: turnId, claim, action, environment }, options);
  }

  return { request, listAccounts, subscribe, hold, recovery };
}

/**
 * Opens a connection and makes one request. The client's hello goes first; the request follows once the
 * daemon's hello says it speaks this API version and handles the request's kind and each added field it
 * sets.
 *
 * @returns {Promise<{ messages: AsyncGenerator<object>, close: () => void }>} The daemon's messages after
 *   its hello, and how to close the connection.
 */
async function connect(hotswap, client, request, signal) {
  const socket = net.connect(await findEndpoint(hotswap, { signal }));
  const destroy = () => socket.destroy();
  signal?.addEventListener("abort", destroy, { once: true });
  const close = () => {
    signal?.removeEventListener("abort", destroy);
    socket.destroy();
  };
  try {
    await once(socket, "connect", { signal });
    socket.write(frame({ type: "hello", api_version: API_VERSION, client }));
    const messages = readMessages(socket);
    const { value: hello } = await messages.next();
    checkHello(hello, needs(request));
    socket.write(frame(request));
    return { messages, close };
  } catch (error) {
    close();
    signal?.throwIfAborted();
    throw error;
  }
}

/** The capabilities a daemon needs to carry out `request` as sent: its kind, and each added field it sets. */
function needs(request) {
  const fields = Object.keys(request)
    .filter((field) => request[field] != null)
    .map((field) => `${request.type}.${field}`)
    .filter((field) => ADDED_FIELDS.includes(field));
  return [request.type, ...fields];
}

/** Refuses a daemon this client can't talk to, with the error the daemon itself would answer. */
function checkHello(hello, needs) {
  if (hello?.type !== "hello") {
    throw new Error("the daemon closed the connection before its hello");
  }
  if (hello.api_version !== API_VERSION) {
    throw new ApiError({
      code: "unsupported_version",
      message: `hotswap's daemon speaks API version ${hello.api_version}, and this client version ${API_VERSION}`,
      details: { type: "unsupported_version", api_version: hello.api_version },
    });
  }
  const missing = needs.find((need) => !hello.capabilities.includes(need));
  if (missing) {
    throw new ApiError({ code: "unknown_request", message: `this hotswap daemon doesn't handle ${missing}; update hotswap` });
  }
}

/** A message as it goes on the wire: its length in bytes as 4 bytes, little-endian, then its UTF-8 JSON. */
function frame(message) {
  const body = Buffer.from(JSON.stringify(message), "utf8");
  const length = Buffer.alloc(4);
  length.writeUInt32LE(body.length);
  return Buffer.concat([length, body]);
}

/**
 * Each message the daemon sends, until the connection closes.
 *
 * @param {net.Socket} socket
 * @returns {AsyncGenerator<object>}
 */
async function* readMessages(socket) {
  let pending = Buffer.alloc(0);
  for await (const chunk of socket) {
    pending = Buffer.concat([pending, chunk]);
    while (pending.length >= 4) {
      const length = pending.readUInt32LE(0);
      if (length > MAX_MESSAGE_BYTES) throw new Error("the daemon sent a message over 8 MB");
      if (pending.length < 4 + length) break;
      const message = JSON.parse(pending.toString("utf8", 4, 4 + length));
      if (typeof message !== "object" || message === null || Array.isArray(message)) {
        throw new Error("the daemon sent a message that isn't a JSON object");
      }
      pending = pending.subarray(4 + length);
      yield message;
    }
  }
}

const USAGE = `usage: node hotswap.mjs <hotswap> <command>

  list [--refresh]                  the accounts snapshot, as one line of JSON
  subscribe [<app>...]              the snapshot, then each event, one line of JSON each, until stopped
  hold <app> <session>              holds the session until stopped; each hold's result as a line of JSON
  request <kind> [<fields>]         any request, with its other fields as a JSON object; progress goes
                                    to standard error`;

/** The terminal entry: prints what the daemon answers, and returns the exit code. */
async function main([hotswap, command, ...rest]) {
  if (!hotswap) {
    console.error(USAGE);
    return 2;
  }
  const print = (value) => console.log(JSON.stringify(value));
  const client = createClient({ hotswap });
  switch (command) {
    case "list":
      print(await client.listAccounts({ refresh: rest.includes("--refresh") }));
      return 0;
    case "subscribe": {
      const unsubscribe = client.subscribe({
        apps: rest.length > 0 ? rest : null,
        onSnapshot: print,
        onEvent: print,
        onError: (error) => console.error(`hotswap.mjs: ${describe(error)}; subscribing again`),
      });
      await new Promise((resolve) => {
        process.once("SIGINT", resolve);
        process.once("SIGTERM", resolve);
      });
      await unsubscribe();
      return 0;
    }
    case "hold": {
      const [app, session] = rest;
      if (!app || !session) break;
      const release = client.hold({
        app,
        session,
        onHeld: print,
        onError: (error) => console.error(`hotswap.mjs: ${describe(error)}; holding again`),
      });
      await new Promise((resolve) => {
        process.once("SIGINT", resolve);
        process.once("SIGTERM", resolve);
      });
      await release();
      return 0;
    }
    case "request": {
      const [kind, fields = "{}"] = rest;
      if (!kind) break;
      const onProgress = (progress) => console.error(`progress: ${JSON.stringify(progress)}`);
      print(await client.request(kind, JSON.parse(fields), { onProgress }));
      return 0;
    }
  }
  console.error(USAGE);
  return 2;
}

function describe(error) {
  return error instanceof ApiError ? `${error.code}: ${error.message}` : error.message;
}

// Run as a program, not imported as a module.
if (process.argv[1] && import.meta.url === pathToFileURL(realpathSync(process.argv[1])).href) {
  main(process.argv.slice(2)).then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      console.error(`hotswap.mjs: ${describe(error)}`);
      process.exitCode = 1;
    },
  );
}
