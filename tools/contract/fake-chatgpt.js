// A fake ChatGPT backend for Codex. It logs each request to $STATE/chatgpt.log. $STATE/codex-mode picks
// the answer to a turn: "ok" streams a short reply, "limit" refuses it at the usage limit, as ChatGPT
// does, and "credits" refuses it because the workspace is out of credits. Everything else Codex asks for at
// start-up gets a 404, which it tolerates.
const http = require('http');
const fs = require('fs');

const state = process.env.STATE;
const expected = JSON.parse(fs.readFileSync(`${process.env.CODEX_HOME}/auth.json`, 'utf8')).tokens.access_token;
// The limit each refusing mode names in x-codex-rate-limit-reached-type.
const reached = {limit: 'rate_limit_reached', credits: 'workspace_member_credits_depleted'};
const mode = () => {
  try {
    return fs.readFileSync(`${state}/codex-mode`, 'utf8').trim();
  } catch {
    return 'ok';
  }
};

http.createServer((req, res) => {
  let body = '';
  req.on('data', (chunk) => (body += chunk));
  req.on('end', () => {
    const current = mode();
    const authenticated = req.headers.authorization === `Bearer ${expected}`;
    fs.appendFileSync(`${state}/chatgpt.log`, JSON.stringify({mode: current, method: req.method, url: req.url, authenticated}) + '\n');
    const reset = Math.floor(Date.now() / 1000) + 3600;
    const limits = {
      'x-codex-primary-used-percent': reached[current] ? '100' : '10',
      'x-codex-primary-window-minutes': '300',
      'x-codex-primary-reset-at': String(reset),
      'x-codex-secondary-used-percent': '20',
      'x-codex-secondary-window-minutes': '10080',
      'x-codex-secondary-reset-at': String(reset + 86400),
    };
    if (req.url.endsWith('/codex/responses')) {
      if (reached[current]) {
        res.writeHead(429, {'content-type': 'application/json', 'x-codex-rate-limit-reached-type': reached[current], ...limits});
        return res.end(JSON.stringify({error: {type: 'usage_limit_reached', message: 'The usage limit has been reached',
          plan_type: 'plus', resets_at: reset, resets_in_seconds: 3600}}));
      }
      res.writeHead(200, {'content-type': 'text/event-stream', ...limits});
      const send = (type, data) => res.write(`event: ${type}\ndata: ${JSON.stringify({type, ...data})}\n\n`);
      send('response.created', {response: {id: 'resp_contract'}});
      send('response.output_item.done', {item: {type: 'message', role: 'assistant', id: 'msg_contract',
        content: [{type: 'output_text', text: 'Hello from the fake ChatGPT.'}]}});
      send('response.completed', {response: {id: 'resp_contract', usage: {input_tokens: 5, input_tokens_details: null,
        output_tokens: 3, output_tokens_details: null, total_tokens: 8}}});
      return res.end();
    }
    res.writeHead(404, {'content-type': 'application/json'});
    res.end('{"detail":"not faked"}');
  });
}).listen(Number(process.argv[2]), '127.0.0.1');
