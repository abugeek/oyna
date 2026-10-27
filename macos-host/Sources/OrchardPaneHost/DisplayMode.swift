import Foundation
import CoreGraphics
import OrchardStreamCore

/// Returns the refresh rate currently driving a display, or 0 when the
/// property is unavailable.
func currentRefreshRate(displayID: CGDirectDisplayID) -> Double {
    CGDisplayCopyDisplayMode(displayID)?.refreshRate ?? 0
}

/// Selects a mode with the same pixel size and the closest refresh rate at or
/// above `fps`, then applies it persistently. Persistence matters here: the
/// older `CGDisplaySetDisplayMode` call can appear to succeed and then silently
/// revert to 60 Hz on recent macOS versions.
///
/// Returns the refresh rate in effect afterwards. When no matching mode exists
/// or the configuration is rejected, the existing mode is left alone.
@discardableResult
func matchDisplayRefresh(displayID: CGDirectDisplayID,
                         width: Int,
                         height: Int,
                         fps: Int) -> Double {
    let current = currentRefreshRate(displayID: displayID)
    guard let allModes = CGDisplayCopyAllDisplayModes(displayID, nil) as? [CGDisplayMode] else {
        log("display \(displayID): cannot enumerate modes (refresh stays \(format(current)) Hz)")
        return current
    }

    let modes = allModes.filter { mode in
        guard mode.refreshRate > 0, mode.isUsableForDesktopGUI() else {
            return false
        }
        let sameSize = (mode.width == width && mode.height == height) ||
            (mode.pixelWidth == width && mode.pixelHeight == height)
        return sameSize
    }
    guard !modes.isEmpty else {
        log("display \(displayID): no \(width)x\(height) refresh modes (refresh stays \(format(current)) Hz)")
        return current
    }

    let sorted = modes.sorted { $0.refreshRate < $1.refreshRate }
    let target = Double(max(1, fps))
    // Prefer an exact rate ("120 Hz" is usually reported as 119.88 or 120.00),
    // otherwise the next rate above the target, otherwise the fastest mode.
    let exact = sorted.first(where: { $0.refreshRate >= target - 1.0 && $0.refreshRate <= target + 1.0 })
    let above = sorted.first(where: { $0.refreshRate > target })
    let chosen: CGDisplayMode
    if let exact = exact {
        chosen = exact
    } else if let above = above {
        chosen = above
    } else {
        chosen = sorted[sorted.count - 1]
    }

    if abs(chosen.refreshRate - current) < 1.0 {
        log("display \(displayID): refresh already \(format(current)) Hz")
        return current
    }

    guard setDisplayModePersistently(displayID: displayID, mode: chosen) else {
        log("display \(displayID): could not switch refresh to \(format(chosen.refreshRate)) Hz (stays \(format(current)) Hz)")
        return current
    }

    let actual = currentRefreshRate(displayID: displayID)
    log("display \(displayID): refresh \(format(current)) -> \(format(actual)) Hz")
    return actual
}

private func format(_ refreshRate: Double) -> String {
    String(format: "%.2f", refreshRate)
}

private func setDisplayModePersistently(displayID: CGDirectDisplayID,
                                        mode: CGDisplayMode) -> Bool {
    // Core Graphics display configuration is not documented as thread-safe;
    // the server handshake runs on a worker queue, so apply it on the main
    // thread where the run loop already services AppKit/TCC callbacks.
    // `MainThread.run` is safe when the caller is already on the main thread,
    // where a plain `DispatchQueue.main.sync` would deadlock.
    var changed = false
    MainThread.run {
        var configuration: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&configuration) == .success,
              let configuration = configuration else {
            return
        }
        guard CGConfigureDisplayWithDisplayMode(configuration, displayID, mode, nil) == .success else {
            _ = CGCancelDisplayConfiguration(configuration)
            return
        }
        changed = CGCompleteDisplayConfiguration(configuration, .permanently) == .success
    }
    return changed
}
