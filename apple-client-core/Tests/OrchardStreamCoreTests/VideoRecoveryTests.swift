import Testing

@testable import OrchardStreamCore

/// Feeds access units through the gate like VideoDecoder does: admitted
/// frames decode, except the indices in `failing`. "K" is a keyframe, "P" a
/// delta frame, "L" a loss report. Returns the decoded frames.
private func run(_ gate: inout KeyframeGate, _ script: String, failing: Set<Int> = []) -> String {
    var out = ""
    for (index, step) in script.enumerated() {
        if step == "L" {
            gate.awaitKeyframe()
            continue
        }
        guard gate.admit(isKeyframe: step == "K") else { continue }
        if failing.contains(index) { continue }
        gate.decoded()
        out.append(step)
    }
    return out
}

@Test func receiveQueueHoldsAboutOneMegabyteAndSeveralBursts() {
    let bytes = ReceiveQueue.datagramCapacity * ReceiveQueue.maxDatagramBytes
    #expect(bytes <= 1 << 20)
    #expect(bytes > (1 << 20) - ReceiveQueue.maxDatagramBytes)
    // The 300 KB NVENC frames seen on the Windows host before the VBV cap.
    let burst = (300_000 + ReceiveQueue.maxDatagramBytes - 1) / ReceiveQueue.maxDatagramBytes
    #expect(ReceiveQueue.datagramCapacity >= 3 * burst)
}

@Test func gateWaitsForTheFirstKeyframe() {
    var gate = KeyframeGate()
    #expect(gate.waiting)
    #expect(run(&gate, "PPKPP") == "KPP")
    #expect(!gate.waiting)
    #expect(gate.skipped == 2)
}

@Test func gateSkipsDeltaFramesAfterLossUntilTheNextIDR() {
    var gate = KeyframeGate()
    #expect(run(&gate, "KPPLPPPPPKPP") == "KPPKPP")
    #expect(gate.skipped == 5)
    #expect(!gate.waiting)
}

@Test func gateKeepsWaitingWhenTheKeyframeFailsToDecode() {
    var gate = KeyframeGate()
    #expect(run(&gate, "KPP", failing: [0]) == "")
    #expect(gate.waiting)
    #expect(run(&gate, "KP") == "KP")
}

@Test func repeatedLossWhileWaitingIsHarmless() {
    var gate = KeyframeGate()
    #expect(run(&gate, "KLPLLPKP") == "KKP")
    #expect(gate.skipped == 2)
}
