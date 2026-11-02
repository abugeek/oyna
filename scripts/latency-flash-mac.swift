// Full-screen black/white flash on the captured Mac display.
//
// The camera latency procedure films the host panel and the client panel side
// by side, then `scripts/measure-latency.py` matches each host flash to the
// first client flash after it. The Windows counterpart is
// `scripts/latency-flash.ps1`; this is the Mac host side.
//
//   swift scripts/latency-flash-mac.swift --interval 0.5 --seconds 60
//
// Run it on the Mac that is being captured. It logs one ISO-8601 line per
// toggle so a recording can also be correlated by wall clock. Do not run it
// while measuring CPU for the normal desktop: this is a measurement tool.
import AppKit
import Foundation

let arguments = CommandLine.arguments
func value(for flag: String, default fallback: Double) -> Double {
    guard let index = arguments.firstIndex(of: flag), index + 1 < arguments.count,
          let parsed = Double(arguments[index + 1]) else {
        return fallback
    }
    return parsed
}

let interval = max(0.05, value(for: "--interval", default: 0.5))
let seconds = value(for: "--seconds", default: 60)

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

guard let screen = NSScreen.main else {
    FileHandle.standardError.write(Data("latency-flash-mac: no screen\n".utf8))
    exit(1)
}

let window = NSWindow(
    contentRect: screen.frame,
    styleMask: [.borderless],
    backing: .buffered,
    defer: false
)
window.level = .screenSaver
window.backgroundColor = .white
window.isOpaque = true
window.hasShadow = false
window.ignoresMouseEvents = true
window.collectionBehavior = [.canJoinAllSpaces, .stationary, .fullScreenAuxiliary]
window.makeKeyAndOrderFront(nil)

let formatter = ISO8601DateFormatter()
formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]

var white = true
var ticks = 0
let limit = Int((seconds / interval).rounded())

let timer = Timer(timeInterval: interval, repeats: true) { timer in
    white.toggle()
    window.backgroundColor = white ? .white : .black
    window.displayIfNeeded()
    ticks += 1
    let line = "\(formatter.string(from: Date())) flash=\(white ? "white" : "black")\n"
    FileHandle.standardOutput.write(Data(line.utf8))
    if ticks >= limit {
        timer.invalidate()
        app.terminate(nil)
    }
}
RunLoop.main.add(timer, forMode: .common)

app.run()
