import SwiftUI

/// A QR code to draw, whichever FFI produced it.
///
/// The view does not take an FFI type: the engine's `QrCode` and the core's
/// `QrMatrixInfo` are the same thing, and a view that named one of them would
/// have to change when the other did.
public struct QrModules: Equatable {
    /// Modules per side.
    public let width: Int
    /// Row-major, `width * width` of them; `true` is dark.
    public let modules: [Bool]

    public init(width: Int, modules: [Bool]) {
        self.width = width
        self.modules = modules
    }
}

/// Draws a pairing QR code.
///
/// The modules come from Rust (`ScanOfferHandle.currentQrMatrix`), so the Mac and
/// the PC draw the same code and a phone that reads one reads the other. This
/// view only decides how big a module is and how much white space surrounds it.
///
/// The quiet zone is four modules, which is what the QR specification asks for
/// and what a camera needs to find the finder patterns against a dark window.
struct QrCodeView: View {
    let matrix: QrModules

    /// Modules of white space on every side.
    private let quiet = 4

    var body: some View {
        Canvas { context, size in
            let side = matrix.width + quiet * 2
            guard side > 0 else { return }
            // Whole pixels per module, so a module is never a blurry half-pixel
            // and a camera sees a clean edge.
            let scale = max(1, Int(min(size.width, size.height)) / side)
            let drawn = CGFloat(scale * side)
            let origin = CGPoint(
                x: (size.width - drawn) / 2,
                y: (size.height - drawn) / 2
            )

            context.fill(
                Path(CGRect(origin: origin, size: CGSize(width: drawn, height: drawn))),
                with: .color(.white)
            )

            var dark = Path()
            for y in 0..<matrix.width {
                for x in 0..<matrix.width {
                    let index = y * matrix.width + x
                    guard index < matrix.modules.count, matrix.modules[index] else { continue }
                    dark.addRect(
                        CGRect(
                            x: origin.x + CGFloat((x + quiet) * scale),
                            y: origin.y + CGFloat((y + quiet) * scale),
                            width: CGFloat(scale),
                            height: CGFloat(scale)
                        )
                    )
                }
            }
            context.fill(dark, with: .color(.black))
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityLabel(Text(L("pairing_window.qr", "Pairing code")))
        .accessibilityHint(Text(L("pairing_window.qr_hint",
                                  "Scan this with the Oyna app on the other device.")))
    }
}
