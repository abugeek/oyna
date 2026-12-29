#pragma once

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <optional>
#include <utility>
#include <vector>

namespace oyna {

struct Frame {
    std::vector<uint8_t> data;
    uint64_t pts_us = 0;
    bool keyframe = false;
    std::chrono::steady_clock::time_point arrived;
};

struct DecoderSettings {
    int codec;
    int width;
    int height;
    int fps;
};

// Protected by the presenter's mutex. The reset boundary is the caller's
// request, even if the render thread is still activating the previous MFT.
class DecoderQueue {
public:
    void reset() {
        frames.clear();
        gap = false;
        request = false;
        reset_pending = true;
    }

    void configure(DecoderSettings settings) {
        reset();
        pending = settings;
    }

    bool ready() const { return reset_pending || !frames.empty(); }
    std::size_t size() const { return frames.size(); }

    // Keep the decodable prefix during a slow hardware open. After a gap,
    // only a new IDR can safely resume the stream.
    bool push(Frame frame) {
        if (gap || frames.size() >= 8) {
            if (!frame.keyframe) {
                if (!gap) request = true;
                gap = true;
                return false;
            }
            frames.clear();
            gap = false;
            request = false;
        }
        frames.push_back(std::move(frame));
        return true;
    }

    // Decoding an older queued IDR must not cancel a later gap request.
    bool takeGapRequest() { return std::exchange(request, false); }

    void skipDeltas() {
        while (!frames.empty() && !frames.front().keyframe) frames.pop_front();
    }

    struct Work {
        bool reset;
        std::optional<DecoderSettings> settings;
        Frame frame;
    };

    Work take() {
        Work work{std::exchange(reset_pending, false), std::exchange(pending, std::nullopt), {}};
        if (!frames.empty()) {
            work.frame = std::move(frames.front());
            frames.pop_front();
        }
        return work;
    }

private:
    std::deque<Frame> frames;
    bool gap = false;
    bool request = false;
    bool reset_pending = false;
    std::optional<DecoderSettings> pending;
};

} // namespace oyna
