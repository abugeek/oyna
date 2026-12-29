import assert from 'node:assert/strict'
import { chromium, firefox, webkit } from 'playwright'
import { start } from '../serve.mjs'

if (process.argv[2] && !['chromium', 'firefox', 'webkit'].includes(process.argv[2]))
  throw new Error('Unknown engine')
const signal = await start()
const hostBrowser = await chromium.launch()
try {
  for (const engine of [chromium, firefox, webkit]) {
    if (process.argv[2] && engine.name() !== process.argv[2]) continue
    const browser = await engine.launch({ timeout: 15000 }).catch(() => {
      console.error(engine.name(), 'launch failed')
      process.exitCode = 1
    })
    if (!browser) continue
    const host = await hostBrowser.newPage()
    const guest = await browser.newPage({ viewport: { width: 390, height: 844 } })
    try {
      for (const page of [host, guest])
        await page.addInitScript(() => {
          const Real = window.RTCPeerConnection
          if (Real)
            window.RTCPeerConnection = class extends Real {
              constructor(config) {
                super(config)
                window.connection = this
              }
            }
        })
      // Synthetic source only. No capture permission or access to the real desktop.
      await host.addInitScript(() => {
        const canvas = document.createElement('canvas')
        canvas.width = 320
        canvas.height = 180
        const ctx = canvas.getContext('2d')
        setInterval(() => {
          ctx.fillStyle = '#55c6be'
          ctx.fillRect(0, 0, 320, 180)
          ctx.fillStyle = 'black'
          ctx.fillText(String(performance.now()), 10, 20)
        }, 80)
        Object.defineProperty(navigator.mediaDevices, 'getDisplayMedia', {
          value: async () => {
            window.source = canvas.captureStream(12)
            return window.source
          },
        })
      })
      const response = host.waitForResponse((res) => res.url().endsWith('/api/invite'))
      await host.goto(signal.hostOrigin)
      await host.click('#start')
      const { url } = await (await response).json()
      await guest.goto(url)
      assert.equal(guest.url(), signal.guestOrigin + '/')
      await guest.click('#start')
      await guest.waitForSelector('#digits:visible', { timeout: 10000 })
      assert.equal(await host.evaluate(() => Boolean(window.source)), false)
      await host.fill('#code', await guest.textContent('#digits'))
      await host.click('form button')
      await host.click('#pick', { timeout: 8000 })
      await guest.waitForFunction(() => document.querySelector('video').videoWidth === 320, null, {
        timeout: 13000,
      })
      assert.deepEqual(
        await guest.evaluate(() =>
          document
            .querySelector('video')
            .srcObject.getTracks()
            .map((t) => t.kind),
        ),
        ['video'],
      )
      await host.click('#leave')
      assert.equal(await host.evaluate(() => window.source.getVideoTracks()[0].readyState), 'ended')
      await guest.waitForFunction(() => document.querySelector('video').srcObject === null, null, {
        timeout: 5500,
      })
      console.log(engine.name(), 'video and revocation passed')
    } catch (error) {
      console.error(
        engine.name(),
        error.name,
        await host.textContent('h1'),
        await guest.textContent('h1'),
      )
      for (const page of [host, guest])
        console.error(
          await page.evaluate(() => {
            const c = window.connection
            return (
              c && [
                c.connectionState,
                c.iceConnectionState,
                c.iceGatheringState,
                c.localDescription?.sdp.split('a=candidate:').length - 1,
                c.remoteDescription?.sdp.split('a=candidate:').length - 1,
              ]
            )
          }),
        )
      process.exitCode = 1
    } finally {
      await host.close()
      await browser.close()
      await new Promise((resolve) => setTimeout(resolve, 250))
    }
  }
} finally {
  await hostBrowser.close()
  signal.close()
}
