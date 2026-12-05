//! 前端接缝测试的服务边界替身：把页面 ↔ 服务的 HTTP/WS 转发到一个真 serve，
//! 只把测试点名的读面方法在边界上换成哨兵值。它不是真内核证据——真内核读写在
//! web/e2e/*.spec.ts 里，不用这个替身；这里只证明页面读的是读面字段，不自己算。
import { createServer, request as httpRequest } from 'node:http';
import type { AddressInfo } from 'node:net';
import type { IncomingHttpHeaders, IncomingMessage, ServerResponse } from 'node:http';
import net from 'node:net';

export interface SeamProxy {
  baseUrl: string;
  close: () => Promise<void>;
}

export async function startSeamProxy(
  upstreamBaseUrl: string,
  patch: (method: string, json: Record<string, unknown>) => boolean,
): Promise<SeamProxy> {
  const upstream = new URL(upstreamBaseUrl);
  const host = upstream.hostname;
  const port = Number(upstream.port);
  const sockets = new Set<net.Socket>();

  const withHost = (headers: IncomingHttpHeaders): Record<string, string | string[]> => {
    const copy: Record<string, string | string[]> = {};
    for (const [name, value] of Object.entries(headers)) {
      if (value === undefined) continue;
      copy[name] = value;
    }
    copy.host = host + ':' + String(port);
    // serve 的 CSRF 校验拿 Origin 对 Host 比；浏览器看到的是代理端口，这里换成上游的。
    if (copy.origin) copy.origin = 'http://' + host + ':' + String(port);
    return copy;
  };

  const forward = (req: IncomingMessage, res: ServerResponse, body?: Buffer): void => {
    const proxyReq = httpRequest(
      {
        host,
        port,
        path: req.url ?? '/',
        method: req.method ?? 'GET',
        headers: withHost(req.headers),
      },
      (upstreamRes) => {
        res.writeHead(upstreamRes.statusCode ?? 502, upstreamRes.headers);
        upstreamRes.pipe(res);
      },
    );
    proxyReq.on('error', () => {
      if (!res.headersSent) res.writeHead(502);
      res.end();
    });
    if (body) proxyReq.end(body);
    else req.pipe(proxyReq);
  };

  const server = createServer((req, res) => {
    if (!(req.method === 'POST' && req.url === '/api')) {
      forward(req, res);
      return;
    }
    const chunks: Buffer[] = [];
    req.on('data', (chunk: Buffer) => chunks.push(chunk));
    req.on('end', () => {
      const raw = Buffer.concat(chunks);
      let method = '';
      try {
        const call = JSON.parse(raw.toString('utf8')) as { method?: unknown };
        if (typeof call.method === 'string') method = call.method;
      } catch {
        forward(req, res, raw);
        return;
      }
      const proxyReq = httpRequest(
        { host, port, path: '/api', method: 'POST', headers: withHost(req.headers) },
        (upstreamRes) => {
          const parts: Buffer[] = [];
          upstreamRes.on('data', (chunk: Buffer) => parts.push(chunk));
          upstreamRes.on('end', () => {
            const body = Buffer.concat(parts);
            if ((upstreamRes.statusCode ?? 0) !== 200) {
              res.writeHead(upstreamRes.statusCode ?? 502, upstreamRes.headers);
              res.end(body);
              return;
            }
            let json: Record<string, unknown>;
            try {
              json = JSON.parse(body.toString('utf8')) as Record<string, unknown>;
            } catch {
              res.writeHead(upstreamRes.statusCode ?? 502, upstreamRes.headers);
              res.end(body);
              return;
            }
            if (!method || !patch(method, json)) {
              res.writeHead(upstreamRes.statusCode ?? 502, upstreamRes.headers);
              res.end(body);
              return;
            }
            const out = Buffer.from(JSON.stringify(json), 'utf8');
            const headers: Record<string, string | string[]> = {
              'content-type': 'application/json',
              'content-length': String(out.length),
            };
            const cookies = upstreamRes.headers['set-cookie'];
            if (cookies) headers['set-cookie'] = cookies;
            res.writeHead(200, headers);
            res.end(out);
          });
        },
      );
      proxyReq.on('error', () => {
        if (!res.headersSent) res.writeHead(502);
        res.end();
      });
      proxyReq.end(raw);
    });
  });

  server.on('upgrade', (req, socket: net.Socket, head: Buffer) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    const target = net.connect(port, host, () => {
      const lines: string[] = [];
      for (let index = 0; index < req.rawHeaders.length; index += 2) {
        const name = req.rawHeaders[index]!;
        const value = name.toLowerCase() === 'origin'
          ? 'http://' + host + ':' + String(port)
          : req.rawHeaders[index + 1]!;
        lines.push(name + ': ' + value);
      }
      target.write(req.method + ' ' + req.url + ' HTTP/1.1' + String.fromCharCode(13, 10));
      target.write(lines.join(String.fromCharCode(13, 10)) + String.fromCharCode(13, 10, 13, 10));
      if (head.length > 0) target.write(head);
      socket.pipe(target);
      target.pipe(socket);
    });
    target.on('error', () => socket.destroy());
    socket.on('error', () => target.destroy());
  });

  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
  });

  await new Promise<void>((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address() as AddressInfo;
  return {
    baseUrl: 'http://127.0.0.1:' + String(address.port),
    close: async () => {
      for (const socket of sockets) socket.destroy();
      sockets.clear();
      // keep-alive 连接不销毁时 server.close 的回调永远不来；留一个 1 秒兜底。
      await Promise.race([
        new Promise<void>((resolve) => server.close(() => resolve())),
        new Promise<void>((resolve) => setTimeout(resolve, 1_000)),
      ]);
    },
  };
}
