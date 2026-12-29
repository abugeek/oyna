// Portable C++17 tests, no Windows SDK or GPU required.
#include "../native/DecoderQueue.h"
#include <cassert>

using oyna::DecoderQueue;
using oyna::Frame;

int main() {
    DecoderQueue queue;
    assert(!queue.ready());
    assert(queue.push(Frame{{1}, 10, true, {}}));
    queue.configure({1, 1920, 1080, 60});
    queue.configure({2, 1280, 720, 30});
    queue.reset();
    assert(queue.ready());
    // The IDR arrived after the request but before the worker woke up.
    assert(queue.push(Frame{{2}, 20, true, {}}));
    auto work = queue.take();
    assert(work.reset && work.settings && work.settings->codec == 2);
    assert(work.frame.pts_us == 20 && work.frame.keyframe);
    assert(!queue.ready());

    // Slow hardware open. Never evict the only IDR to make room for deltas.
    for (uint64_t i = 0; i < 8; ++i) {
        assert(queue.push(Frame{{1}, i, i == 0, {}}));
    }
    assert(!queue.push(Frame{{1}, 8, false, {}}));
    assert(queue.size() == 8);
    work = queue.take();
    assert(!work.reset && !work.settings && work.frame.keyframe);
    assert(queue.takeGapRequest());
    assert(!queue.push(Frame{{1}, 9, false, {}}));
    assert(!queue.takeGapRequest());
    assert(queue.push(Frame{{1}, 10, true, {}}));
    assert(queue.size() == 1);
    assert(queue.take().frame.pts_us == 10);
    assert(queue.push(Frame{{1}, 11, false, {}}));
    assert(queue.push(Frame{{1}, 12, true, {}}));
    queue.skipDeltas();
    assert(queue.take().frame.pts_us == 12);
    queue.reset();
    work = queue.take();
    assert(work.reset && !work.settings && work.frame.data.empty());
    assert(!queue.ready());
}
