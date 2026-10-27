// Native macOS video surface for OrchardPane.
//
// This file is compiled as Objective-C++ and exposes a narrow C ABI. Rust owns
// the transport and hands complete H.264/HEVC Annex-B access units or AV1 OBU
// temporal units to `orchard_native_video_push`; this layer owns the AppKit
// view and AVSampleBufferDisplayLayer that presents them.
//
// The view is added above the WKWebView and returns nil from -hitTest:, so all
// mouse, wheel, keyboard, and pointer-lock input continues to reach the React
// UI underneath while the video itself is composited by AVFoundation.
//
// Threads and queues
// ------------------
// | Thread / queue            | What runs there                                      |
// | ------------------------- | ---------------------------------------------------- |
// | Tauri IPC / Tauri tasks   | Every extern "C" entry point except the main-thread  |
// |                           | fast paths. Owns nothing and retains nothing.        |
// | handle->queue (serial)    | push, reset and configure. The only writer of the    |
// |                           | decoder state (format, probe, codec, size, fps).     |
// | main queue (AppKit)       | set_frame, set_visible, reset's layer flush. The     |
// |                           | only writer of view/layer geometry (destroy clears   |
// |                           | them here too).                                      |
// | VideoToolbox callback     | OrchardProbeFrame's output handler. Reads the probe  |
// |                           | fields the queue wrote before decoding the frame.    |
//
// Field ownership
// ---------------
// `OrchardVideoState` lives in a std::shared_ptr. Every block that can run
// after its entry point returns captures that shared_ptr and checks `alive`
// before touching a field, so a queued main-queue block can never reach a
// freed handle.
//
// | Field                      | Written by                    | Read by                 |
// | -------------------------- | ----------------------------- | ----------------------- |
// | alive                      | destroy (any thread)          | every async block       |
// | view                       | create (main), destroy (main) | main queue              |
// | layer                      | create (main), destroy (main) | main queue + queue      |
// | format                     | queue                         | queue                   |
// | av1cRecord                 | queue                         | queue, probe setup      |
// | probe                      | queue                         | queue, VT callback      |
// | probeEnabled               | create (before publication)   | queue                   |
// | probeFrames/probeLastMean/ |
// |   probeSaved               | queue, VT callback            | queue, VT callback      |
// | codec/fps/streamWidth/     |                               |                         |
// |   streamHeight             | queue (configure)             | queue                   |
// | failAfterFrames            | create (before publication)   | queue                   |
// | frames/keyframes/failures/ |                               |                         |
// |   lastStatus/ready         | queue (atomics)               | any thread (stats)      |
// | lastLog                    | queue                         | queue                   |
// | handle->queue              | create, destroy               | entry points (one read) |
//
// destroy() sets `alive` false, drains handle->queue, then removes the view and
// layer on the main queue. Blocks already queued on the main queue then see
// `alive == false` and return without touching AppKit. The caller must not race
// any other entry point against destroy(); that contract is unchanged.

#import <AppKit/AppKit.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreMedia/CoreMedia.h>
#import <CoreVideo/CoreVideo.h>
#import <QuartzCore/QuartzCore.h>
#import <VideoToolbox/VideoToolbox.h>

#include <arpa/inet.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <cstdint>
#include <cstring>
#include <dlfcn.h>
#include <limits>
#include <memory>
#include <unistd.h>
#include <vector>

using OrchardLogFn = void (*)(const char *);

// The Rust side installs this once, before the first surface is created, and
// the native queues read it from then on. A function-local static keeps the
// publication out of the global namespace and the atomic makes the one-time
// write visible to every queue.
static std::atomic<OrchardLogFn> &OrchardLogHook() {
    static std::atomic<OrchardLogFn> hook{nullptr};
    return hook;
}

static void OrchardLog(NSString *format, ...) { // NOLINT(cert-dcl50-cpp): printf-style internal logging with an NSString format.
    OrchardLogFn logFn = OrchardLogHook().load(std::memory_order_acquire);
    if (logFn == nullptr) {
        return;
    }
    // va_start initialises `args`; an initialiser would be overwritten and is
    // not valid for va_list on every Apple ABI.
    va_list args; // NOLINT(cppcoreguidelines-init-variables)
    va_start(args, format);
    NSString *message = [[NSString alloc] initWithFormat:format arguments:args];
    va_end(args);
    logFn([message UTF8String]);
}

@interface OrchardPassThroughView : NSView
@property(strong, nonatomic) AVSampleBufferDisplayLayer *displayLayer;
@end

@implementation OrchardPassThroughView

// Display-only surface: every pointer and keyboard event must fall through to
// the WKWebView so the existing React input path and pointer lock stay intact.
- (NSView *)hitTest:(NSPoint)point {
    (void)point;
    return nil;
}

- (BOOL)acceptsFirstResponder {
    return NO;
}

- (BOOL)acceptsFirstMouse:(NSEvent *)event {
    (void)event;
    return NO;
}

@end

// All mutable state for one surface. Blocks capture a std::shared_ptr to this
// object, so the memory outlives the C handle they were created from.
struct OrchardVideoState {
    __strong OrchardPassThroughView *view = nil;
    __strong AVSampleBufferDisplayLayer *layer = nil;
    CMVideoFormatDescriptionRef format = nullptr;
    __strong NSData *av1cRecord = nil;
    VTDecompressionSessionRef probe = nullptr;
    bool probeEnabled = false;
    std::atomic<uint64_t> probeFrames{0};
    double probeLastMean = -1.0;
    bool probeSaved = false;
    int fps = 120;
    int codec = 2; // 1 = H.264, 2 = HEVC, 3 = AV1
    uint64_t failAfterFrames = 0;
    int streamWidth = 0;
    int streamHeight = 0;
    std::atomic<uint64_t> frames{0};
    std::atomic<uint64_t> keyframes{0};
    std::atomic<uint64_t> failures{0};
    std::atomic<int> lastStatus{0};
    std::atomic<int> ready{1};
    NSTimeInterval lastLog = 0;
    // Set by destroy() before it waits for the queue; every async block checks
    // it before touching AppKit or the decoder.
    std::atomic<bool> alive{true};

    OrchardVideoState() = default;
    OrchardVideoState(const OrchardVideoState &) = delete;
    OrchardVideoState &operator=(const OrchardVideoState &) = delete;
    OrchardVideoState(OrchardVideoState &&) = delete;
    OrchardVideoState &operator=(OrchardVideoState &&) = delete;

    ~OrchardVideoState() {
        if (probe != nullptr) {
            VTDecompressionSessionWaitForAsynchronousFrames(probe);
            VTDecompressionSessionInvalidate(probe);
            CFRelease(probe);
            probe = nullptr;
        }
        if (format != nullptr) {
            CFRelease(format);
            format = nullptr;
        }
    }
};

// The opaque C handle. Entry points copy the shared state and the queue out of
// it immediately; the handle itself is freed by destroy().
class OrchardVideoHandle {
public:
    std::shared_ptr<OrchardVideoState> state = std::make_shared<OrchardVideoState>();
    __strong dispatch_queue_t queue = nullptr;
};

// A snapshot of the two things an entry point needs. The strong queue reference
// keeps the dispatch queue alive for the duration of the call.
struct OrchardVideoRef {
    std::shared_ptr<OrchardVideoState> state;
    __strong dispatch_queue_t queue = nullptr;
};

static OrchardVideoRef OrchardAcquire(void *pointer) {
    OrchardVideoRef ref;
    auto *handle = static_cast<OrchardVideoHandle *>(pointer);
    if (handle != nullptr) {
        ref.state = handle->state;
        ref.queue = handle->queue;
    }
    return ref;
}

static std::vector<NSData *> OrchardSplitAnnexB(NSData *data) {
    std::vector<NSData *> units;
    const uint8_t *bytes = static_cast<const uint8_t *>(data.bytes);
    const NSUInteger length = data.length;
    // Start-code offsets, not payload offsets: the payload of a unit ends where
    // the next start code begins, otherwise the next 00 00 01 prefix is copied
    // into the NAL and corrupts it.
    std::vector<NSUInteger> starts;
    NSUInteger index = 0;
    while (index + 3 <= length) {
        if (bytes[index] == 0 && bytes[index + 1] == 0 && bytes[index + 2] == 1) {
            starts.push_back(index);
            index += 3;
        } else if (index + 4 <= length && bytes[index] == 0 && bytes[index + 1] == 0 &&
                   bytes[index + 2] == 0 && bytes[index + 3] == 1) {
            starts.push_back(index);
            index += 4;
        } else {
            index += 1;
        }
    }
    for (size_t unit = 0; unit < starts.size(); unit++) {
        const NSUInteger marker = starts[unit];
        const NSUInteger start =
            marker + (bytes[marker + 2] == 1 ? 3 : 4);
        const NSUInteger next = unit + 1 < starts.size() ? starts[unit + 1] : length;
        if (next <= start) {
            continue;
        }
        NSUInteger end = next;
        while (end > start && bytes[end - 1] == 0) {
            end -= 1;
        }
        if (end <= start) {
            continue;
        }
        units.push_back([data subdataWithRange:NSMakeRange(start, end - start)]);
    }
    return units;
}

static uint8_t OrchardNalType(NSData *unit) {
    if (unit.length == 0) {
        return 0;
    }
    const uint8_t *bytes = static_cast<const uint8_t *>(unit.bytes);
    // The layer is configured with the codec in OrchardVideoHandle; this helper
    // returns the HEVC interpretation (7-bit type). Callers that need H.264 use
    // OrchardH264NalType.
    return static_cast<uint8_t>((bytes[0] >> 1) & 0x3f);
}

static uint8_t OrchardH264NalType(NSData *unit) {
    if (unit.length == 0) {
        return 0;
    }
    const uint8_t *bytes = static_cast<const uint8_t *>(unit.bytes);
    return static_cast<uint8_t>(bytes[0] & 0x1f);
}

static uint8_t OrchardNalTypeForCodec(NSData *unit, int codec) {
    if (codec == 1) {
        return OrchardH264NalType(unit);
    }
    if (codec == 3) {
        return 0; // AV1 uses OBUs, not NAL units.
    }
    return OrchardNalType(unit);
}

static NSString *OrchardCodecName(int codec) {
    switch (codec) {
        case 1:
            return @"H.264";
        case 2:
            return @"HEVC";
        case 3:
            return @"AV1";
        default:
            return @"unknown";
    }
}

namespace {

struct OrchardAv1Obu {
    uint8_t type = 0;
    NSUInteger start = 0;
    NSUInteger end = 0;
};

bool OrchardAv1ReadLeb128(const uint8_t *bytes, NSUInteger length, NSUInteger *offset,
                          NSUInteger *value) {
    NSUInteger result = 0;
    for (NSUInteger index = 0; index < 8; index++) {
        if (*offset >= length) {
            return false;
        }
        const uint8_t byte = bytes[(*offset)++];
        result |= static_cast<NSUInteger>(byte & 0x7F) << (index * 7);
        if ((byte & 0x80) == 0) {
            *value = result;
            return true;
        }
    }
    return false;
}

std::vector<OrchardAv1Obu> OrchardAv1SplitObus(NSData *data) {
    std::vector<OrchardAv1Obu> obus;
    const uint8_t *bytes = static_cast<const uint8_t *>(data.bytes);
    const NSUInteger length = data.length;
    NSUInteger offset = 0;
    while (offset < length) {
        const uint8_t header = bytes[offset];
        if ((header & 0x80) != 0) {
            return {};
        }
        OrchardAv1Obu obu;
        obu.type = static_cast<uint8_t>((header >> 3) & 0x0F);
        obu.start = offset;
        NSUInteger cursor = offset + 1 + ((header & 0x04) != 0 ? 1 : 0);
        if (cursor > length) {
            return {};
        }
        if ((header & 0x02) != 0) {
            NSUInteger size = 0;
            if (!OrchardAv1ReadLeb128(bytes, length, &cursor, &size) ||
                size > length - cursor) {
                return {};
            }
            obu.end = cursor + size;
        } else {
            obu.end = length;
        }
        obus.push_back(obu);
        offset = obu.end;
    }
    return obus;
}

NSData *OrchardAv1SequenceHeader(NSData *data) {
    const std::vector<OrchardAv1Obu> obus = OrchardAv1SplitObus(data);
    for (const OrchardAv1Obu &obu : obus) {
        if (obu.type == 1) {
            return [data subdataWithRange:NSMakeRange(obu.start, obu.end - obu.start)];
        }
    }
    return nil;
}

struct OrchardAv1Parameters {
    uint8_t profile = 0;
    uint8_t level = 0;
    uint8_t tier = 0;
    bool highBitDepth = false;
    bool twelveBit = false;
    bool monochrome = false;
    bool chromaSubsamplingX = false;
    bool chromaSubsamplingY = false;
    uint8_t chromaSamplePosition = 0;
};

struct OrchardBitReader {
    const uint8_t *bytes = nullptr;
    NSUInteger bitLength = 0;
    NSUInteger bitOffset = 0;

    bool read(NSUInteger count, uint32_t *value) {
        if (count > 32 || bitOffset + count > bitLength) {
            return false;
        }
        uint32_t result = 0;
        for (NSUInteger index = 0; index < count; index++) {
            const NSUInteger byteIndex = bitOffset >> 3;
            const NSUInteger bitIndex = 7 - (bitOffset & 7);
            result = (result << 1) | ((bytes[byteIndex] >> bitIndex) & 1U);
            bitOffset++;
        }
        *value = result;
        return true;
    }

    bool skip(NSUInteger count) {
        if (bitOffset + count > bitLength) {
            return false;
        }
        bitOffset += count;
        return true;
    }

    bool skipUvlc() {
        NSUInteger zeros = 0;
        while (zeros < 32) {
            uint32_t bit = 0;
            if (!read(1, &bit)) {
                return false;
            }
            if (bit != 0) {
                break;
            }
            zeros++;
        }
        if (zeros >= 32) {
            return false;
        }
        return skip(zeros);
    }
};

bool OrchardAv1Payload(NSData *sequenceHeader, NSUInteger *payloadStart, NSUInteger *payloadSize) {
    const uint8_t *bytes = static_cast<const uint8_t *>(sequenceHeader.bytes);
    const NSUInteger length = sequenceHeader.length;
    if (length == 0 || (bytes[0] & 0x80) != 0) {
        return false;
    }
    const uint8_t header = bytes[0];
    NSUInteger offset = 1 + ((header & 0x04) != 0 ? 1 : 0);
    if (offset >= length) {
        return false;
    }
    if ((header & 0x02) != 0) {
        NSUInteger size = 0;
        if (!OrchardAv1ReadLeb128(bytes, length, &offset, &size) || size > length - offset) {
            return false;
        }
        *payloadStart = offset;
        *payloadSize = size;
        return true;
    }
    *payloadStart = offset;
    *payloadSize = length - offset;
    return true;
}

bool OrchardAv1ParseSequence(NSData *sequenceHeader, OrchardAv1Parameters *parameters) {
    NSUInteger payloadStart = 0;
    NSUInteger payloadSize = 0;
    if (!OrchardAv1Payload(sequenceHeader, &payloadStart, &payloadSize)) {
        return false;
    }
    OrchardBitReader reader;
    reader.bytes = static_cast<const uint8_t *>(sequenceHeader.bytes) + payloadStart;
    reader.bitLength = payloadSize * 8;

    uint32_t profile = 0;
    uint32_t ignored = 0;
    uint32_t reduced = 0;
    if (!reader.read(3, &profile) || !reader.read(1, &ignored) ||
        !reader.read(1, &reduced)) {
        return false;
    }
    parameters->profile = static_cast<uint8_t>(profile);

    if (reduced != 0) {
        uint32_t level = 0;
        if (!reader.read(5, &level)) {
            return false;
        }
        parameters->level = static_cast<uint8_t>(level);
        parameters->tier = 0;
    } else {
        bool decoderModelInfo = false;
        NSUInteger bufferDelayLengthMinusOne = 0;
        uint32_t timing = 0;
        if (!reader.read(1, &timing)) {
            return false;
        }
        if (timing != 0) {
            if (!reader.skip(32) || !reader.skip(32)) {
                return false;
            }
            uint32_t equalPictureInterval = 0;
            if (!reader.read(1, &equalPictureInterval)) {
                return false;
            }
            if (equalPictureInterval != 0 && !reader.skipUvlc()) {
                return false;
            }
            uint32_t present = 0;
            if (!reader.read(1, &present)) {
                return false;
            }
            decoderModelInfo = present != 0;
            if (decoderModelInfo) {
                uint32_t bufferLength = 0;
                if (!reader.read(5, &bufferLength) || !reader.skip(32) || !reader.skip(10)) {
                    return false;
                }
                bufferDelayLengthMinusOne = bufferLength;
            }
        }
        uint32_t initialDisplayDelay = 0;
        if (!reader.read(1, &initialDisplayDelay)) {
            return false;
        }
        uint32_t operatingPointsMinusOne = 0;
        if (!reader.read(5, &operatingPointsMinusOne)) {
            return false;
        }
        for (uint32_t index = 0; index <= operatingPointsMinusOne; index++) {
            uint32_t level = 0;
            if (!reader.skip(12) || !reader.read(5, &level)) {
                return false;
            }
            uint32_t tier = 0;
            if (level > 7 && !reader.read(1, &tier)) {
                return false;
            }
            if (decoderModelInfo) {
                uint32_t present = 0;
                if (!reader.read(1, &present)) {
                    return false;
                }
                if (present != 0 &&
                    (!reader.skip(bufferDelayLengthMinusOne + 1) ||
                     !reader.skip(bufferDelayLengthMinusOne + 1) || !reader.skip(1))) {
                    return false;
                }
            }
            if (initialDisplayDelay != 0) {
                uint32_t present = 0;
                if (!reader.read(1, &present)) {
                    return false;
                }
                if (present != 0 && !reader.skip(4)) {
                    return false;
                }
            }
            if (index == 0) {
                parameters->level = static_cast<uint8_t>(level);
                parameters->tier = static_cast<uint8_t>(tier);
            }
        }
    }

    uint32_t widthBits = 0;
    uint32_t heightBits = 0;
    if (!reader.read(4, &widthBits) || !reader.read(4, &heightBits) ||
        !reader.skip(widthBits + 1) || !reader.skip(heightBits + 1)) {
        return false;
    }
    if (reduced == 0) {
        uint32_t frameIds = 0;
        if (!reader.read(1, &frameIds)) {
            return false;
        }
        if (frameIds != 0 && !reader.skip(7)) {
            return false;
        }
    }
    if (!reader.skip(3)) {
        return false;
    }
    if (reduced == 0) {
        uint32_t orderHint = 0;
        if (!reader.skip(4) || !reader.read(1, &orderHint)) {
            return false;
        }
        if (orderHint != 0 && !reader.skip(2)) {
            return false;
        }
        uint32_t chooseScreenContentTools = 0;
        if (!reader.read(1, &chooseScreenContentTools)) {
            return false;
        }
        uint32_t forceScreenContentTools = 2;
        if (chooseScreenContentTools == 0 && !reader.read(1, &forceScreenContentTools)) {
            return false;
        }
        if (forceScreenContentTools != 0) {
            uint32_t chooseIntegerMv = 0;
            if (!reader.read(1, &chooseIntegerMv)) {
                return false;
            }
            if (chooseIntegerMv == 0) {
                uint32_t forceIntegerMv = 0;
                if (!reader.read(1, &forceIntegerMv)) {
                    return false;
                }
            }
        }
        if (orderHint != 0 && !reader.skip(3)) {
            return false;
        }
    }
    if (!reader.skip(3)) {
        return false;
    }

    uint32_t highBitDepth = 0;
    if (!reader.read(1, &highBitDepth)) {
        return false;
    }
    parameters->highBitDepth = highBitDepth != 0;
    uint32_t twelveBit = 0;
    if (parameters->profile == 2 && parameters->highBitDepth) {
        if (!reader.read(1, &twelveBit)) {
            return false;
        }
    }
    parameters->twelveBit = twelveBit != 0;
    uint32_t monochrome = 0;
    if (parameters->profile == 1) {
        monochrome = 0;
    } else if (!reader.read(1, &monochrome)) {
        return false;
    }
    parameters->monochrome = monochrome != 0;

    uint32_t colorDescription = 0;
    if (!reader.read(1, &colorDescription)) {
        return false;
    }
    uint32_t colorPrimaries = 0;
    uint32_t transferCharacteristics = 0;
    uint32_t matrixCoefficients = 0;
    if (colorDescription != 0) {
        if (!reader.read(8, &colorPrimaries) ||
            !reader.read(8, &transferCharacteristics) ||
            !reader.read(8, &matrixCoefficients)) {
            return false;
        }
    }

    if (parameters->monochrome) {
        if (!reader.skip(1)) {
            return false;
        }
        parameters->chromaSubsamplingX = true;
        parameters->chromaSubsamplingY = true;
        parameters->chromaSamplePosition = 0;
    } else if (colorDescription != 0 && colorPrimaries == 1 &&
               transferCharacteristics == 13 && matrixCoefficients == 0) {
        parameters->chromaSubsamplingX = false;
        parameters->chromaSubsamplingY = false;
    } else {
        if (!reader.skip(1)) {
            return false;
        }
        if (parameters->profile == 0) {
            parameters->chromaSubsamplingX = true;
            parameters->chromaSubsamplingY = true;
        } else if (parameters->profile == 1) {
            parameters->chromaSubsamplingX = false;
            parameters->chromaSubsamplingY = false;
        } else if (parameters->twelveBit) {
            uint32_t x = 0;
            if (!reader.read(1, &x)) {
                return false;
            }
            parameters->chromaSubsamplingX = x != 0;
            if (parameters->chromaSubsamplingX) {
                uint32_t y = 0;
                if (!reader.read(1, &y)) {
                    return false;
                }
                parameters->chromaSubsamplingY = y != 0;
            } else {
                parameters->chromaSubsamplingY = false;
            }
        } else {
            parameters->chromaSubsamplingX = true;
            parameters->chromaSubsamplingY = false;
        }
        if (parameters->chromaSubsamplingX && parameters->chromaSubsamplingY) {
            uint32_t position = 0;
            if (!reader.read(2, &position)) {
                return false;
            }
            parameters->chromaSamplePosition = static_cast<uint8_t>(position);
        }
    }
    // separate_uv_delta_q and film_grain_params_present are not needed for av1C.
    return true;
}

NSData *OrchardAv1ConfigurationRecord(NSData *sequenceHeader, const OrchardAv1Parameters &params) {
    NSMutableData *record = [NSMutableData dataWithCapacity:4 + sequenceHeader.length];
    const uint8_t version = 0x81; // marker = 1, version = 1
    const uint8_t levelByte =
        static_cast<uint8_t>((params.profile << 5) | (params.level & 0x1F));
    uint8_t profileByte = static_cast<uint8_t>(params.tier << 7);
    profileByte |= static_cast<uint8_t>((params.highBitDepth ? 1 : 0) << 6);
    profileByte |= static_cast<uint8_t>((params.twelveBit ? 1 : 0) << 5);
    profileByte |= static_cast<uint8_t>((params.monochrome ? 1 : 0) << 4);
    profileByte |= static_cast<uint8_t>((params.chromaSubsamplingX ? 1 : 0) << 3);
    profileByte |= static_cast<uint8_t>((params.chromaSubsamplingY ? 1 : 0) << 2);
    profileByte |= static_cast<uint8_t>(params.chromaSamplePosition & 0x03);
    const uint8_t padding = 0;
    [record appendBytes:&version length:1];
    [record appendBytes:&levelByte length:1];
    [record appendBytes:&profileByte length:1];
    [record appendBytes:&padding length:1];
    [record appendData:sequenceHeader];
    return record;
}

} // namespace

static void OrchardSetupProbe(OrchardVideoState *state) {
    if (!state->probeEnabled || state->probe != nullptr || state->format == nullptr) {
        return;
    }
    NSDictionary *attributes = @{
        (__bridge NSString *)kCVPixelBufferPixelFormatTypeKey :
            @(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey : @{},
    };
    NSDictionary *decoderSpecification = nil;
    if (state->codec == 3 && state->av1cRecord != nil) {
        NSDictionary *atoms = @{@"av1C": state->av1cRecord};
        decoderSpecification = @{
            (__bridge NSString *)
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder : @YES,
            (__bridge NSString *)
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms : atoms,
        };
    }
    VTDecompressionSessionRef session = nullptr;
    const OSStatus status = VTDecompressionSessionCreate(
        kCFAllocatorDefault,
        state->format,
        decoderSpecification != nil ? (__bridge CFDictionaryRef)decoderSpecification : nullptr,
        (__bridge CFDictionaryRef)attributes,
        nullptr,
        &session);
    if (status != noErr || session == nullptr) {
        OrchardLog(@"VT probe session creation failed: %d", static_cast<int>(status));
        state->probeEnabled = false;
        return;
    }
    state->probe = session;
    OrchardLog(@"VT decode probe enabled");
}

// Opt-in pixel verification. `touch /tmp/orchard-native-probe` enables it.
// Every 30th enqueued access unit is decoded a second time with VideoToolbox
// and the luma plane is sampled, proving the HEVC bitstream produces real
// pixels without relying on a screen recording permission.
static void OrchardSaveProbeImage(OrchardVideoState *state,
                                  const uint8_t *base,
                                  size_t width,
                                  size_t height,
                                  size_t stride) {
    if (state->probeSaved || base == nullptr || width == 0 || height == 0 ||
        state->probeFrames.load() < 30) {
        return;
    }
    state->probeSaved = true;
    const size_t maxWidth = 1280;
    const size_t step = width > maxWidth ? (width + maxWidth - 1) / maxWidth : 1;
    const size_t outWidth = (width + step - 1) / step;
    const size_t outHeight = (height + step - 1) / step;
    const size_t rowStride = (outWidth * 3 + 3) & ~static_cast<size_t>(3);
    const size_t imageSize = rowStride * outHeight;
    std::vector<uint8_t> bmp(54 + imageSize, 0);
    auto put16 = [&bmp](size_t offset, uint16_t value) {
        bmp[offset] = static_cast<uint8_t>(value & 0xff);
        bmp[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xff);
    };
    auto put32 = [&bmp](size_t offset, uint32_t value) {
        bmp[offset] = static_cast<uint8_t>(value & 0xff);
        bmp[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xff);
        bmp[offset + 2] = static_cast<uint8_t>((value >> 16) & 0xff);
        bmp[offset + 3] = static_cast<uint8_t>((value >> 24) & 0xff);
    };
    bmp[0] = 'B';
    bmp[1] = 'M';
    put32(2, static_cast<uint32_t>(bmp.size()));
    put32(10, 54);
    put32(14, 40);
    put32(18, static_cast<uint32_t>(outWidth));
    put32(22, static_cast<uint32_t>(outHeight));
    put16(26, 1);
    put16(28, 24);
    put32(34, static_cast<uint32_t>(imageSize));
    put32(38, 2835);
    put32(42, 2835);
    for (size_t oy = 0; oy < outHeight; oy++) {
        const size_t sy = std::min(height - 1, oy * step);
        uint8_t *row = &bmp[54 + (outHeight - 1 - oy) * rowStride];
        for (size_t ox = 0; ox < outWidth; ox++) {
            const size_t sx = std::min(width - 1, ox * step);
            const uint8_t luma = base[sy * stride + sx];
            row[ox * 3] = luma;
            row[ox * 3 + 1] = luma;
            row[ox * 3 + 2] = luma;
        }
    }
    NSData *data = [NSData dataWithBytes:bmp.data() length:bmp.size()];
    if ([data writeToFile:@"/tmp/orchard-native-probe.bmp" atomically:YES]) {
        OrchardLog(@"probe image saved %zux%zu from %zux%zu", outWidth, outHeight, width, height);
    } else {
        OrchardLog(@"probe image write failed");
    }
}

static void OrchardProbeFrame(OrchardVideoState *state, CMSampleBufferRef sampleBuffer) {
    if (state->probe == nullptr) {
        return;
    }
    // Every frame must be fed so the probe decoder has the same reference
    // chain as the display layer; only one in thirty is sampled and logged.
    const bool sample = state->probeFrames.load() % 30 == 0;
    state->probeFrames.fetch_add(1);
    const uint64_t index = state->frames.load();
    VTDecompressionSessionDecodeFrameWithOutputHandler(
        state->probe,
        sampleBuffer,
        0,
        nullptr,
        ^(OSStatus status, VTDecodeInfoFlags infoFlags, CVImageBufferRef imageBuffer,
          CMTime presentationTimeStamp, CMTime presentationDuration) {
            (void)infoFlags;
            (void)presentationDuration;
            if (!sample) {
                return;
            }
            if (status != noErr || imageBuffer == nullptr) {
                OrchardLog(@"probe decode failed: %d", static_cast<int>(status));
                return;
            }
            if (CVPixelBufferLockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly) !=
                kCVReturnSuccess) {
                OrchardLog(@"probe: pixel buffer is not CPU accessible");
                return;
            }
            const size_t width = CVPixelBufferGetWidth(imageBuffer);
            const size_t height = CVPixelBufferGetHeight(imageBuffer);
            const uint8_t *base =
                static_cast<const uint8_t *>(CVPixelBufferGetBaseAddressOfPlane(imageBuffer, 0));
            const size_t stride = CVPixelBufferGetBytesPerRowOfPlane(imageBuffer, 0);
            if (base != nullptr && width > 0 && height > 0) {
                uint64_t sum = 0;
                uint32_t minimum = 255;
                uint32_t maximum = 0;
                uint32_t count = 0;
                for (uint32_t gy = 0; gy < 16; gy++) {
                    for (uint32_t gx = 0; gx < 16; gx++) {
                        const size_t x = (width - 1) * gx / 15;
                        const size_t y = (height - 1) * gy / 15;
                        const uint8_t value = base[y * stride + x];
                        sum += value;
                        minimum = std::min<uint32_t>(minimum, value);
                        maximum = std::max<uint32_t>(maximum, value);
                        count++;
                    }
                }
                const double mean = static_cast<double>(sum) / static_cast<double>(count);
                const double delta = state->probeLastMean < 0.0
                                         ? 0.0
                                         : std::fabs(mean - state->probeLastMean);
                state->probeLastMean = mean;
                OrchardSaveProbeImage(state, base, width, height, stride);
                OrchardLog(
                    @"probe frame=%llu pts=%lld mean=%.1f min=%u max=%u delta=%.2f",
                    static_cast<unsigned long long>(index),
                    static_cast<long long>(presentationTimeStamp.value),
                    mean,
                    minimum,
                    maximum,
                    delta);
            } else {
                OrchardLog(@"probe: luma plane unavailable");
            }
            CVPixelBufferUnlockBaseAddress(imageBuffer, kCVPixelBufferLock_ReadOnly);
        });
}

static CMVideoFormatDescriptionRef OrchardCreateFormat(const std::vector<NSData *> &units,
                                                       int codec) {
    std::vector<const uint8_t *> pointers;
    std::vector<size_t> sizes;
    if (codec == 1) {
        bool hasSps = false;
        bool hasPps = false;
        for (NSData *unit : units) {
            const uint8_t type = OrchardH264NalType(unit);
            if (type != 7 && type != 8) {
                continue;
            }
            hasSps = hasSps || type == 7;
            hasPps = hasPps || type == 8;
            pointers.push_back(static_cast<const uint8_t *>(unit.bytes));
            sizes.push_back(unit.length);
        }
        if (!hasSps || !hasPps) {
            return nullptr;
        }
        CMVideoFormatDescriptionRef format = nullptr;
        const OSStatus status = CMVideoFormatDescriptionCreateFromH264ParameterSets(
            kCFAllocatorDefault,
            pointers.size(),
            pointers.data(),
            sizes.data(),
            4,
            &format);
        if (status != noErr) {
            OrchardLog(@"H.264 format description failed: %d", static_cast<int>(status));
            return nullptr;
        }
        return format;
    }

    bool hasVps = false;
    bool hasSps = false;
    bool hasPps = false;
    for (NSData *unit : units) {
        const uint8_t type = OrchardNalType(unit);
        if (type < 32 || type > 34) {
            continue;
        }
        hasVps = hasVps || type == 32;
        hasSps = hasSps || type == 33;
        hasPps = hasPps || type == 34;
        pointers.push_back(static_cast<const uint8_t *>(unit.bytes));
        sizes.push_back(unit.length);
    }
    if (!hasVps || !hasSps || !hasPps) {
        return nullptr;
    }
    CMVideoFormatDescriptionRef format = nullptr;
    const OSStatus status = CMVideoFormatDescriptionCreateFromHEVCParameterSets(
        kCFAllocatorDefault,
        pointers.size(),
        pointers.data(),
        sizes.data(),
        4,
        nullptr,
        &format);
    if (status != noErr) {
        OrchardLog(@"HEVC format description failed: %d", static_cast<int>(status));
        return nullptr;
    }
    return format;
}

static CMVideoFormatDescriptionRef OrchardCreateAV1Format(NSData *data, int width, int height,
                                                          NSData **recordOut) {
    NSData *sequenceHeader = OrchardAv1SequenceHeader(data);
    if (sequenceHeader == nil) {
        OrchardLog(@"AV1 keyframe did not contain a sequence header OBU");
        return nullptr;
    }
    OrchardAv1Parameters parameters;
    if (!OrchardAv1ParseSequence(sequenceHeader, &parameters)) {
        OrchardLog(@"AV1 sequence header OBU could not be parsed");
        return nullptr;
    }
    NSData *record = OrchardAv1ConfigurationRecord(sequenceHeader, parameters);
    if (recordOut != nullptr) {
        *recordOut = record;
    }
    NSDictionary *atoms = @{@"av1C": record};
    NSDictionary *extensions = @{
        (__bridge NSString *)kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms : atoms,
    };
    CMVideoFormatDescriptionRef format = nullptr;
    const OSStatus status = CMVideoFormatDescriptionCreate(
        kCFAllocatorDefault,
        static_cast<CMVideoCodecType>(0x61763031), // 'av01'
        width,
        height,
        (__bridge CFDictionaryRef)extensions,
        &format);
    if (status != noErr) {
        OrchardLog(@"AV1 format description failed: %d", static_cast<int>(status));
        return nullptr;
    }
    return format;
}

// AVSampleBufferDisplayLayer wants sample data in the same shape as an
// ISO-BMFF AV1 track: the OBUs needed to decode the frame, without the
// temporal delimiter or padding OBUs. The sequence header stays in the sample
// as well as in av1C; VideoToolbox accepts both.
static NSData *OrchardAV1SampleData(NSData *data) {
    const std::vector<OrchardAv1Obu> obus = OrchardAv1SplitObus(data);
    if (obus.empty()) {
        return data;
    }
    NSMutableData *sample = [NSMutableData dataWithCapacity:data.length];
    for (const OrchardAv1Obu &obu : obus) {
        switch (obu.type) {
            case 2:  // temporal delimiter
            case 7:  // redundant frame header
            case 8:  // tile list
            case 15: // padding
                continue;
            default:
                [sample appendData:[data subdataWithRange:NSMakeRange(
                                               obu.start, obu.end - obu.start)]];
                break;
        }
    }
    return sample.length > 0 ? sample : data;
}

static void OrchardLogStats(OrchardVideoState *state, int layerStatus) {
    const NSTimeInterval now = [NSDate timeIntervalSinceReferenceDate];
    if (now - state->lastLog < 1.0) {
        return;
    }
    state->lastLog = now;
    OrchardLog(@"frames=%llu keyframes=%llu status=%d ready=%d failures=%llu",
               static_cast<unsigned long long>(state->frames.load()),
               static_cast<unsigned long long>(state->keyframes.load()),
               layerStatus,
               state->ready.load(),
               static_cast<unsigned long long>(state->failures.load()));
}

static void OrchardEnqueue(OrchardVideoState *state, NSData *data, uint64_t ptsUs, bool keyframe) {
    if (state == nullptr || state->layer == nil) {
        return;
    }
    // Test-only controlled stall: lets the client-side fallback be exercised
    // without waiting for a real decoder failure.
    if (state->failAfterFrames > 0 && state->frames.load() >= state->failAfterFrames) {
        if (state->failures.load() % 120 == 0) {
            OrchardLog(@"simulated native failure at frame %llu",
                       static_cast<unsigned long long>(state->frames.load()));
        }
        state->failures.fetch_add(1);
        return;
    }
    if (state->codec == 3) {
        if (keyframe && state->format == nullptr) {
            NSData *record = nil;
            state->format =
                OrchardCreateAV1Format(data, state->streamWidth, state->streamHeight, &record);
            state->av1cRecord = record;
            if (state->format == nullptr) {
                state->failures.fetch_add(1);
                OrchardLog(@"AV1 keyframe without a usable sequence header");
                return;
            }
            OrchardLog(@"AV1 format description ready (%d x %d)", state->streamWidth,
                       state->streamHeight);
            OrchardSetupProbe(state);
        }
        if (state->format == nullptr) {
            return;
        }
        NSData *encoded = OrchardAV1SampleData(data);
        if (encoded.length == 0) {
            return;
        }
        CMBlockBufferRef blockBuffer = nullptr;
        OSStatus status = CMBlockBufferCreateWithMemoryBlock(
            kCFAllocatorDefault,
            nullptr,
            encoded.length,
            kCFAllocatorDefault,
            nullptr,
            0,
            encoded.length,
            0,
            &blockBuffer);
        if (status != kCMBlockBufferNoErr || blockBuffer == nullptr) {
            state->failures.fetch_add(1);
            OrchardLog(@"AV1 CMBlockBufferCreate failed: %d", static_cast<int>(status));
            return;
        }
        status = CMBlockBufferReplaceDataBytes(encoded.bytes, blockBuffer, 0, encoded.length);
        if (status != kCMBlockBufferNoErr) {
            CFRelease(blockBuffer);
            state->failures.fetch_add(1);
            OrchardLog(@"AV1 CMBlockBufferReplaceDataBytes failed: %d", static_cast<int>(status));
            return;
        }

        CMSampleTimingInfo timing = {};
        timing.duration = CMTimeMake(1, static_cast<int32_t>(state->fps > 0 ? state->fps : 120));
        timing.presentationTimeStamp = CMTimeMake(static_cast<int64_t>(ptsUs), 1000000);
        timing.decodeTimeStamp = kCMTimeInvalid;
        size_t sampleSize = encoded.length;
        CMSampleBufferRef sampleBuffer = nullptr;
        status = CMSampleBufferCreateReady(
            kCFAllocatorDefault,
            blockBuffer,
            state->format,
            1,
            1,
            &timing,
            1,
            &sampleSize,
            &sampleBuffer);
        CFRelease(blockBuffer);
        if (status != noErr || sampleBuffer == nullptr) {
            state->failures.fetch_add(1);
            OrchardLog(@"AV1 CMSampleBufferCreateReady failed: %d", static_cast<int>(status));
            return;
        }
        CMSetAttachment(
            sampleBuffer,
            kCMSampleAttachmentKey_DisplayImmediately,
            kCFBooleanTrue,
            kCMAttachmentMode_ShouldPropagate);
        OrchardProbeFrame(state, sampleBuffer);

        [state->layer.sampleBufferRenderer enqueueSampleBuffer:sampleBuffer];
        CFRelease(sampleBuffer);

        state->frames.fetch_add(1);
        if (keyframe) {
            state->keyframes.fetch_add(1);
        }
        const auto layerStatus = static_cast<int>(state->layer.sampleBufferRenderer.status);
        state->lastStatus.store(layerStatus);
        state->ready.store(state->layer.sampleBufferRenderer.readyForMoreMediaData ? 1 : 0);
        if (state->layer.sampleBufferRenderer.status ==
            AVQueuedSampleBufferRenderingStatusFailed) {
            state->failures.fetch_add(1);
            OrchardLog(@"AVSampleBufferDisplayLayer failed: %@",
                       state->layer.sampleBufferRenderer.error.localizedDescription ?: @"unknown");
            [state->layer.sampleBufferRenderer
                flushWithRemovalOfDisplayedImage:YES
                             completionHandler:^{}];
        }
        OrchardLogStats(state, layerStatus);
        return;
    }

    const std::vector<NSData *> units = OrchardSplitAnnexB(data);
    if (units.empty()) {
        state->failures.fetch_add(1);
        return;
    }
    if (keyframe && state->format == nullptr) {
        state->format = OrchardCreateFormat(units, state->codec);
        if (state->format == nullptr) {
            state->failures.fetch_add(1);
            OrchardLog(@"keyframe without usable parameter sets (codec=%d)", state->codec);
            return;
        }
        OrchardLog(@"%@ format description ready (%d x %d)",
                   OrchardCodecName(state->codec), state->streamWidth,
                   state->streamHeight);
        OrchardSetupProbe(state);
    }
    if (state->format == nullptr) {
        // Wait for the first IDR. Feeding delta frames without a format
        // description would make AVSampleBufferDisplayLayer fail permanently.
        return;
    }

    NSMutableData *encoded = [NSMutableData data];
    for (NSData *unit : units) {
        const uint8_t type = OrchardNalTypeForCodec(unit, state->codec);
        const bool parameterSet = state->codec == 1 ? (type == 7 || type == 8)
                                                     : (type == 32 || type == 33 || type == 34);
        if (parameterSet) {
            continue;
        }
        uint32_t length = htonl(static_cast<uint32_t>(unit.length));
        [encoded appendBytes:&length length:sizeof(length)];
        [encoded appendData:unit];
    }
    if (encoded.length == 0) {
        return;
    }

    CMBlockBufferRef blockBuffer = nullptr;
    OSStatus status = CMBlockBufferCreateWithMemoryBlock(
        kCFAllocatorDefault,
        nullptr,
        encoded.length,
        kCFAllocatorDefault,
        nullptr,
        0,
        encoded.length,
        0,
        &blockBuffer);
    if (status != kCMBlockBufferNoErr || blockBuffer == nullptr) {
        state->failures.fetch_add(1);
        OrchardLog(@"CMBlockBufferCreate failed: %d", static_cast<int>(status));
        return;
    }
    status = CMBlockBufferReplaceDataBytes(encoded.bytes, blockBuffer, 0, encoded.length);
    if (status != kCMBlockBufferNoErr) {
        CFRelease(blockBuffer);
        state->failures.fetch_add(1);
        OrchardLog(@"CMBlockBufferReplaceDataBytes failed: %d", static_cast<int>(status));
        return;
    }

    CMSampleTimingInfo timing = {};
    timing.duration = CMTimeMake(1, static_cast<int32_t>(state->fps > 0 ? state->fps : 120));
    timing.presentationTimeStamp = CMTimeMake(static_cast<int64_t>(ptsUs), 1000000);
    timing.decodeTimeStamp = kCMTimeInvalid;
    size_t sampleSize = encoded.length;
    CMSampleBufferRef sampleBuffer = nullptr;
    status = CMSampleBufferCreateReady(
        kCFAllocatorDefault,
        blockBuffer,
        state->format,
        1,
        1,
        &timing,
        1,
        &sampleSize,
        &sampleBuffer);
    CFRelease(blockBuffer);
    if (status != noErr || sampleBuffer == nullptr) {
        state->failures.fetch_add(1);
        OrchardLog(@"CMSampleBufferCreateReady failed: %d", static_cast<int>(status));
        return;
    }
    CMSetAttachment(
        sampleBuffer,
        kCMSampleAttachmentKey_DisplayImmediately,
        kCFBooleanTrue,
        kCMAttachmentMode_ShouldPropagate);
    OrchardProbeFrame(state, sampleBuffer);

    [state->layer.sampleBufferRenderer enqueueSampleBuffer:sampleBuffer];
    CFRelease(sampleBuffer);

    state->frames.fetch_add(1);
    if (keyframe) {
        state->keyframes.fetch_add(1);
    }
    const auto layerStatus = static_cast<int>(state->layer.sampleBufferRenderer.status);
    state->lastStatus.store(layerStatus);
    state->ready.store(state->layer.sampleBufferRenderer.readyForMoreMediaData ? 1 : 0);
    if (state->layer.sampleBufferRenderer.status == AVQueuedSampleBufferRenderingStatusFailed) {
        state->failures.fetch_add(1);
        OrchardLog(@"AVSampleBufferDisplayLayer failed: %@",
                   state->layer.sampleBufferRenderer.error.localizedDescription ?: @"unknown");
        [state->layer.sampleBufferRenderer flushWithRemovalOfDisplayedImage:YES completionHandler:^{}];
    }

    OrchardLogStats(state, layerStatus);
}

// Upper bound for one access unit crossing the C ABI. The encoder never emits
// anything close to this; rejecting larger inputs keeps the NSData allocation
// bounded before it happens.
static constexpr size_t OrchardMaxAccessUnitBytes = static_cast<size_t>(64) * 1024 * 1024;

static bool OrchardValidateAccessUnit(const uint8_t *bytes, size_t length) {
    return bytes != nullptr && length > 0 && length <= OrchardMaxAccessUnitBytes;
}

static bool OrchardValidatePts(uint64_t ptsUs) {
    // CMTime's value is int64_t; larger inputs cannot be represented.
    return ptsUs <= static_cast<uint64_t>(std::numeric_limits<int64_t>::max());
}

extern "C" {

void orchard_native_video_set_log_fn(void (*function)(const char *)) {
    OrchardLogHook().store(function, std::memory_order_release);
}

void *orchard_native_video_create(void *windowPointer,
                                  double x,
                                  double y,
                                  double width,
                                  double height) {
    @autoreleasepool {
        if (windowPointer == nullptr) {
            return nullptr;
        }
        NSWindow *window = (__bridge NSWindow *)windowPointer;
        NSView *content = window.contentView;
        if (content == nil) {
            OrchardLog(@"window has no contentView");
            return nullptr;
        }
        auto handle = std::make_unique<OrchardVideoHandle>();
        handle->queue = dispatch_queue_create("dev.orchardpane.native-video", DISPATCH_QUEUE_SERIAL);
        handle->state->probeEnabled = access("/tmp/orchard-native-probe", F_OK) == 0;
        handle->state->failAfterFrames =
            access("/tmp/orchard-native-force-fail", F_OK) == 0 ? 240 : 0;
        OrchardPassThroughView *view =
            [[OrchardPassThroughView alloc] initWithFrame:NSMakeRect(x, y, width, height)];
        view.wantsLayer = YES;
        view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        view.layer.backgroundColor = [NSColor blackColor].CGColor;

        AVSampleBufferDisplayLayer *layer = [AVSampleBufferDisplayLayer layer];
        layer.videoGravity = AVLayerVideoGravityResizeAspect;
        layer.backgroundColor = [NSColor blackColor].CGColor;
        layer.frame = view.bounds;
        layer.autoresizingMask = kCALayerWidthSizable | kCALayerHeightSizable;
        [view.layer addSublayer:layer];
        view.displayLayer = layer;
        handle->state->view = view;
        handle->state->layer = layer;

        [content addSubview:view positioned:NSWindowAbove relativeTo:nil];
        OrchardLog(@"native video view attached at %.0f,%.0f %.0fx%.0f", x, y, width, height);
        return handle.release();
    }
}

void orchard_native_video_destroy(void *pointer) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    if (!ref.state) {
        return;
    }
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    // Blocks that were already enqueued on the main queue must not touch
    // AppKit or the decoder after this point.
    state->alive.store(false, std::memory_order_release);
    // Drain queued frames before releasing the layer. Anything that was queued
    // before this call has finished when dispatch_sync returns.
    if (ref.queue != nullptr) {
        dispatch_sync(ref.queue, ^{
        });
    }
    // Release decoder resources here, on the draining thread, rather than in
    // the last block's shared_ptr destructor.
    if (state->format != nullptr) {
        CFRelease(state->format);
        state->format = nullptr;
    }
    if (state->probe != nullptr) {
        VTDecompressionSessionWaitForAsynchronousFrames(state->probe);
        VTDecompressionSessionInvalidate(state->probe);
        CFRelease(state->probe);
        state->probe = nullptr;
    }
    state->av1cRecord = nil;
    void (^remove)(void) = ^{
        [state->view removeFromSuperview];
        state->view = nil;
        state->layer = nil;
    };
    if ([NSThread isMainThread]) {
        remove();
    } else {
        dispatch_sync(dispatch_get_main_queue(), remove);
    }
    std::unique_ptr<OrchardVideoHandle> handle(static_cast<OrchardVideoHandle *>(pointer));
    handle->queue = nullptr;
}

void orchard_native_video_set_frame(void *pointer,
                                    double x,
                                    double y,
                                    double width,
                                    double height) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    if (!ref.state) {
        return;
    }
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    void (^apply)(void) = ^{
        if (!state->alive.load(std::memory_order_acquire)) {
            return;
        }
        [state->view setFrame:NSMakeRect(x, y, width, height)];
        state->layer.frame = state->view.bounds;
    };
    if ([NSThread isMainThread]) {
        apply();
    } else {
        dispatch_async(dispatch_get_main_queue(), apply);
    }
}

void orchard_native_video_set_visible(void *pointer, int visible) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    if (!ref.state) {
        return;
    }
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    void (^apply)(void) = ^{
        if (!state->alive.load(std::memory_order_acquire)) {
            return;
        }
        state->view.hidden = visible == 0;
    };
    if ([NSThread isMainThread]) {
        apply();
    } else {
        dispatch_async(dispatch_get_main_queue(), apply);
    }
}

void orchard_native_video_configure(void *pointer, int codec, int width, int height, int fps) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    if (!ref.state || ref.queue == nullptr) {
        return;
    }
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    const int resolvedCodec = codec >= 1 && codec <= 3 ? codec : 2;
    const int resolvedFps = fps > 0 ? fps : 120;
    // A codec change invalidates the format description; the subsequent reset
    // from Rust clears it and waits for the next IDR. The fields are read by the
    // queue blocks, so they are written on the queue as well.
    dispatch_sync(ref.queue, ^{
        if (!state->alive.load(std::memory_order_acquire)) {
            return;
        }
        state->codec = resolvedCodec;
        state->streamWidth = width;
        state->streamHeight = height;
        state->fps = resolvedFps;
    });
}

/// Whether this Mac can decode the requested codec with VideoToolbox. AV1 is
/// hardware-only and needs an M3/A17 Pro or newer; H.264 and HEVC have
/// software fallbacks, so they are always offered.
int orchard_native_video_supports_codec(int codec) {
    if (codec == 1 || codec == 2) {
        return 1;
    }
    if (codec != 3) {
        return 0;
    }
    // Avoid @available here: clang lowers it to ___isPlatformVersionAtLeast,
    // which is not linked by the cc crate against this old deployment target.
    NSOperatingSystemVersion av1System = {14, 0, 0};
    if (![[NSProcessInfo processInfo] isOperatingSystemAtLeastVersion:av1System]) {
        return 0;
    }
    using SupportsCodecFn = bool (*)(CMVideoCodecType);
    static SupportsCodecFn supports = reinterpret_cast<SupportsCodecFn>(
        dlsym(RTLD_DEFAULT, "VTIsHardwareDecodeSupported"));
    if (supports == nullptr) {
        return 0;
    }
    return supports(static_cast<CMVideoCodecType>(0x61763031)) ? 1 : 0;
}

void orchard_native_video_reset(void *pointer) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    if (!ref.state || ref.queue == nullptr) {
        return;
    }
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    dispatch_async(ref.queue, ^{
        @autoreleasepool {
            if (!state->alive.load(std::memory_order_acquire)) {
                return;
            }
            if (state->format != nullptr) {
                CFRelease(state->format);
                state->format = nullptr;
            }
            state->av1cRecord = nil;
            if (state->probe != nullptr) {
                VTDecompressionSessionWaitForAsynchronousFrames(state->probe);
                VTDecompressionSessionInvalidate(state->probe);
                CFRelease(state->probe);
                state->probe = nullptr;
            }
            state->probeLastMean = -1.0;
            state->probeSaved = false;
            state->probeFrames.store(0);
            state->frames.store(0);
            state->keyframes.store(0);
            state->failures.store(0);
            state->lastStatus.store(0);
            // Keep a strong reference to the layer: the state may be marked
            // dead before this block reaches the main queue.
            AVSampleBufferDisplayLayer *layer = state->layer;
            dispatch_async(dispatch_get_main_queue(), ^{
                if (!state->alive.load(std::memory_order_acquire)) {
                    return;
                }
                [layer.sampleBufferRenderer flushWithRemovalOfDisplayedImage:YES
                                                            completionHandler:^{
                                                            }];
            });
            OrchardLog(@"native video reset; waiting for IDR");
        }
    });
}

void orchard_native_video_push(void *pointer,
                               const uint8_t *bytes,
                               size_t length,
                               uint64_t ptsUs,
                               int keyframe) {
    @autoreleasepool {
        const OrchardVideoRef ref = OrchardAcquire(pointer);
        if (!ref.state || ref.queue == nullptr) {
            return;
        }
        if (!OrchardValidateAccessUnit(bytes, length) || !OrchardValidatePts(ptsUs)) {
            OrchardLog(@"native video push rejected: %zu bytes pts=%llu", length,
                       static_cast<unsigned long long>(ptsUs));
            return;
        }
        const std::shared_ptr<OrchardVideoState> state = ref.state;
        // Copy before returning: the Rust buffer is only valid for this call.
        NSData *data = [NSData dataWithBytes:bytes length:length];
        dispatch_async(ref.queue, ^{
            @autoreleasepool {
                if (!state->alive.load(std::memory_order_acquire)) {
                    return;
                }
                OrchardEnqueue(state.get(), data, ptsUs, keyframe != 0);
            }
        });
    }
}

// Test-only input injection for end-to-end verification. The native view
// returns nil from -hitTest:, so this click must travel through AppKit's normal
// hit testing to the WKWebView, then React, then the OrchardStream transport.
void orchard_native_video_post_test_input(void *windowPointer, double x, double y) {
    if (windowPointer == nullptr) {
        return;
    }
    @autoreleasepool {
        NSWindow *window = (__bridge NSWindow *)windowPointer;
        void (^post)(void) = ^{
            window.acceptsMouseMovedEvents = YES;
            [window makeKeyAndOrderFront:nil];
            [NSApp activateIgnoringOtherApps:YES];
            NSView *content = window.contentView;
            const NSPoint point = NSMakePoint(x, y);
            NSView *hit = [content hitTest:point];
            OrchardLog(@"test input hit test at %.0f,%.0f -> %@", x, y,
                       hit == nil ? @"nil" : NSStringFromClass([hit class]));
            const NSTimeInterval timestamp = [NSProcessInfo processInfo].systemUptime;
            void (^clickAt)(NSPoint, NSTimeInterval, NSInteger) =
                ^(NSPoint location, NSTimeInterval when, NSInteger number) {
                    NSEvent *moved = [NSEvent mouseEventWithType:NSEventTypeMouseMoved
                                                        location:location
                                                   modifierFlags:0
                                                       timestamp:when
                                                    windowNumber:window.windowNumber
                                                         context:nil
                                                     eventNumber:number
                                                      clickCount:0
                                                        pressure:0.0];
                    NSEvent *down = [NSEvent mouseEventWithType:NSEventTypeLeftMouseDown
                                                       location:location
                                                  modifierFlags:0
                                                      timestamp:when + 0.02
                                                   windowNumber:window.windowNumber
                                                        context:nil
                                                    eventNumber:number + 1
                                                     clickCount:1
                                                       pressure:1.0];
                    NSEvent *up = [NSEvent mouseEventWithType:NSEventTypeLeftMouseUp
                                                     location:location
                                                modifierFlags:0
                                                    timestamp:when + 0.06
                                                 windowNumber:window.windowNumber
                                                      context:nil
                                                  eventNumber:number + 2
                                                   clickCount:1
                                                     pressure:0.0];
                    [window sendEvent:moved];
                    [window sendEvent:down];
                    [window sendEvent:up];
                    OrchardLog(@"posted test mouse at %.0f,%.0f active=%d key=%d main=%d", location.x,
                               location.y, [NSApp isActive] ? 1 : 0,
                               [window isKeyWindow] ? 1 : 0, [window isMainWindow] ? 1 : 0);
                };
            // Activation is asynchronous on current macOS; posting mouse events
            // in the same runloop iteration would deliver them while the window
            // is still inactive and AppKit would discard the click.
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, static_cast<int64_t>(0.8 * NSEC_PER_SEC)),
                dispatch_get_main_queue(), ^{
                    clickAt(point, [NSProcessInfo processInfo].systemUptime, 1);
                });
            dispatch_after(
                dispatch_time(DISPATCH_TIME_NOW, static_cast<int64_t>(1.6 * NSEC_PER_SEC)),
                dispatch_get_main_queue(), ^{
                    clickAt(NSMakePoint(x + 40.0, y - 20.0),
                            [NSProcessInfo processInfo].systemUptime, 4);
                });

            NSEvent *keyDown = [NSEvent keyEventWithType:NSEventTypeKeyDown
                                                location:NSZeroPoint
                                           modifierFlags:0
                                               timestamp:timestamp + 0.1
                                            windowNumber:window.windowNumber
                                                 context:nil
                                              characters:@"a"
                             charactersIgnoringModifiers:@"a"
                                               isARepeat:NO
                                                 keyCode:0];
            NSEvent *keyUp = [NSEvent keyEventWithType:NSEventTypeKeyUp
                                              location:NSZeroPoint
                                         modifierFlags:0
                                             timestamp:timestamp + 0.15
                                          windowNumber:window.windowNumber
                                               context:nil
                                            characters:@"a"
                           charactersIgnoringModifiers:@"a"
                                             isARepeat:NO
                                               keyCode:0];
            [NSApp postEvent:keyDown atStart:NO];
            [NSApp postEvent:keyUp atStart:NO];

        };
        // This block captures the NSWindow strongly through ARC, not the video
        // handle, so it is safe to run after the surface has been destroyed.
        if ([NSThread isMainThread]) {
            post();
        } else {
            dispatch_async(dispatch_get_main_queue(), post);
        }
    }
}

void orchard_native_video_stats(void *pointer,
                                uint64_t *frames,
                                uint64_t *keyframes,
                                uint64_t *failures,
                                int *status,
                                int *ready) {
    const OrchardVideoRef ref = OrchardAcquire(pointer);
    const std::shared_ptr<OrchardVideoState> state = ref.state;
    if (!state) {
        if (frames != nullptr) {
            *frames = 0;
        }
        if (keyframes != nullptr) {
            *keyframes = 0;
        }
        if (failures != nullptr) {
            *failures = 0;
        }
        if (status != nullptr) {
            *status = 0;
        }
        if (ready != nullptr) {
            *ready = 0;
        }
        return;
    }
    if (frames != nullptr) {
        *frames = state->frames.load();
    }
    if (keyframes != nullptr) {
        *keyframes = state->keyframes.load();
    }
    if (failures != nullptr) {
        *failures = state->failures.load();
    }
    if (status != nullptr) {
        *status = state->lastStatus.load();
    }
    if (ready != nullptr) {
        *ready = state->ready.load();
    }
}

} // extern "C"







