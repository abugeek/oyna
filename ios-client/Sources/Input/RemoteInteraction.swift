import OynaStreamCore
import Observation
import SwiftUI

@MainActor @Observable
final class RemoteInteraction {
    var viewport = VideoViewport()
    /// A quick three-finger tap shows the session control (F7).
    @ObservationIgnored var onThreeFingerTap: (() -> Void)?
    private var mostTouches = 0
    private var touches: [SpatialEventCollection.Event.ID: CGPoint] = [:]
    private var origin: CGPoint?
    private var previous: CGPoint?
    private var started: TimeInterval = 0
    private var dragging = false
    private var multiple = false
    private var centroid: CGPoint?
    private var distance: Double?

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
        if points.isEmpty, mostTouches >= 3, ending?.phase != .cancelled,
           let ending, ending.timestamp - started < 0.4 {
            onThreeFingerTap?()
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
    }
}
