import Foundation
import OynaStreamCore

struct StreamCallbacks: Sendable {
    static let recoveringVideo = "Recovering video…"

    let onStream: @MainActor @Sendable (StreamDescription) -> Void
    let onFrame: @MainActor @Sendable (DecodedFrame) throws -> Void
    let onFeatures: @MainActor @Sendable (HostFeatures) -> Void
    let onAudio: @MainActor @Sendable (ReceivedAudio) async -> Void
    let onMetrics: @MainActor @Sendable (StreamMetrics) -> Void
    let onClipboard: @MainActor @Sendable (String) -> Void
    let onNotice: @MainActor @Sendable (String) -> Void
    /// The host spun a pad's motors (Phase 3 plan 05 M2).
    let onRumble: @MainActor @Sendable (RumbleCommand) -> Void
    /// The host said which player slot a pad got.
    let onPadAssign: @MainActor @Sendable (PadAssignCommand) -> Void
    /// The host confirmed a Desk/Game mode (Phase 3 plan 02).
    let onMode: @MainActor @Sendable (ModeCommand) -> Void
    /// What the decoder sustained in its first second (Phase 3 plan 08 M6).
    ///
    /// Not main-actor: it fires from the decode loop, and the receiver hops to
    /// the main actor itself.
    let onWarmUp: @Sendable (VideoCodec, Int, Int, Int) -> Void
    /// The host's file limits from its capabilities; `nil` when it takes none
    /// from this device.
    let onFilesLimits: @MainActor @Sendable (PhoneFilesLimits?) -> Void
    /// A file-transfer answer from the host (types 21, 23, 24, 25).
    let onFilePacket: @MainActor @Sendable (UInt8, Data) -> Void
    /// What the host offers a paired device of its owner: automatic
    /// clipboard sync, and sending files to this phone.
    let onOffers: @MainActor @Sendable (_ clipboardSync: Bool, _ clipboardPictures: Bool, _ sendFiles: Bool) -> Void
    /// Text the computer copied while clipboard sync is on.
    let onClipboardSync: @MainActor @Sendable (String) -> Void
    /// A picture from the computer's clipboard, one PNG or JPEG file. `synced`
    /// is true when the computer sent it by itself.
    let onClipboardPicture: @MainActor @Sendable (_ picture: Data, _ synced: Bool) -> Void
    /// A packet of files the computer sends to this phone (types 20 and 22,
    /// and 24 when the transfer is the host's).
    let onIncomingFilePacket: @MainActor @Sendable (UInt8, Data) -> Void
    /// Another device asks to use one of this person's devices. Answers only
    /// after the person saw who is asking and said yes.
    let onApprovalRequest: @MainActor @Sendable (_ requester: String, _ host: String) async -> Bool
}
