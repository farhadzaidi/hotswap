// One session through the Claude Agent SDK, as a program built on it runs one: query() with the working
// folder and the SDK's defaults for everything else, so it loads the user's settings and their hooks. It
// writes each message the SDK yields to $STATE/sdk.out, one JSON line each, and exits 1 when the session
// threw.
//
// A string prompt closes input and can miss delayed hook feedback. With --stream, the prompt comes as
// streaming input that stays open for a few seconds after it, as a program that keeps a session going does.
//
// usage: node sdk-session.mjs <prompt> [--stream]
import fs from 'node:fs';
import path from 'node:path';

const {query} = await import(path.join(process.env.SDK_HOME, 'node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs'));
const [text, mode] = process.argv.slice(2);
const OPEN_SECONDS = 10;

async function* streaming() {
  yield {type: 'user', message: {role: 'user', content: text}, parent_tool_use_id: null, session_id: ''};
  await new Promise((resolve) => setTimeout(resolve, OPEN_SECONDS * 1000));
}

const out = fs.openSync(path.join(process.env.STATE, 'sdk.out'), 'w');
const prompt = mode === '--stream' ? streaming() : text;
try {
  for await (const message of query({prompt, options: {cwd: path.join(process.env.HOME, 'work')}})) {
    fs.writeSync(out, JSON.stringify(message) + '\n');
  }
} catch (error) {
  fs.writeSync(out, JSON.stringify({thrown: String(error)}) + '\n');
  process.exit(1);
}
