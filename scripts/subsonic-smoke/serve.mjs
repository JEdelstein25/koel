// Serves a Subsonic web client's static build and proxies /rest/* to a koel backend on the same origin,
// because koel's Subsonic API sends no CORS headers. Every proxied request is logged as one JSON line
// (endpoint, auth method, status, content type, bytes) so the smoke check can assert what the client did.
//
// node serve.mjs --root <dir> --port <port> --backend <url> --log <file> [--fallback index.html] [--settings <file>]
import { createReadStream, appendFileSync, existsSync, statSync } from 'node:fs';
import { createServer, request as httpRequest } from 'node:http';
import { request as httpsRequest } from 'node:https';
import { extname, join, normalize } from 'node:path';

const args = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, arg, i, all) => (arg.startsWith('--') ? [...pairs, [arg.slice(2), all[i + 1]]] : pairs), []),
);
const root = args.root;
const backend = new URL(args.backend);
const fallback = args.fallback ?? 'index.html';

const types = {
  '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.mjs': 'text/javascript', '.css': 'text/css',
  '.json': 'application/json', '.webmanifest': 'application/manifest+json', '.svg': 'image/svg+xml', '.png': 'image/png',
  '.ico': 'image/x-icon', '.webp': 'image/webp', '.woff': 'font/woff', '.woff2': 'font/woff2', '.ttf': 'font/ttf',
  '.wasm': 'application/wasm', '.map': 'application/json', '.dat': 'application/octet-stream', '.gz': 'application/gzip',
};

const authMethod = (params) => {
  if (params.has('apiKey')) return params.has('u') ? 'apiKey+u' : 'apiKey';
  if (params.has('t')) return 'token';
  if (params.has('p')) return 'password';
  return 'none';
};

const proxy = (req, res, url) => {
  const chunks = [];
  req.on('data', (chunk) => chunks.push(chunk));
  req.on('end', () => {
    const body = Buffer.concat(chunks);
    const params = new URLSearchParams(url.search);
    if (/x-www-form-urlencoded/.test(req.headers['content-type'] ?? '')) {
      for (const [k, v] of new URLSearchParams(body.toString())) params.append(k, v);
    }
    const target = new URL(url.pathname + url.search, backend);
    const headers = { ...req.headers, host: target.host };
    delete headers.origin;
    delete headers.referer;
    const upstream = (target.protocol === 'https:' ? httpsRequest : httpRequest)(target, { method: req.method, headers }, (up) => {
      let bytes = 0;
      const text = /json|xml/.test(up.headers['content-type'] ?? '') ? [] : null;
      up.on('data', (chunk) => {
        bytes += chunk.length;
        if (text && bytes < 1_000_000) text.push(chunk);
      });
      up.on('end', () => {
        // Subsonic reports failures inside a 200 response, so record its own status and error code.
        const body = text ? Buffer.concat(text).toString() : '';
        const subsonic = body.match(/"status"\s*:\s*"(\w+)"|status="(\w+)"/);
        const error = body.match(/"error"\s*:\s*\{\s*"code"\s*:\s*(\d+)|<error code="(\d+)"/);
        appendFileSync(args.log, JSON.stringify({
          at: new Date().toISOString(),
          method: req.method,
          endpoint: url.pathname.replace(/^\/rest\//, '').replace(/\.view$/, ''),
          auth: authMethod(params),
          range: req.headers.range ?? null,
          status: up.statusCode,
          subsonic: subsonic ? (subsonic[1] ?? subsonic[2]) : null,
          error: error ? Number(error[1] ?? error[2]) : null,
          type: up.headers['content-type'] ?? null,
          bytes,
        }) + '\n');
      });
      res.writeHead(up.statusCode, up.headers);
      up.pipe(res);
    });
    upstream.on('error', (error) => {
      res.writeHead(502, { 'content-type': 'text/plain' });
      res.end(`proxy error: ${error.message}`);
    });
    upstream.end(body);
  });
};

const serveFile = (res, path) => {
  res.writeHead(200, { 'content-type': types[extname(path)] ?? 'application/octet-stream', 'cache-control': 'no-store' });
  createReadStream(path).pipe(res);
};

createServer((req, res) => {
  const url = new URL(req.url, 'http://localhost');
  if (url.pathname.startsWith('/rest/')) return proxy(req, res, url);
  if (args.settings && url.pathname === '/settings.js') return serveFile(res, args.settings);
  const path = join(root, normalize(decodeURIComponent(url.pathname)).replace(/^(\.\.[/\\])+/, ''));
  if (existsSync(path) && statSync(path).isFile()) return serveFile(res, path);
  if (existsSync(join(path, 'index.html'))) return serveFile(res, join(path, 'index.html'));
  serveFile(res, join(root, fallback));
}).listen(Number(args.port), '127.0.0.1');
