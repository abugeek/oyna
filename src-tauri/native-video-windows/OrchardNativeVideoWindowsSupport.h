// Pure helpers shared by the Windows native video presenter and its test
// harness.
//
// Everything here is independent of Win32, COM, and Media Foundation so that
// `tests/native_video_windows_test.cpp` can build and run it under
// AddressSanitizer without creating a window or a decoder.
//
// WS-07 findings covered here:
//   * CPP-01: StreamConfig is published as one value under a mutex with a
//     generation counter, so a reader can never observe a new width combined
//     with an old height.
//   * CPP-04: frame lengths and PTS values crossing the FFI boundary are
//     checked before they are narrowed or multiplied.

#ifndef ORCHARD_NATIVE_VIDEO_WINDOWS_SUPPORT_H
#define ORCHARD_NATIVE_VIDEO_WINDOWS_SUPPORT_H

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <mutex>

namespace ovwin {

// Upper bound for one encoded frame crossing the FFI boundary. Frames larger
// than this are rejected instead of allocated: 64 MiB is far above any legal
// 4K frame and still well below DWORD_MAX.
inline constexpr std::size_t kMaxFrameBytes = 64u * 1024u * 1024u;

// Sanity bounds for values that configure() and create() receive from Rust.
inline constexpr int kMaxStreamDimension = 16384;
inline constexpr int kMaxFps = 1000;
inline constexpr int kMaxWindowExtent = 16384;

// Decode queue bound. When full, push() drops the oldest frame and asks the
// decoder for a keyframe; see OrchardNativeVideoWindows.cpp.
inline constexpr std::size_t kMaxQueuedFrames = 8;

struct StreamConfig {
    int codec = 2;
    int stream_width = 0;
    int stream_height = 0;
    int fps = 120;
};

inline int SanitizeCodec(int codec) {
    return codec >= 1 && codec <= 3 ? codec : 2;
}

inline int ClampDimension(int value) {
    return std::clamp(value, 1, kMaxStreamDimension);
}

inline int ClampFps(int value) {
    return std::clamp(value, 1, kMaxFps);
}

inline int ClampWindowExtent(int value) {
    return std::clamp(value, 2, kMaxWindowExtent);
}

inline int ClampWindowOrigin(int value) {
    return std::clamp(value, -kMaxWindowExtent, kMaxWindowExtent);
}

// Configuration used by create(). Non-positive sizes fall back to 1080p, which
// matches the old inline defaults.
inline StreamConfig CreateConfig(int codec, int stream_width, int stream_height, int fps) {
    StreamConfig config;
    config.codec = SanitizeCodec(codec);
    config.stream_width = stream_width > 0 ? ClampDimension(stream_width) : 1920;
    config.stream_height = stream_height > 0 ? ClampDimension(stream_height) : 1080;
    config.fps = fps > 0 ? ClampFps(fps) : 120;
    return config;
}

// Configuration used by configure(). Non-positive sizes and fps keep the
// current value; an unknown codec keeps the current codec too.
inline StreamConfig Reconfigure(const StreamConfig &current,
                                int codec,
                                int stream_width,
                                int stream_height,
                                int fps) {
    StreamConfig next = current;
    if (codec >= 1 && codec <= 3) {
        next.codec = codec;
    }
    if (stream_width > 0) {
        next.stream_width = ClampDimension(stream_width);
    }
    if (stream_height > 0) {
        next.stream_height = ClampDimension(stream_height);
    }
    if (fps > 0) {
        next.fps = ClampFps(fps);
    }
    return next;
}

// A frame must be non-empty, fit the DWORD size Media Foundation takes, and
// stay below the allocation bound.
inline bool FrameLengthAllowed(std::size_t length) {
    return length > 0 && length <= kMaxFrameBytes &&
           length <= static_cast<std::size_t>(std::numeric_limits<std::uint32_t>::max());
}

// Encoded frame PTS is carried in microseconds and Media Foundation wants
// 100-ns units. Reject values whose multiplication would overflow LONGLONG.
inline bool PtsUsToHundredNs(std::uint64_t pts_us, std::int64_t *out) {
    constexpr std::uint64_t kMaxPtsUs =
        static_cast<std::uint64_t>(std::numeric_limits<std::int64_t>::max()) / 10;
    if (out == nullptr || pts_us > kMaxPtsUs) {
        return false;
    }
    *out = static_cast<std::int64_t>(pts_us) * 10;
    return true;
}

// Publishes StreamConfig values atomically with respect to readers, and tags
// each publication with a monotonically increasing generation. The decode
// thread snapshots when the generation it last saw changes.
class ConfigStore {
public:
    ConfigStore() = default;
    ConfigStore(const ConfigStore &) = delete;
    ConfigStore &operator=(const ConfigStore &) = delete;

    StreamConfig Snapshot(std::uint64_t *generation = nullptr) const {
        const std::lock_guard<std::mutex> lock(mutex_);
        if (generation != nullptr) {
            *generation = generation_;
        }
        return config_;
    }

    std::uint64_t Publish(const StreamConfig &config) {
        const std::lock_guard<std::mutex> lock(mutex_);
        config_ = config;
        return ++generation_;
    }

    // The decoder discovers the real frame size after a stream change. Keep
    // codec/fps from the last publisher and update only the size.
    std::uint64_t PublishStreamSize(int width, int height) {
        const std::lock_guard<std::mutex> lock(mutex_);
        config_.stream_width = width;
        config_.stream_height = height;
        return ++generation_;
    }

private:
    mutable std::mutex mutex_;
    StreamConfig config_;
    std::uint64_t generation_ = 0;
};

} // namespace ovwin

#endif // ORCHARD_NATIVE_VIDEO_WINDOWS_SUPPORT_H
