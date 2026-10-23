import Foundation

struct ReplayClip {
    let frames: [(Bool, Data)]

    init(path: String) throws {
        let data = try Data(contentsOf: URL(fileURLWithPath: path))
        var frames: [(Bool, Data)] = []
        var offset = 0
        while offset + 5 <= data.count {
            let length = data[offset..<offset + 4].reduce(0) { ($0 << 8) | Int($1) }
            guard length > 1, length <= 16 * 1024 * 1024, offset + 4 + length <= data.count else {
                throw HostError.unsupported("truncated replay clip")
            }
            frames.append((data[offset + 4] != 0, data.subdata(in: (offset + 5)..<(offset + 4 + length))))
            offset += 4 + length
        }
        guard offset == data.count, frames.first?.0 == true else { throw HostError.unsupported("replay must start at a keyframe") }
        self.frames = frames
    }
}
