import SwiftUI

struct StreamStatsView: View {
    let session: ClientSession

    var body: some View {
        VStack(spacing: 2) {
            ViewThatFits(in: .horizontal) {
                HStack {
                    Text(session.metrics.transport)
                    Text("\(session.metrics.fps, format: .number.precision(.fractionLength(0))) fps")
                    Text(
                        "V \(session.metrics.videoMegabits, format: .number.precision(.fractionLength(1))) / T \(session.metrics.megabits, format: .number.precision(.fractionLength(1))) Mb/s"
                    )
                    Text("RTT \(session.metrics.rttMilliseconds, format: .number.precision(.fractionLength(0))) ms")
                    Text("Dec \(session.metrics.decodeP50Milliseconds, format: .number.precision(.fractionLength(1)))")
                        + Text(" / \(session.metrics.decodeP95Milliseconds, format: .number.precision(.fractionLength(1))) ms")
                    Text("Dropped \(session.metrics.droppedFrames)")
                }
                VStack {
                    Text("\(session.metrics.transport) · \(session.metrics.fps, format: .number.precision(.fractionLength(0))) fps")
                    Text("video \(session.metrics.videoMegabits, format: .number.precision(.fractionLength(1)))")
                        + Text(" / total \(session.metrics.megabits, format: .number.precision(.fractionLength(1))) Mb/s")
                    Text("RTT \(session.metrics.rttMilliseconds, format: .number.precision(.fractionLength(0))) ms ")
                        + Text("· Decode p50 \(session.metrics.decodeP50Milliseconds, format: .number.precision(.fractionLength(1)))")
                        + Text(" / p95 \(session.metrics.decodeP95Milliseconds, format: .number.precision(.fractionLength(1))) ms")
                    Text("Dropped \(session.metrics.droppedFrames) · Skipped \(session.metrics.skippedFrames)")
                }
            }
            if !session.metrics.policyMode.isEmpty {
                Text("policy \(session.metrics.policyMode) · \(session.metrics.policyReason)")
                    .accessibilityIdentifier("policyDecision")
            }
        }
        .font(.footnote.monospacedDigit())
        .foregroundStyle(.secondary)
        .accessibilityIdentifier("streamMetrics")
    }
}
