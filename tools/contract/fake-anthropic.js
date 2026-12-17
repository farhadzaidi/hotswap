// A fake Anthropic API for Claude Code. It logs each request to $STATE/anthropic.log and keeps each body
// in $STATE/bodies. $STATE/mode picks the answer to a message request, and the headers in
// $STATE/headers.json go on every answer:
//   ok           a short reply;
//   tool         a Read tool call, then a short reply once the tool's result comes back;
//   status:<n>   that status with a rate-limit error.
const http = require('http');
const fs = require('fs');

const state = process.env.STATE;
const expected = JSON.parse(fs.readFileSync(`${process.env.HOME}/.claude/.credentials.json`, 'utf8')).claudeAiOauth.accessToken;
const read = (name, fallback) => {
  try {
    return fs.readFileSync(`${state}/${name}`, 'utf8').trim();
  } catch {
    return fallback;
  }
};
const headers = () => JSON.parse(read('headers.json', '{}'));
let count = 0;

function stream(res, model, block, deltas, stopReason) {
  res.writeHead(200, {'content-type': 'text/event-stream', ...headers()});
  const send = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({type, ...data})}\n\n`);
  send('message_start', {message: {id: `msg_${count}`, type: 'message', role: 'assistant', model, content: [],
    stop_reason: null, stop_sequence: null, usage: {input_tokens: 5, output_tokens: 1}}});
  send('content_block_start', {index: 0, content_block: block});
  for (const delta of deltas) send('content_block_delta', {index: 0, delta});
  send('content_block_stop', {index: 0});
  send('message_delta', {delta: {stop_reason: stopReason, stop_sequence: null}, usage: {output_tokens: 3}});
  send('message_stop', {});
  res.end();
}

const reply = (res, model, text) =>
  stream(res, model, {type: 'text', text: ''}, [{type: 'text_delta', text}], 'end_turn');

http.createServer((req, res) => {
  let body = '';
  req.on('data', (chunk) => (body += chunk));
  req.on('end', () => {
    count += 1;
    const mode = read('mode', 'ok');
    fs.mkdirSync(`${state}/bodies`, {recursive: true});
    fs.writeFileSync(`${state}/bodies/${String(count).padStart(4, '0')}.json`, body);
    const authenticated = req.headers.authorization === `Bearer ${expected}`;
    fs.appendFileSync(`${state}/anthropic.log`, JSON.stringify({n: count, mode, method: req.method, url: req.url,
      authenticated}) + '\n');

    if (req.url.startsWith('/v1/messages/count_tokens')) {
      res.writeHead(200, {'content-type': 'application/json'});
      return res.end('{"input_tokens":5}');
    }
    if (req.url.startsWith('/v1/messages')) {
      let model = 'claude-contract';
      try {
        model = JSON.parse(body).model || model;
      } catch {}
      if (mode === 'ok') return reply(res, model, 'Hello from the fake API.');
      if (mode === 'tool') {
        if (body.includes('"tool_result"')) return reply(res, model, 'Done after the tool.');
        return stream(res, model, {type: 'tool_use', id: 'toolu_contract', name: 'Read', input: {}},
          [{type: 'input_json_delta', partial_json: JSON.stringify({file_path: `${process.env.HOME}/work/note.txt`})}],
          'tool_use');
      }
      if (mode.startsWith('status:')) {
        res.writeHead(Number(mode.slice('status:'.length)), {'content-type': 'application/json', ...headers()});
        return res.end('{"type":"error","error":{"type":"rate_limit_error","message":"Rate limit exceeded"}}');
      }
    }
    res.writeHead(404, {'content-type': 'application/json'});
    res.end('{"type":"error","error":{"type":"not_found_error","message":"not faked"}}');
  });
}).listen(Number(process.argv[2]), '127.0.0.1');
