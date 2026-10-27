// Non-GUI harness for OrchardNativeVideo.mm (WS-07 / CPP-03, CPP-04).
//
// The production translation unit is included so the test can build a
// handle without an NSWindow. Nothing here creates a window, an
// NSApplication, a display layer or a decoder, so it runs over SSH with the
// screen locked. The main queue is still exercised: a CFRunLoop on the main
// thread drains it exactly like the real app's run loop.
//
// Build and run:
//   src-tauri/native-video/tests/run-tests.sh            # plain
//   src-tauri/native-video/tests/run-tests.sh address    # ASan
//   src-tauri/native-video/tests/run-tests.sh thread     # TSan
//
// Tests:
//   TestAnnexBSplit          start-code splitting and NAL typing
//   TestConfigureSerialized  configure() must not race queue readers (TSan)
//   TestLifecycle            configure -> push -> reset -> stats -> destroy,
//                            repeated 1,000 times
//   TestDestroyWithPending   a main-queue block enqueued before destroy must
//                            not touch the freed handle (ASan)

#include "../OrchardNativeVideo.mm"

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <string>
#include <thread>
#include <vector>

namespace {

std::atomic<int> g_failures{0};

void Check(bool condition, const char *expression, const char *file, int line) {
    if (condition) {
        return;
    }
    std::fprintf(stderr, "FAIL %s:%d: %s\n", file, line, expression);
    g_failures.fetch_add(1);
}

#define ORCHARD_CHECK(expression) Check((expression), #expression, __FILE__, __LINE__)

} // namespace

static void OrchardTestLog(const char *message) {
    (void)message;
}

namespace {

// Runs the main CFRunLoop for `seconds`, which drains the main dispatch queue.
void DrainMainQueue(double seconds) {
    const CFAbsoluteTime deadline = CFAbsoluteTimeGetCurrent() + seconds;
    do {
        CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.005, false);
    } while (CFAbsoluteTimeGetCurrent() < deadline);
}

// A handle with a queue and state but no window, view or display layer. This
// is the same object orchard_native_video_create() builds, minus AppKit.
OrchardVideoHandle *MakeHandle() {
    auto *handle = new OrchardVideoHandle();
    handle->queue =
        dispatch_queue_create("dev.orchardpane.native-video.test", DISPATCH_QUEUE_SERIAL);
    return handle;
}

void TestAnnexBSplit() {
    const uint8_t bytes[] = {
        0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1e, 0x00, 0x00, 0x00, 0x01,
        0x68, 0xce, 0x3c, 0x80, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
    };
    NSData *data = [NSData dataWithBytes:bytes length:sizeof(bytes)];
    const std::vector<NSData *> units = OrchardSplitAnnexB(data);
    ORCHARD_CHECK(units.size() == 3);
    if (units.size() == 3) {
        ORCHARD_CHECK(units[0].length == 5);
        ORCHARD_CHECK(OrchardH264NalType(units[0]) == 7);
        ORCHARD_CHECK(units[1].length == 4);
        ORCHARD_CHECK(OrchardH264NalType(units[1]) == 8);
        ORCHARD_CHECK(units[2].length == 3);
        ORCHARD_CHECK(OrchardH264NalType(units[2]) == 5);
    }
    ORCHARD_CHECK(OrchardSplitAnnexB([NSData data]).empty());
    ORCHARD_CHECK(OrchardSplitAnnexB(nil).empty());
}

void TestAccessUnitValidation() {
    const uint8_t byte = 0x65;
    ORCHARD_CHECK(!OrchardValidateAccessUnit(nullptr, 0));
    ORCHARD_CHECK(!OrchardValidateAccessUnit(nullptr, 1));
    ORCHARD_CHECK(!OrchardValidateAccessUnit(&byte, 0));
    ORCHARD_CHECK(OrchardValidateAccessUnit(&byte, 1));
    ORCHARD_CHECK(OrchardValidateAccessUnit(&byte, OrchardMaxAccessUnitBytes));
    ORCHARD_CHECK(!OrchardValidateAccessUnit(&byte, OrchardMaxAccessUnitBytes + 1));

    ORCHARD_CHECK(OrchardValidatePts(0));
    ORCHARD_CHECK(OrchardValidatePts(1));
    ORCHARD_CHECK(OrchardValidatePts(static_cast<uint64_t>(INT64_MAX)));
    ORCHARD_CHECK(!OrchardValidatePts(static_cast<uint64_t>(INT64_MAX) + 1));
    ORCHARD_CHECK(!OrchardValidatePts(UINT64_MAX));
}

void TestPushRejectsInvalidInput() {
    OrchardVideoHandle *handle = MakeHandle();
    const uint8_t byte = 0x65;
    // Null, empty, oversized and overflowing-PTS inputs are all rejected
    // before a block reaches the queue.
    orchard_native_video_push(handle, nullptr, 1, 0, 1);
    orchard_native_video_push(handle, &byte, 0, 0, 1);
    orchard_native_video_push(handle, &byte, OrchardMaxAccessUnitBytes + 1, 0, 1);
    orchard_native_video_push(handle, &byte, 1, UINT64_MAX, 1);
    orchard_native_video_push(handle, &byte, 1, 0, 1);

    std::atomic<bool> done{false};
    std::thread worker([&] {
        uint64_t frames = 0;
        uint64_t keyframes = 0;
        uint64_t failures = 0;
        int status = 0;
        int ready = 0;
        orchard_native_video_stats(handle, &frames, &keyframes, &failures, &status, &ready);
        ORCHARD_CHECK(frames == 0);
        orchard_native_video_destroy(handle);
        done.store(true);
    });
    while (!done.load()) {
        DrainMainQueue(0.005);
    }
    worker.join();
}

struct ConfigSnapshot {
    int codec = 0;
    int width = 0;
    int height = 0;
    int fps = 0;
};

ConfigSnapshot SnapshotConfig(OrchardVideoHandle *handle) {
    __block ConfigSnapshot snapshot;
    dispatch_sync(handle->queue, ^{
        snapshot.codec = handle->state->codec;
        snapshot.width = handle->state->streamWidth;
        snapshot.height = handle->state->streamHeight;
        snapshot.fps = handle->state->fps;
    });
    return snapshot;
}

bool IsPublishedConfig(const ConfigSnapshot &snapshot) {
    // The writer cycles through these tuples; a torn read would mix fields.
    if (snapshot.codec < 1 || snapshot.codec > 3) {
        return false;
    }
    if (snapshot.fps != 24 && snapshot.fps != 60 && snapshot.fps != 120) {
        return false;
    }
    switch (snapshot.codec) {
        case 1:
            return snapshot.width == 640 && snapshot.height == 360;
        case 2:
            return snapshot.width == 1280 && snapshot.height == 720;
        default:
            return snapshot.width == 1920 && snapshot.height == 1080;
    }
}

void TestConfigureSerialized() {
    OrchardVideoHandle *handle = MakeHandle();
    std::atomic<bool> stop{false};
    std::atomic<int> torn{0};

    std::thread writer([&] {
        for (int index = 0; index < 20000; index++) {
            switch (index % 3) {
                case 0:
                    orchard_native_video_configure(handle, 1, 640, 360, 24);
                    break;
                case 1:
                    orchard_native_video_configure(handle, 2, 1280, 720, 60);
                    break;
                default:
                    orchard_native_video_configure(handle, 3, 1920, 1080, 120);
                    break;
            }
        }
        stop.store(true);
    });

    std::thread reader([&] {
        while (!stop.load()) {
            const ConfigSnapshot snapshot = SnapshotConfig(handle);
            if (!IsPublishedConfig(snapshot)) {
                torn.fetch_add(1);
                std::fprintf(stderr, "torn config: codec=%d %dx%d@%d\n", snapshot.codec,
                             snapshot.width, snapshot.height, snapshot.fps);
            }
        }
    });

    writer.join();
    reader.join();
    ORCHARD_CHECK(torn.load() == 0);
    orchard_native_video_destroy(handle);
}

void TestLifecycle() {
    const uint8_t payload[256] = {0};
    for (int iteration = 0; iteration < 1000; iteration++) {
        OrchardVideoHandle *handle = MakeHandle();
        std::atomic<bool> done{false};
        std::thread worker([&] {
            orchard_native_video_configure(handle, (iteration % 3) + 1, 640, 360, 60);
            orchard_native_video_push(handle, payload, sizeof(payload), 1000, 1);
            orchard_native_video_reset(handle);
            uint64_t frames = 0;
            uint64_t keyframes = 0;
            uint64_t failures = 0;
            int status = 0;
            int ready = 0;
            orchard_native_video_stats(handle, &frames, &keyframes, &failures, &status, &ready);
            ORCHARD_CHECK(frames == 0); // no layer, so nothing is enqueued
            orchard_native_video_destroy(handle);
            done.store(true);
        });
        while (!done.load()) {
            DrainMainQueue(0.005);
        }
        worker.join();
        DrainMainQueue(0.002);
    }
    ORCHARD_CHECK(true);
}

void TestDestroyWithPendingMainQueueBlocks() {
    // A background thread enqueues main-queue work, then destroy runs on the
    // main thread without draining. Blocks already queued must not touch the
    // freed handle. With a raw `handle` capture this is a use-after-free that
    // ASan reports; the shared state makes them no-ops.
    for (int iteration = 0; iteration < 200; iteration++) {
        OrchardVideoHandle *handle = MakeHandle();
        std::thread worker([&] {
            for (int call = 0; call < 4; call++) {
                orchard_native_video_set_frame(handle, 0, 0, 320, 180);
                orchard_native_video_set_visible(handle, call % 2);
            }
        });
        worker.join();
        // Main thread: no run loop, so every block above is still queued.
        orchard_native_video_destroy(handle);
        DrainMainQueue(0.02);
    }
    ORCHARD_CHECK(true);
}

} // namespace

int main() {
    @autoreleasepool {
        orchard_native_video_set_log_fn(OrchardTestLog);
        TestAnnexBSplit();
        TestAccessUnitValidation();
        TestPushRejectsInvalidInput();
        TestLifecycle();
        TestDestroyWithPendingMainQueueBlocks();
        TestConfigureSerialized();
    }
    if (g_failures.load() != 0) {
        std::fprintf(stderr, "native video macOS tests: %d failure(s)\n", g_failures.load());
        return EXIT_FAILURE;
    }
    std::printf("native video macOS tests passed\n");
    return EXIT_SUCCESS;
}
