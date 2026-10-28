// Console tests for the pure Windows native video helpers.
//
// Build and run with tests/run-tests.ps1 (MSVC, /W4 /WX /permissive- and
// AddressSanitizer). The harness covers:
//   * CPP-01: StreamConfig publication is a single consistent value, even when
//     one thread keeps publishing while readers snapshot.
//   * CPP-04: frame length and PTS validation before narrowing/multiplying.

#include "../OrchardNativeVideoWindowsSupport.h"

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <limits>
#include <thread>
#include <vector>

namespace
{

int g_failures = 0;

void Check(bool condition, const char* expression, int line)
{
    if (!condition)
    {
        std::fprintf(stderr, "FAIL line %d: %s\n", line, expression);
        ++g_failures;
    }
}

#define CHECK(expression) Check((expression), #expression, __LINE__)

void TestCreateConfig()
{
    const ovwin::StreamConfig defaults = ovwin::CreateConfig(0, 0, 0, 0);
    CHECK(defaults.codec == 2);
    CHECK(defaults.stream_width == 1920);
    CHECK(defaults.stream_height == 1080);
    CHECK(defaults.fps == 120);

    const ovwin::StreamConfig requested = ovwin::CreateConfig(3, 1280, 720, 60);
    CHECK(requested.codec == 3);
    CHECK(requested.stream_width == 1280);
    CHECK(requested.stream_height == 720);
    CHECK(requested.fps == 60);

    const ovwin::StreamConfig clamped = ovwin::CreateConfig(9, 1000000, 1000000, 1000000);
    CHECK(clamped.codec == 2);
    CHECK(clamped.stream_width == ovwin::kMaxStreamDimension);
    CHECK(clamped.stream_height == ovwin::kMaxStreamDimension);
    CHECK(clamped.fps == ovwin::kMaxFps);
}

void TestReconfigure()
{
    ovwin::StreamConfig config = ovwin::CreateConfig(1, 1920, 1080, 60);

    // Zero/unknown values keep the current field.
    const ovwin::StreamConfig unchanged = ovwin::Reconfigure(config, 0, 0, 0, 0);
    CHECK(unchanged.codec == 1);
    CHECK(unchanged.stream_width == 1920);
    CHECK(unchanged.stream_height == 1080);
    CHECK(unchanged.fps == 60);

    const ovwin::StreamConfig changed = ovwin::Reconfigure(config, 3, 2560, 1440, 90);
    CHECK(changed.codec == 3);
    CHECK(changed.stream_width == 2560);
    CHECK(changed.stream_height == 1440);
    CHECK(changed.fps == 90);
}

void TestFrameLength()
{
    CHECK(!ovwin::FrameLengthAllowed(0));
    CHECK(ovwin::FrameLengthAllowed(1));
    CHECK(ovwin::FrameLengthAllowed(ovwin::kMaxFrameBytes));
    CHECK(!ovwin::FrameLengthAllowed(ovwin::kMaxFrameBytes + 1));
    CHECK(!ovwin::FrameLengthAllowed(std::numeric_limits<std::size_t>::max()));
    CHECK(!ovwin::FrameLengthAllowed(
        static_cast<std::size_t>(std::numeric_limits<std::uint32_t>::max()) + 1));
}

void TestPtsConversion()
{
    std::int64_t value = -1;
    CHECK(ovwin::PtsUsToHundredNs(0, &value));
    CHECK(value == 0);
    CHECK(ovwin::PtsUsToHundredNs(1, &value));
    CHECK(value == 10);
    CHECK(ovwin::PtsUsToHundredNs(12'345'678, &value));
    CHECK(value == 123'456'780);

    constexpr std::uint64_t kMaxPtsUs =
        static_cast<std::uint64_t>(std::numeric_limits<std::int64_t>::max()) / 10;
    CHECK(ovwin::PtsUsToHundredNs(kMaxPtsUs, &value));
    CHECK(!ovwin::PtsUsToHundredNs(kMaxPtsUs + 1, &value));
    CHECK(!ovwin::PtsUsToHundredNs(std::numeric_limits<std::uint64_t>::max(), &value));
    CHECK(!ovwin::PtsUsToHundredNs(0, nullptr));
}

void TestConfigPublication()
{
    ovwin::ConfigStore store;
    std::uint64_t generation = 0;
    CHECK(store.Snapshot(&generation).stream_width == 0);
    CHECK(generation == 0);

    ovwin::StreamConfig first;
    first.codec = 1;
    first.stream_width = 640;
    first.stream_height = 480;
    first.fps = 30;
    const std::uint64_t first_generation = store.Publish(first);
    CHECK(first_generation == 1);

    ovwin::StreamConfig second;
    second.codec = 2;
    second.stream_width = 2560;
    second.stream_height = 1440;
    second.fps = 120;
    const std::uint64_t second_generation = store.Publish(second);
    CHECK(second_generation > first_generation);

    const ovwin::StreamConfig snapshot = store.Snapshot(&generation);
    CHECK(snapshot.stream_width == 2560);
    CHECK(snapshot.stream_height == 1440);
    CHECK(generation == second_generation);

    // A stream-size update keeps codec/fps from the last publish.
    const std::uint64_t size_generation = store.PublishStreamSize(1920, 1080);
    const ovwin::StreamConfig resized = store.Snapshot(&generation);
    CHECK(resized.codec == 2);
    CHECK(resized.fps == 120);
    CHECK(resized.stream_width == 1920);
    CHECK(resized.stream_height == 1080);
    CHECK(generation == size_generation);
}

void TestConcurrentConfigReads()
{
    ovwin::ConfigStore store;
    constexpr int kWriterIterations = 200000;
    constexpr int kReaderCount = 4;

    ovwin::StreamConfig a;
    a.stream_width = 640;
    a.stream_height = 480;
    ovwin::StreamConfig b;
    b.stream_width = 1280;
    b.stream_height = 720;
    ovwin::StreamConfig c;
    c.stream_width = 1920;
    c.stream_height = 1080;
    store.Publish(a);

    std::atomic<bool> done{false};
    std::atomic<int> bad_reads{0};
    std::vector<std::thread> readers;
    readers.reserve(kReaderCount);
    for (int index = 0; index < kReaderCount; ++index)
    {
        readers.emplace_back(
            [&store, &done, &bad_reads]
            {
                while (!done.load(std::memory_order_acquire))
                {
                    const ovwin::StreamConfig value = store.Snapshot();
                    const bool known_pair =
                        (value.stream_width == 640 && value.stream_height == 480) ||
                        (value.stream_width == 1280 && value.stream_height == 720) ||
                        (value.stream_width == 1920 && value.stream_height == 1080);
                    if (!known_pair)
                    {
                        bad_reads.fetch_add(1, std::memory_order_relaxed);
                    }
                }
            });
    }

    for (int iteration = 0; iteration < kWriterIterations; ++iteration)
    {
        switch (iteration % 3)
        {
        case 0:
            store.Publish(a);
            break;
        case 1:
            store.Publish(b);
            break;
        default:
            store.Publish(c);
            break;
        }
    }
    done.store(true, std::memory_order_release);
    for (std::thread& reader : readers)
    {
        reader.join();
    }
    CHECK(bad_reads.load() == 0);
    store.Publish(c);
    CHECK(store.Snapshot().stream_width == 1920);
    CHECK(store.Snapshot().stream_height == 1080);
}

} // namespace

int main()
{
    TestCreateConfig();
    TestReconfigure();
    TestFrameLength();
    TestPtsConversion();
    TestConfigPublication();
    TestConcurrentConfigReads();

    if (g_failures != 0)
    {
        std::fprintf(stderr, "%d check(s) failed\n", g_failures);
        return 1;
    }
    std::printf("native video Windows support tests passed\n");
    return 0;
}
