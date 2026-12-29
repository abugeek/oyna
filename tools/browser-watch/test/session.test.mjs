import { test } from 'node:test'
import assert from 'node:assert/strict'
import { Room, checkVideo } from '../session.mjs'
import { start } from '../serve.mjs'

function media(direction = 'recvonly') {
  return [
    'v=0',
    'm=video 9 UDP/TLS/RTP/SAVPF 96',
    'c=IN IP4 0.0.0.0',
    'a=' + direction,
    'a=fingerprint:sha-256 ' + Array(32).fill('AB').join(':'),
    'a=candidate:1 1 udp 2122260223 192.168.1.10 52100 typ host',
    '',
  ].join('\r\n')
}
function setup() {
  let time = 0
  const room = new Room(() => time)
  const { key, invite } = room.use(true, 'invite', {})
  const host = (op, extra = {}) => room.use(true, op, { key, ...extra })
  const claim = () => room.use(false, 'claim', { key: invite, sdp: media() })
  return {
    room,
    host,
    claim,
    tick: (n) => {
      time += n
    },
  }
}

test('only a single claim and approved immutable video offer', () => {
  const { room, host, claim } = setup()
  const { key, code } = claim()
  const guest = (op, extra = {}) => room.use(false, op, { key, ...extra })
  assert.throws(claim)
  assert.throws(() => host('invite'))
  assert.throws(() => guest('approve', { code }))
  assert.throws(() => host('answer', { sdp: media('sendonly') }))
  assert.equal(host('poll').phase, 'pending')
  assert.equal(guest('poll').sdp, undefined)
  assert.equal(host('approve', { code }).sdp, media())
  assert.throws(() => host('approve', { code }))
  host('answer', { sdp: media('sendonly') })
  assert.throws(() => host('answer', { sdp: media('sendonly') }))
  assert.equal(guest('poll').sdp, media('sendonly'))
  assert.equal(guest('poll', { received: true }).sdp, undefined)
  host('stop')
  assert.throws(() => guest('poll'))
  assert.throws(claim)
  host('invite')
  assert.throws(claim)
  assert.throws(() => host('stop'))
})

test('wrong code, timeout, lost heartbeat and guest exit invalidate the room', () => {
  const a = setup()
  const { code } = a.claim()
  assert.throws(() => a.host('approve', { code: code === '000000' ? '000001' : '000000' }))
  assert.throws(() => a.host('approve', { code }))
  const b = setup()
  for (let i = 0; i < 8; i++) {
    b.tick(10000)
    b.host('poll')
  }
  b.tick(10000)
  assert.throws(b.claim)
  const c = setup()
  const guest = c.claim()
  c.tick(8000)
  c.host('poll')
  c.tick(4000)
  assert.throws(() => c.host('approve', { code: guest.code }))
  const d = setup()
  d.room.use(false, 'stop', { key: d.claim().key })
  assert.throws(() => d.host('poll'))
})

test('reject extra media, untrusted endpoints, modified direction and excessive SDP', () => {
  for (const value of [
    media() + 'm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n',
    media() + 'm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n',
    media('sendrecv'),
    media('sendonly'),
    media() + 'a=inactive\r\n',
    media().replace('192.168.1.10', '8.8.8.8'),
    media().replace('192.168.1.10', '127.0.0.1'),
    media().replace('192.168.1.10', 'guest.example.org'),
    media().replace('typ host', 'typ relay'),
    media().replace('udp', 'tcp'),
    media().replace('sha-256', 'sha-1'),
    media() + 'a=x'.repeat(15000),
  ])
    assert.throws(() => checkVideo(value, 'recvonly'))
  checkVideo(media().replace('192.168.1.10', 'a-b.local'), 'recvonly')
})

test('guest endpoint cannot invite, approve or bypass JSON and origin checks', async (t) => {
  const s = await start()
  t.after(s.close)
  const post = (url, route, origin, body = {}, type = 'application/json') =>
    fetch(url + '/api/' + route, {
      method: 'POST',
      headers: { 'content-type': type, origin },
      body: JSON.stringify(body),
    })
  const { hostOrigin: h, guestOrigin: g } = s
  assert.equal((await post(g, 'invite', g)).status, 403)
  assert.equal((await post(h, 'invite', g)).status, 403)
  assert.equal((await post(h, 'invite', h, {}, 'text/plain')).status, 403)
  assert.equal((await post(h, 'invite', h, { text: 'a'.repeat(42000) })).status, 403)
  const response = await post(h, 'invite', h)
  assert.equal(response.headers.get('cache-control'), 'no-store')
  const { url, image } = await response.json()
  assert.equal(new URL(url).origin, g)
  assert.match(image, /^data:image\/gif;base64,/)
  const payload = { key: new URL(url).hash.slice(1), sdp: media() }
  const replies = await Promise.all([post(g, 'claim', g, payload), post(g, 'claim', g, payload)])
  assert.deepEqual(replies.map((r) => r.status).sort(), [200, 403])
  const page = await fetch(g)
  assert.match(page.headers.get('permissions-policy'), /display-capture=\(\)/)
  assert.match(page.headers.get('content-security-policy'), /frame-ancestors 'none'/)
  assert.equal((await fetch(g + '/?token=x')).status, 403)
})

test('incomplete or plaintext LAN configurations fail closed', async () => {
  await assert.rejects(start({ bind: '192.168.1.1' }))
  await assert.rejects(start({ origin: 'http://192.168.1.1', bind: '192.168.1.1' }))
  await assert.rejects(start({ origin: 'https://example.org', bind: '0.0.0.0' }))
})

test('TLS requires a matching host and a client-trusted certificate', async (t) => {
  const { execFileSync } = await import('node:child_process')
  const { mkdtempSync, readFileSync, rmSync } = await import('node:fs')
  const { tmpdir } = await import('node:os')
  const { join } = await import('node:path')
  const https = await import('node:https')
  const tmp = mkdtempSync(join(tmpdir(), 'oyna-watch-'))
  t.after(() => rmSync(tmp, { recursive: true, force: true }))
  const file = join(tmp, 'certificate.pem')
  const pem = join(tmp, 'key.pem')
  execFileSync(
    'openssl',
    [
      'req',
      '-x509',
      '-newkey',
      'rsa:2048',
      '-nodes',
      '-days',
      '1',
      '-subj',
      '/CN=localhost',
      '-addext',
      'subjectAltName=IP:127.0.0.1',
      '-keyout',
      pem,
      '-out',
      file,
    ],
    { stdio: 'ignore' },
  )
  const cert = readFileSync(file)
  const config = { cert, key: readFileSync(pem), bind: '127.0.0.1' }
  await assert.rejects(start({ ...config, origin: 'https://wrong.invalid:0' }))
  const service = await start({ ...config, origin: 'https://127.0.0.1:0' })
  t.after(service.close)
  const request = (ca) =>
    new Promise((resolve, reject) => {
      https
        .get(service.guestOrigin, { ca }, (res) => {
          res.resume()
          resolve(res.statusCode)
        })
        .on('error', reject)
    })
  await assert.rejects(request())
  assert.equal(await request(cert), 200)
})

test('heartbeats cannot extend live sharing past 30 minutes', () => {
  const { room, host, claim, tick } = setup()
  const { key, code } = claim()
  host('approve', { code })
  host('answer', { sdp: media('sendonly') })
  for (let i = 0; i < 179; i++) {
    tick(10000)
    host('poll')
    room.use(false, 'poll', { key, received: true })
  }
  tick(10000)
  assert.throws(() => host('poll'))
  assert.throws(() => room.use(false, 'poll', { key }))
})
