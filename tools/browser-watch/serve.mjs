import http from 'node:http'
import https from 'node:https'
import { readFileSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { X509Certificate } from 'node:crypto'
import qrcode from 'qrcode-generator'
import { Room, requireThat, localIPv4 } from './session.mjs'

const file = (path) => readFileSync(new URL(path, import.meta.url))
function qrImage(url) {
  const qr = qrcode(0, 'M')
  qr.addData(url)
  qr.make()
  return qr.createDataURL(6, 24)
}

export async function start({ bind, origin, cert, key, hostPort = 0 } = {}) {
  requireThat(Number.isInteger(hostPort) && (hostPort === 0 || (hostPort >= 1024 && hostPort <= 65535)))
  const lan = [bind, origin, cert, key].some((option) => option !== undefined)
  const addr = lan ? new URL(origin) : null
  if (lan) {
    requireThat(
      (localIPv4(bind) || bind === '127.0.0.1') &&
        addr.protocol === 'https:' &&
        addr.origin === origin &&
        (addr.hostname === bind || /^[a-z0-9.-]+\.[a-z]+$/.test(addr.hostname)) &&
        cert &&
        key,
    )
    const leaf = new X509Certificate(cert)
    requireThat(
      Date.parse(leaf.validFrom) <= Date.now() &&
        Date.parse(leaf.validTo) > Date.now() &&
        (addr.hostname === bind ? leaf.checkIP(bind) : leaf.checkHost(addr.hostname)),
    )
  }
  const room = new Room()
  const assets = new Map([
    ['/', ['text/html', file('public/index.html')]],
    ['/watch.js', ['text/javascript', file('public/watch.js')]],
    ['/watch.css', ['text/css', file('public/watch.css')]],
    ['/oyna.svg', ['image/svg+xml', file('../../assets/brand/oyna/oyna-horizontal-ivory.svg')]],
  ])
  let guestOrigin, hostOrigin
  function handler(host) {
    const rates = new Map()
    let start = performance.now()
    return async (req, res) => {
      const expected = host ? hostOrigin : guestOrigin
      const ip = req.socket.remoteAddress
      res.setHeaders(
        new Headers({
          'Cache-Control': 'no-store',
          'X-Content-Type-Options': 'nosniff',
          'Referrer-Policy': 'no-referrer',
          'Cross-Origin-Opener-Policy': 'same-origin',
          'Cross-Origin-Resource-Policy': 'same-origin',
          'Content-Security-Policy':
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; media-src 'self' blob:; frame-ancestors 'none'; form-action 'none'; base-uri 'none'",
          'Permissions-Policy':
            'camera=(), microphone=(), geolocation=(), display-capture=' + (host ? '(self)' : '()'),
        }),
      )
      try {
        requireThat(
          expected &&
            (ip === '127.0.0.1' || (!host && lan && localIPv4(ip))) &&
            req.headers.host === new URL(expected).host,
        )
        const now = performance.now()
        if (now - start >= 10000) {
          start = now
          rates.clear()
        }
        requireThat(rates.size < 256 || rates.has(ip))
        const count = 1 + (rates.get(ip) || 0)
        rates.set(ip, count)
        requireThat(count <= 80)
        if (req.method === 'GET' && assets.has(req.url)) {
          const [type, data] = assets.get(req.url)
          res.setHeader('Content-Type', type + '; charset=utf-8')
          res.end(req.url === '/' ? data.toString().replace('ROLE', host ? 'host' : 'guest') : data)
          return
        }
        requireThat(
          req.method === 'POST' &&
            req.headers.origin === expected &&
            req.headers['content-type'] === 'application/json' &&
            !req.headers['transfer-encoding'] &&
            !req.headers['content-encoding'] &&
            /^\/api\/[a-z]+$/.test(req.url),
        )
        const length = Number(req.headers['content-length'])
        requireThat(length > 0 && length <= 40960)
        const chunks = []
        let size = 0
        for await (const part of req) {
          size += part.length
          requireThat(size <= length)
          chunks.push(part)
        }
        const body = JSON.parse(Buffer.concat(chunks).toString())
        requireThat(body && Object.getPrototypeOf(body) === Object.prototype)
        const result = room.use(host, req.url.slice(5), body)
        if (result.invite) {
          const url = guestOrigin + '/#' + result.invite
          result.url = url
          result.image = qrImage(url)
          delete result.invite
        }
        res.setHeader('Content-Type', 'application/json')
        res.end(JSON.stringify(result))
      } catch {
        res.writeHead(403, { Connection: 'close' })
        res.end()
      }
    }
  }
  const guest = lan
    ? https.createServer({ key, cert, minVersion: 'TLSv1.2' }, handler(false))
    : http.createServer(handler(false))
  const host = http.createServer(handler(true))
  async function listen(server, port, ip) {
    server.maxConnections = 32
    server.requestTimeout = server.headersTimeout = 5000
    server.setTimeout(6000, (socket) => socket.destroy())
    await new Promise((resolve, reject) => server.once('error', reject).listen(port, ip, resolve))
    return 'http://127.0.0.1:' + server.address().port
  }
  const reaper = setInterval(() => room.expire(), 1000).unref()
  function close() {
    clearInterval(reaper)
    room.clear()
    for (const server of [guest, host]) {
      server.close()
      server.closeAllConnections()
    }
  }
  try {
    const loopback = await listen(guest, lan ? Number(addr.port || 443) : 0, bind || '127.0.0.1')
    guestOrigin =
      addr?.port === '0' ? 'https://' + addr.hostname + ':' + guest.address().port : origin || loopback
    hostOrigin = await listen(host, hostPort, '127.0.0.1')
    return { hostOrigin, guestOrigin, close }
  } catch (error) {
    close()
    throw error
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const {
    OYNA_WATCH_BIND: bind,
    OYNA_WATCH_ORIGIN: origin,
    OYNA_WATCH_CERT: cert,
    OYNA_WATCH_KEY: key,
  } = process.env
  const hostPort = Number(process.env.OYNA_WATCH_HOST_PORT || 0)
  const service = await start({
    bind,
    origin,
    hostPort,
    cert: cert && readFileSync(cert),
    key: key && readFileSync(key),
  })
  console.log('Open the host controls on this computer at', service.hostOrigin)
  if (!bind || bind === '127.0.0.1')
    console.log('Loopback test mode. Guest links work on this computer only.')
}
