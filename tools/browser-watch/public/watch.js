const host = document.documentElement.dataset.role === 'host'
const el = (id) => document.getElementById(id)
const video = document.querySelector('video')
let invitation = location.hash.slice(1)
history.replaceState(null, '', '/')
const show = (title, detail) => {
  el('title').textContent = title
  el('detail').textContent = detail
}
let key,
  peer,
  stream,
  link,
  timer,
  deadline,
  connectTimeout,
  phase,
  ended = false,
  received = false

async function api(action, body = {}) {
  const response = await fetch('/api/' + action, {
    method: 'POST',
    credentials: 'omit',
    cache: 'no-store',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ key, ...body }),
    signal: AbortSignal.timeout(6000),
  })
  if (!response.ok || ended) throw new Error()
  return response.json()
}

function clearInvite() {
  el('invitation').hidden = true
  el('qr').removeAttribute('src')
  link = undefined
}

function end(reason = 'Sharing ended') {
  if (ended) return
  ended = true
  clearTimeout(timer)
  clearTimeout(connectTimeout)
  clearTimeout(deadline)
  stream?.getTracks().forEach((track) => track.stop())
  peer?.close()
  video.srcObject = null
  video.hidden = true
  document.body.classList.remove('watching')
  clearInvite()
  if (key)
    fetch('/api/stop', {
      method: 'POST',
      credentials: 'omit',
      keepalive: true,
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ key }),
    }).catch(() => {})
  invitation = ''
  key = null
  for (const id of ['verify', 'digits', 'pick', 'full', 'leave', 'time']) el(id).hidden = true
  el('code').value = ''
  el('digits').textContent = ''
  show(
    reason,
    host ? 'Start again with a fresh invitation.' : 'Ask the host for a new invitation to watch again.',
  )
  if (host) {
    el('start').hidden = false
    el('start').textContent = 'Start again'
  }
}
window.addEventListener('pagehide', () => end())
el('leave').onclick = () => end()
el('copy').onclick = async () => {
  try {
    await navigator.clipboard.writeText(link)
    el('copy').textContent = 'Link copied'
  } catch {
    el('copy').textContent = 'Use the QR code'
  }
}

function connection() {
  peer = new RTCPeerConnection({ iceServers: [], bundlePolicy: 'max-bundle' })
  peer.ondatachannel = (event) => {
    event.channel.close()
    end()
  }
  peer.onconnectionstatechange = () => {
    if (['failed', 'disconnected', 'closed'].includes(peer.connectionState)) end()
    if (peer.connectionState === 'connected') clearTimeout(connectTimeout)
    if (peer.connectionState === 'connected' && host)
      show('One guest is watching', 'Stop sharing here or use your browser’s sharing indicator.')
  }
  peer.ontrack = (event) => {
    if (host || event.track.kind !== 'video' || video.srcObject) return end()
    event.track.onended = () => end()
    video.srcObject = new MediaStream([event.track])
    video.onplaying = () => {
      if (ended) return
      show('Watching', '')
      document.body.classList.add('watching')
      el('full').hidden = !(video.requestFullscreen || video.webkitEnterFullscreen)
    }
    video.hidden = false
    video.play().catch(() => {
      video.controls = true
    })
  }
}

// Wait for gathering, then remove unsupported candidates before signaling.
// Neither endpoint uses server-reflexive, relay or public Internet candidates.
async function localDescription(description) {
  await peer.setLocalDescription(description)
  if (peer.iceGatheringState !== 'complete') {
    await new Promise((resolve, reject) => {
      const timeout = setTimeout(
        () => (peer.localDescription?.sdp.includes('a=candidate:') ? resolve() : reject()),
        3000,
      )
      peer.onicegatheringstatechange = () => {
        if (peer.iceGatheringState === 'complete') {
          clearTimeout(timeout)
          resolve()
        }
      }
    })
  }
  const lines = peer.localDescription.sdp.split('\r\n')
  return lines
    .filter((line) => {
      if (!line.startsWith('a=candidate:')) return true
      const fields = line.split(' ')
      return (
        fields[1] === '1' &&
        fields[2].toLowerCase() === 'udp' &&
        fields[7] === 'host' &&
        /^(?:10\.|192\.168\.|172\.(?:1[6-9]|2\d|3[01])\.|f[cd][a-f0-9]{2}:|fe[89ab][a-f0-9]:|[\w-]+\.local\.?$)/i.test(
          fields[4],
        )
      )
    })
    .map((line) =>
      line.startsWith('c=IN ')
        ? 'c=IN IP4 0.0.0.0'
        : line.startsWith('a=rtcp:')
          ? 'a=rtcp:9 IN IP4 0.0.0.0'
          : line,
    )
    .join('\r\n')
}

async function poll() {
  try {
    const state = await api('poll', { received })
    if (ended) return
    clearTimeout(deadline)
    deadline = setTimeout(() => end(), Math.min(10000, state.seconds * 1000))
    el('time').textContent =
      Math.floor(state.seconds / 60) + ':' + String(state.seconds % 60).padStart(2, '0') + ' left'
    if (phase !== state.phase) {
      phase = state.phase
      if (host && phase === 'pending') {
        clearInvite()
        show(
          'Check the guest’s code',
          'Ask the person you invited for the code on their screen. Stop if you don’t recognize the request.',
        )
        el('verify').hidden = false
        el('code').focus()
      } else if (!host && phase === 'approved') {
        el('digits').hidden = true
        show('You’re approved', 'The host is choosing a screen or window.')
      }
    }
    if (!host && state.sdp && !received) {
      received = true
      el('digits').hidden = true
      show('Connecting', 'Waiting for video…')
      await peer.setRemoteDescription({ type: 'answer', sdp: state.sdp })
      await peer.addIceCandidate(null)
    }
    if (!ended) timer = setTimeout(poll, phase === 'live' ? 1800 : 750)
  } catch {
    end('Session unavailable')
  }
}

el('verify').onsubmit = async (event) => {
  event.preventDefault()
  el('verify').hidden = true
  try {
    const offer = await api('approve', { code: el('code').value })
    el('code').value = ''
    connection()
    await peer.setRemoteDescription({ type: 'offer', sdp: offer.sdp })
    await peer.addIceCandidate(null)
    const tracks = peer.getTransceivers()
    if (tracks.length !== 1 || tracks[0].receiver.track.kind !== 'video') return end()
    tracks[0].direction = 'sendonly'
    show(
      'Guest approved',
      'Choose one window to keep notifications and other apps private. The guest can record what you share.',
    )
    el('pick').hidden = false
  } catch {
    end('Approval failed')
  }
}

el('pick').onclick = async () => {
  el('pick').hidden = true
  try {
    const capture = await navigator.mediaDevices.getDisplayMedia({
      video: true,
      audio: false,
      selfBrowserSurface: 'exclude',
    })
    if (ended) {
      capture.getTracks().forEach((track) => track.stop())
      return
    }
    stream = capture
    const [track] = stream.getVideoTracks()
    if (!track || stream.getTracks().length !== 1 || track.readyState !== 'live') return end()
    track.onended = () => end()
    await peer.getTransceivers()[0].sender.replaceTrack(track)
    connectTimeout = setTimeout(() => end('Video connection timed out'), 20000)
    show('Sharing video', 'Connecting the approved guest…')
    const sdp = await localDescription(await peer.createAnswer())
    await api('answer', { sdp })
    el('leave').textContent = 'Stop sharing'
  } catch {
    end('Screen sharing stopped')
  }
}

el('start').onclick = async () => {
  if (ended) return location.reload()
  el('start').hidden = true
  el('leave').hidden = false
  try {
    if (host) {
      const result = await api('invite')
      key = result.key
      link = result.url
      el('qr').src = result.image
      el('invitation').hidden = false
      show(
        'Invite one guest',
        link.startsWith('http:')
          ? 'Local test only. Copy the link into another browser on this computer.'
          : 'Ask your guest to scan this code on the same private network. Keep the invitation private.',
      )
    } else {
      show('Requesting access', 'Preparing video…')
      connection()
      peer.addTransceiver('video', { direction: 'recvonly' })
      const sdp = await localDescription(await peer.createOffer())
      const result = await api('claim', { key: invitation, sdp })
      invitation = ''
      key = result.key
      el('digits').textContent = result.code
      el('digits').hidden = false
      show(
        'Tell the host this code',
        'Only share this code with the person whose screen you want to watch.',
      )
    }
    await poll()
  } catch {
    end('Couldn’t connect')
  }
}
el('full').onclick = async () => {
  try {
    if (video.requestFullscreen) await video.requestFullscreen()
    else video.webkitEnterFullscreen()
  } catch {
    video.controls = true
  }
}

if (
  !window.isSecureContext ||
  !window.RTCPeerConnection ||
  (host && !navigator.mediaDevices?.getDisplayMedia)
) {
  show('Browser unavailable', 'Use a supported browser with a trusted connection.')
} else if (!host && !/^[\w-]{43}$/.test(invitation)) {
  show('Invitation required', 'Open the private link from your host.')
} else {
  el('start').hidden = false
  if (host)
    show(
      'Watch in a browser',
      'Invite one guest to see your screen for up to 30 minutes. You choose what to share after approving them.',
    )
  else {
    el('start').textContent = 'Request to watch'
    el('leave').textContent = 'Leave'
    show('Watch a shared screen', 'Your host must approve you. Your browser will only receive video.')
  }
}
