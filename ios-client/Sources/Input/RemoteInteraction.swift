import OynaStreamCore
import Observation
import SwiftUI

/// A brief ring where a tap clicked, so a click on a remote screen is felt.
struct PressRing: Equatable {
    let id = UUID()
    let location: CGPoint
    let secondary: Bool
}

@MainActor @Observable
final class RemoteInteraction {
    var viewport = VideoViewport()
    /// The ring for the last click; the view clears it once shown.
    var ring: PressRing?
    /// A quick three-finger tap shows the session control (F7).
    @ObservationIgnored var onThreeFingerTap: (() -> Void)?
    private var mostTouches = 0
    private var threeFingerOrigins: [SpatialEventCollection.Event.ID: CGPoint] = [:]
    private var threeFingerCancelled = false
    private var touches: [SpatialEventCollection.Event.ID: CGPoint] = [:]
    private var origin: CGPoint?
    private var previous: CGPoint?
    private var started: TimeInterval = 0
    private var dragging = false
    private var multiple = false
    private var centroid: CGPoint?
    private var distance: Double?
    /// Where two fingers first landed and how far they have moved or pinched since.
    private var twoFingerStart: CGPoint?
    private var twoFingerTravel: Double = 0

    func handle(_ events: SpatialEventCollection, session: ClientSession, bounds: CGSize) {
        var ending: SpatialEventCollection.Event?
        for event in events {
            if event.phase == .active {
                if touches.isEmpty && origin == nil { origin = event.location; previous = event.location; started = event.timestamp }
                touches[event.id] = event.location
            } else {
                touches.removeValue(forKey: event.id)
                ending = event
            }
        }
        let points = Array(touches.values)
        mostTouches = max(mostTouches, points.count)
        // Once a third finger arrives, consume the whole gesture locally,
        // including the interval when just two fingers remain on the glass.
        if mostTouches >= 3 {
            if threeFingerOrigins.isEmpty {
                threeFingerOrigins = touches
                if !session.dragLock { session.pointerEnded() }
            }
            for event in events {
                if event.phase == .cancelled { threeFingerCancelled = true }
                if let start = threeFingerOrigins[event.id],
                   hypot(event.location.x - start.x, event.location.y - start.y) > 24 {
                    threeFingerCancelled = true
                }
            }
            if points.isEmpty {
                if !threeFingerCancelled, mostTouches == 3, let ending, ending.timestamp - started < 0.4 {
                    onThreeFingerTap?()
                }
                clearTouches()
            }
            return
        }
        if points.isEmpty, mostTouches == 2, multiple, ending?.phase != .cancelled,
           let ending, ending.timestamp - started < 0.3, twoFingerTravel < 12,
           let start = twoFingerStart {
            // A quick two-finger tap is a right-click, as on a trackpad.
            if session.trackpadMode { session.click(button: 2) }
            else if let point = session.remotePoint(viewport.unproject(start, bounds: bounds), in: bounds) {
                session.click(button: 2, point: CGPoint(x: Int(point.0), y: Int(point.1)))
            }
            ring = PressRing(location: start, secondary: true)
            if !session.dragLock { session.pointerEnded() }
            clearTouches()
            return
        }
        if points.count >= 2 {
            session.pointerEnded()
            multiple = true
            let a = points[0], b = points[1]
            let center = CGPoint(x: (a.x + b.x) / 2, y: (a.y + b.y) / 2)
            let length = hypot(a.x - b.x, a.y - b.y)
            if twoFingerStart == nil { twoFingerStart = center }
            if let centroid, let distance {
                twoFingerTravel += hypot(center.x - centroid.x, center.y - centroid.y) + abs(length - distance)
            }
            if let centroid, let distance, distance > 1 {
                let ratio = length / distance
                if abs(ratio - 1) > 0.005 { viewport.scale *= ratio }
                let delta = CGSize(width: center.x - centroid.x, height: center.y - centroid.y)
                if viewport.scale > 1.02 {
                    viewport.pan.width += delta.width
                    viewport.pan.height += delta.height
                    viewport.constrain(to: bounds)
                } else {
                    session.scroll(CGSize(width: delta.width * 2, height: delta.height * 2))
                }
            }
            centroid = center; distance = length
        } else if let point = points.first, let origin, !multiple {
            let movement = hypot(point.x - origin.x, point.y - origin.y)
            if session.trackpadMode {
                if let previous { session.trackpadMove(CGSize(width: point.x - previous.x, height: point.y - previous.y), bounds: bounds) }
                if movement > 4 { dragging = true }
            } else if movement > 3 || dragging {
                dragging = true
                session.pointerChanged(location: viewport.unproject(point, bounds: bounds),
                    start: viewport.unproject(origin, bounds: bounds), bounds: bounds)
            }
            previous = point
        } else if points.isEmpty {
            if let ending, ending.phase != .cancelled, !multiple, !dragging, let origin {
                ring = PressRing(location: origin, secondary: ending.timestamp - started >= 0.5)
                if session.trackpadMode { session.click(button: ending.timestamp - started >= 0.5 ? 2 : 1) }
                else if let point = session.remotePoint(viewport.unproject(origin, bounds: bounds),
                                                         in: bounds) {
                    session.click(button: ending.timestamp - started >= 0.5 ? 2 : 1,
                                  point: CGPoint(x: Int(point.0), y: Int(point.1)))
                }
            }
            if !session.dragLock { session.pointerEnded() }
            clearTouches()
        }
    }

    func cancel(session: ClientSession) { session.releaseInput(); clearTouches() }
    func resetZoom() { viewport = VideoViewport() }

    private func clearTouches() {
        touches.removeAll(); origin = nil; previous = nil; centroid = nil; distance = nil
        dragging = false; multiple = false; mostTouches = 0
        threeFingerOrigins.removeAll(); threeFingerCancelled = false
        twoFingerStart = nil; twoFingerTravel = 0
    }
}
