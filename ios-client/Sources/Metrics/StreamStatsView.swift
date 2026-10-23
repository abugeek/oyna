import SwiftUI

struct StreamStatsView: View {
    let session: ClientSession

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack {
                Text(session.metrics.transport)
                Text("\(session.metrics.fps, format: .number.precision(.fractionLength(0))) fps")
                Text("\(session.metrics.megabits, format: .number.precision(.fractionLength(1))) Mb/s")
                Text("RTT \(session.metrics.rttMilliseconds, format: .number.precision(.fractionLength(0))) ms")
                Text("Decode \(session.metrics.decodeMilliseconds, format: .number.precision(.fractionLength(1))) ms")
                Text("Dropped \(session.metrics.droppedFrames)")
            }
            VStack {
                Text("\(session.metrics.transport) · \(session.metrics.fps, format: .number.precision(.fractionLength(0))) fps · \(session.metrics.megabits, format: .number.precision(.fractionLength(1))) Mb/s")
                Text("RTT \(session.metrics.rttMilliseconds, format: .number.precision(.fractionLength(0))) ms · Decode \(session.metrics.decodeMilliseconds, format: .number.precision(.fractionLength(1))) ms · Dropped \(session.metrics.droppedFrames)")
            }
        }
        .font(.footnote.monospacedDigit())
        .foregroundStyle(.secondary)
        .accessibilityIdentifier("streamMetrics")
    }
}
