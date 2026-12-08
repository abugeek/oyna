import CoreMedia
import Foundation

/// The YUV→RGB matrix, as the stream declares it.
///
/// Both presets are the video-range form: luma scaled from 16..235 and chroma
/// from 16..240, which is what `420v` gives us. Getting the matrix wrong is the
/// difference between a picture and a washed-out or green-tinted one, so it is
/// read from the format description rather than assumed — a 720p stream is
/// usually BT.601 and an HD one BT.709.
public enum ColourMatrix: Sendable, Equatable {
    case bt709
    case bt601

    /// Row-major, applied as `rgb = matrix * (yuv - offset)`.
    var rows: [SIMD3<Float>] {
        switch self {
        case .bt709:
            [
                SIMD3(1.164383, 0.000000, 1.792741),
                SIMD3(1.164383, -0.213249, -0.532909),
                SIMD3(1.164383, 2.112402, 0.000000),
            ]
        case .bt601:
            [
                SIMD3(1.164383, 0.000000, 1.596027),
                SIMD3(1.164383, -0.391762, -0.812968),
                SIMD3(1.164383, 2.017232, 0.000000),
            ]
        }
    }

    /// Maps a `kCMFormatDescriptionExtension_YCbCrMatrix` value.
    public init(matrixCFString value: String?, width: Int = 0, height: Int = 0) {
        let bt709: String = kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2 as String
        let bt601: String = kCMFormatDescriptionYCbCrMatrix_ITU_R_601_4 as String
        if value == bt709 {
            self = .bt709
        } else if value == bt601 {
            self = .bt601
        } else {
            // Untagged HD (>= 720p) streams from VideoToolbox use BT.709; SD falls back to BT.601.
            self = (width >= 1280 || height >= 720) ? .bt709 : .bt601
        }
    }
}

/// The YUV→RGB pass, compiled at runtime rather than shipped as a `.metal` file.
///
/// SwiftPM does compile `.metal` sources, but only when Xcode's Metal toolchain
/// component is installed — it is an optional download, and without it the whole
/// package fails to build with `cannot execute tool 'metal'`. The runtime
/// compiler in the Metal framework ships with the OS, so a source string builds
/// everywhere and behaves identically on macOS and iOS. The cost is one compile
/// per renderer, tens of milliseconds, once per session.
enum YUVShaders {
    static let source = """
    #include <metal_stdlib>
    using namespace metal;

    struct VertexOut {
        float4 position [[position]];
        float2 uv;
    };

    // A full-screen triangle, not a quad: three vertices, no index buffer, and
    // the rasteriser clips the overhang.
    vertex VertexOut yuv_vertex(uint vertexID [[vertex_id]]) {
        const float2 positions[3] = {
            float2(-1.0, -3.0),
            float2(-1.0, 1.0),
            float2(3.0, 1.0),
        };
        VertexOut out;
        out.position = float4(positions[vertexID], 0.0, 1.0);
        // The drawable's origin is top-left and Metal's clip space is
        // bottom-left, so v is flipped here rather than in the fragment shader.
        out.uv = float2(
            (positions[vertexID].x + 1.0) * 0.5,
            1.0 - (positions[vertexID].y + 1.0) * 0.5
        );
        return out;
    }

    fragment float4 yuv_fragment(
        VertexOut in [[stage_in]],
        texture2d<float> luma [[texture(0)]],
        texture2d<float> chroma [[texture(1)]],
        constant float3x3 &matrix [[buffer(0)]]
    ) {
        constexpr sampler s(mag_filter::linear, min_filter::linear, address::clamp_to_edge);
        float y = luma.sample(s, in.uv).r;
        float2 cbcr = chroma.sample(s, in.uv).rg;

        // Video range: 16..235 luma, 16..240 chroma.
        float3 yuv = float3(y, cbcr) - float3(16.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0);
        return float4(clamp(matrix * yuv, 0.0, 1.0), 1.0);
    }
    """
}
