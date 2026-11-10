import Foundation
import OynaStreamCore

/// Splits a recorded Annex-B stream into access units.
///
/// The fixtures are raw elementary streams, so there is no container to say
/// where one picture ends and the next begins. A new access unit starts when a
/// slice arrives after a slice, or when a parameter set or SEI arrives after a
/// slice — which is exactly how the encoders in the fixtures lay them out.
enum AccessUnits {
    static func split(_ data: Data, codec: VideoCodec, fps: Int = 10) -> [VideoAccessUnit] {
        var units: [[Data]] = []
        var current: [Data] = []
        var currentHasSlice = false

        for nal in AnnexB.split(data) {
            guard let first = nal.first else { continue }
            let type = codec.nalType(first)
            let isSlice = isSlice(type, codec: codec)
            if !current.isEmpty, currentHasSlice, isSlice || isParameterSet(type, codec: codec) {
                units.append(current)
                current = []
                currentHasSlice = false
            }
            current.append(nal)
            currentHasSlice = currentHasSlice || isSlice
        }
        if !current.isEmpty {
            units.append(current)
        }

        return units.enumerated().map { index, nals in
            var payload = Data()
            for nal in nals {
                payload.append(contentsOf: [0, 0, 0, 1])
                payload.append(nal)
            }
            return VideoAccessUnit(
                ptsMicroseconds: UInt64(index) * 1_000_000 / UInt64(fps),
                isKeyframe: nals.contains { nal in
                    nal.first.map { isKeyframe($0, codec: codec) } ?? false
                },
                data: payload
            )
        }
    }

    private static func isSlice(_ type: UInt8, codec: VideoCodec) -> Bool {
        switch codec {
        case .h264: return (1...5).contains(type)
        case .hevc: return type < 32
        case .av1: return false
        }
    }

    private static func isParameterSet(_ type: UInt8, codec: VideoCodec) -> Bool {
        return codec.parameterSetTypes.contains(type)
    }

    private static func isKeyframe(_ byte: UInt8, codec: VideoCodec) -> Bool {
        let type = codec.nalType(byte)
        switch codec {
        case .h264: return type == 5
        // IDR_W_RADL, IDR_N_LP, CRA.
        case .hevc: return (16...21).contains(type)
        case .av1: return false
        }
    }
}
