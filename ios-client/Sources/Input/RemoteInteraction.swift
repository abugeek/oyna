import OynaStreamCore
import Observation
import SwiftUI
import UIKit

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
    /// A mouse or trackpad button held over the picture, where it went down,
    /// and whether it has moved far enough to be a drag.
    private var pointerID: SpatialEventCollection.Event.ID?
    private var pointerOrigin: CGPoint?
    private var pointerDragging = false
    private var pencilDown = false
    /// When the last secondary click (right button, two-finger click) came in,
    /// so the same press is not also sent as a left click.
    private var lastSecondaryClick = Date.distantPast

    func handle(_ events: SpatialEventCollection, session: ClientSession, bounds: CGSize) {
        // A mouse, trackpad or Apple Pencil is not a finger: it presses at
        // once and never needs a tap-or-drag guess, so it has its own path.
        var fingers: [SpatialEventCollection.Event] = []
        for event in events {
            switch event.kind {
            case .pointer: handlePointer(event, session: session, bounds: bounds)
            case .pencil: handlePencil(event, session: session, bounds: bounds)
            default: fingers.append(event)
            }
        }
        guard !fingers.isEmpty else { return }
        var ending: SpatialEventCollection.Event?
        for event in fingers {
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

    /// The mouse pointer resting over the picture (iPad): the remote pointer
    /// follows it.
    func hover(at location: CGPoint, session: ClientSession, bounds: CGSize) {
        guard pointerID == nil, !pencilDown else { return }
        session.pointerHover(location: viewport.unproject(location, bounds: bounds), bounds: bounds)
    }

    /// A right-button click or a two-finger trackpad click.
    func secondaryClick(at location: CGPoint, session: ClientSession, bounds: CGSize) {
        lastSecondaryClick = Date()
        guard !pointerDragging,
              let point = session.remotePoint(viewport.unproject(location, bounds: bounds), in: bounds)
        else { return }
        session.click(button: 2, point: CGPoint(x: Int(point.0), y: Int(point.1)))
        ring = PressRing(location: location, secondary: true)
    }

    private func handlePointer(_ event: SpatialEventCollection.Event, session: ClientSession, bounds: CGSize) {
        let location = viewport.unproject(event.location, bounds: bounds)
        if event.phase == .active {
            if pointerID == nil {
                pointerID = event.id
                pointerOrigin = event.location
                pointerDragging = false
                // Control-click is a right-click, as on a Mac.
                if event.modifierKeys.contains(.control) {
                    session.pointerPressed(2, location: location, bounds: bounds)
                    pointerDragging = true
                }
                return
            }
            guard pointerID == event.id, let origin = pointerOrigin else { return }
            if !pointerDragging, hypot(event.location.x - origin.x, event.location.y - origin.y) > 2 {
                // Moved with the button down: a drag from where it went down.
                pointerDragging = true
                session.pointerPressed(1, location: viewport.unproject(origin, bounds: bounds), bounds: bounds)
            }
            if pointerDragging { session.pointerDragged(location: location, bounds: bounds) }
            return
        }
        guard pointerID == event.id else { return }
        let wasDragging = pointerDragging
        let origin = pointerOrigin
        pointerID = nil
        pointerOrigin = nil
        pointerDragging = false
        if wasDragging {
            session.pointerEnded()
            return
        }
        guard event.phase != .cancelled, let origin else { return }
        // A secondary click also arrives here as a plain press; wait a moment
        // so it is sent once, as a right-click, and not also as a left one.
        let pressedAt = Date()
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: .milliseconds(60))
            guard let self, self.lastSecondaryClick < pressedAt.addingTimeInterval(-0.3) else { return }
            guard let point = session.remotePoint(self.viewport.unproject(origin, bounds: bounds), in: bounds)
            else { return }
            session.click(button: 1, point: CGPoint(x: Int(point.0), y: Int(point.1)))
            self.ring = PressRing(location: origin, secondary: false)
        }
    }

    private func handlePencil(_ event: SpatialEventCollection.Event, session: ClientSession, bounds: CGSize) {
        let location = viewport.unproject(event.location, bounds: bounds)
        if event.phase == .active {
            session.pencil(location: location, bounds: bounds, action: pencilDown ? 1 : 0)
            pencilDown = true
        } else if pencilDown {
            session.pencil(location: location, bounds: bounds, action: 2)
            pencilDown = false
        }
    }

    func cancel(session: ClientSession) {
        if pencilDown { pencilDown = false }
        pointerID = nil; pointerOrigin = nil; pointerDragging = false
        session.releaseInput(); clearTouches()
    }
    func resetZoom() { viewport = VideoViewport() }

    private func clearTouches() {
        touches.removeAll(); origin = nil; previous = nil; centroid = nil; distance = nil
        dragging = false; multiple = false; mostTouches = 0
        threeFingerOrigins.removeAll(); threeFingerCancelled = false
        twoFingerStart = nil; twoFingerTravel = 0
    }
}

/// A secondary click from a mouse or trackpad: the right button, or a
/// two-finger click. SwiftUI's spatial events carry no button, so this one
/// UIKit recognizer reads it; fingers never reach it.
struct SecondaryClickGesture: UIGestureRecognizerRepresentable {
    var action: (CGPoint) -> Void

    func makeCoordinator(converter: CoordinateSpaceConverter) -> Coordinator {
        Coordinator()
    }

    func makeUIGestureRecognizer(context: Context) -> UITapGestureRecognizer {
        let recognizer = UITapGestureRecognizer()
        recognizer.buttonMaskRequired = .secondary
        recognizer.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        recognizer.cancelsTouchesInView = false
        recognizer.delaysTouchesEnded = false
        recognizer.delegate = context.coordinator
        return recognizer
    }

    func handleUIGestureRecognizerAction(_ recognizer: UITapGestureRecognizer, context: Context) {
        guard recognizer.state == .ended else { return }
        action(context.converter.localLocation)
    }

    /// Lets the picture's own gesture keep running beside this one.
    @MainActor
    final class Coordinator: NSObject, UIGestureRecognizerDelegate {
        func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer,
                               shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer) -> Bool {
            true
        }
    }
}
