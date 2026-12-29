import { randomBytes, randomInt } from 'node:crypto'
import { isIP } from 'node:net'

const secret = () => randomBytes(32).toString('base64url')
const valid = (value) => typeof value === 'string' && /^[\w-]{43}$/.test(value)
export function requireThat(ok) {
  if (!ok) throw new Error('Unavailable')
}

export function localIPv4(ip) {
  if (isIP(ip) !== 4) return false
  const [a, b] = ip.split('.').map(Number)
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168)
}

function localAddress(ip) {
  return (
    localIPv4(ip) ||
    (isIP(ip) === 6 && /^(?:f[cd][0-9a-f]{2}|fe[89ab][0-9a-f]):/i.test(ip) && !ip.includes('%')) ||
    /^[a-z0-9-]{1,63}\.local\.?$/i.test(ip)
  )
}

// Non-trickle signaling. Both endpoints send only local UDP host candidates.
// Browser SDP is never inserted into HTML, fetched as a URL or logged.
export function checkVideo(sdp, direction) {
  requireThat(typeof sdp === 'string' && sdp.length <= 32768 && /^[\x20-\x7e\r\n]+$/.test(sdp))
  const lines = sdp.split(/\r?\n/).filter(Boolean)
  requireThat(lines.length <= 512 && lines.every((l) => /^[a-z]=[^\r\n]+$/.test(l)))
  const media = lines.filter((l) => /^m=/i.test(l))
  requireThat(
    media.length === 1 &&
      /^m=video [1-9]\d{0,4} UDP\/TLS\/RTP\/SAVPF \d{1,3}(?: \d{1,3}){0,127}$/.test(media[0]),
  )
  const modes = lines.filter((l) => /^a=(?:sendrecv|inactive|sendonly|recvonly)/i.test(l))
  requireThat(
    modes.length === 1 &&
      modes[0] === 'a=' + direction &&
      lines.indexOf(modes[0]) > lines.indexOf(media[0]),
  )
  const fingerprints = lines.filter((l) => /^a=fingerprint/i.test(l))
  requireThat(
    fingerprints.length === 1 &&
      /^a=fingerprint:sha-256 (?:[\da-f]{2}:){31}[\da-f]{2}$/i.test(fingerprints[0]),
  )
  requireThat(!lines.some((l) => /^a=(?:sctp|dcmap|crypto|remote-candidates|ice-lite)/i.test(l)))
  const candidates = lines.filter((l) => /^a=candidate/i.test(l))
  requireThat(candidates.length > 0 && candidates.length <= 32)
  for (const line of candidates) {
    const fields = line.split(' ')
    requireThat(
      /^a=candidate:[\w+/.-]+ 1 udp \d+ \S+ \d+ typ host(?: (?:generation|network-id|network-cost|ufrag) [\w+\/.-]+)*$/i.test(
        line,
      ) &&
        localAddress(fields[4]) &&
        +fields[5] > 0 &&
        +fields[5] <= 65535,
    )
  }
  for (const line of lines.filter((l) => /^(?:c=|a=rtcp:)/i.test(l))) {
    const ip = line.split(' ').at(-1)
    requireThat(ip === '0.0.0.0' || ip === '::' || localAddress(ip))
  }
}

// No asynchronous operations inside transitions. Only the first claim can win.
export class Room {
  #s
  constructor(now = () => performance.now()) {
    this.now = now
  }
  clear() {
    this.#s = undefined
  }
  expire() {
    const s = this.#s
    const now = this.now()
    if (s && (now >= s.until || now - s.hostAt >= 12000 || (s.guest && now - s.guestAt >= 12000)))
      this.clear()
  }
  use(host, action, body) {
    this.expire()
    const now = this.now()
    const s = this.#s
    if (host && action === 'invite') {
      requireThat(!s)
      this.#s = { host: secret(), invite: secret(), phase: 'waiting', until: now + 90000, hostAt: now }
      return { key: this.#s.host, invite: this.#s.invite }
    }
    requireThat(s && valid(body.key))
    if (!host && action === 'claim') {
      requireThat(s.phase === 'waiting' && body.key === s.invite)
      checkVideo(body.sdp, 'recvonly')
      Object.assign(s, {
        phase: 'pending',
        invite: null,
        guest: secret(),
        guestAt: now,
        offer: body.sdp,
        code: randomInt(1000000).toString().padStart(6, '0'),
        until: now + 60000,
      })
      return { key: s.guest, code: s.code }
    }
    requireThat(body.key === (host ? s.host : s.guest))
    if (action === 'stop') {
      this.clear()
      return {}
    }
    if (host && action === 'approve' && s.phase === 'pending') {
      if (body.code !== s.code) {
        this.clear()
        throw new Error('Unavailable')
      }
      s.phase = 'approved'
      s.code = null
      s.until = now + 60000
      return { sdp: s.offer }
    }
    if (host && action === 'answer' && s.phase === 'approved') {
      checkVideo(body.sdp, 'sendonly')
      Object.assign(s, { phase: 'live', answer: body.sdp, offer: null, until: now + 30 * 60000 })
      return {}
    }
    requireThat(action === 'poll')
    if (host) s.hostAt = now
    else s.guestAt = now
    return {
      phase: s.phase,
      seconds: Math.ceil((s.until - now) / 1000),
      ...(!host && s.phase === 'live' && !body.received ? { sdp: s.answer } : {}),
    }
  }
}
