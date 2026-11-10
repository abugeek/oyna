/*++

    EDID 1.4 generation for the virtual monitor.

--*/

#include "Edid.h"

/*  Manufacturer id "OYN": three five-bit letters, big-endian.  */
#define OYNA_EDID_MANUFACTURER 0x2C4E

/*  Product code, arbitrary but stable so Windows keeps the monitor's identity
    across a reconnect.  */
#define OYNA_EDID_PRODUCT 0x0001

/*  A 16-bit pixel clock field is 10 kHz units, so this is the largest mode the
    detailed timing descriptor can express.  */
#define OYNA_EDID_MAX_PIXEL_CLOCK_10KHZ 0xFFFF

/*  The range-limits descriptor's pixel clock field is 10 MHz units in one byte.  */
#define OYNA_EDID_MAX_PIXEL_CLOCK_10MHZ 0xFF

static UCHAR OynaEdidChecksum(_In_reads_(OYNA_EDID_SIZE) const UCHAR *Block)
{
    UCHAR sum = 0;
    for (UINT32 index = 0; index < OYNA_EDID_SIZE - 1; index++) {
        sum = (UCHAR)(sum + Block[index]);
    }
    return (UCHAR)(0x100 - sum);
}

/*  Writes one 18-byte detailed timing descriptor.  */
static void OynaEdidDetailedTiming(_Out_writes_(18) UCHAR *Descriptor,
                                   _In_ UINT32 Width,
                                   _In_ UINT32 Height,
                                   _In_ UINT32 RefreshMilliHz,
                                   _In_ UINT32 PixelClock10kHz,
                                   _In_ UINT32 HBlank,
                                   _In_ UINT32 VBlank,
                                   _In_ UINT32 HFront,
                                   _In_ UINT32 HSync,
                                   _In_ UINT32 VFront,
                                   _In_ UINT32 VSync)
{
    RtlZeroMemory(Descriptor, 18);

    Descriptor[0] = (UCHAR)(PixelClock10kHz & 0xFF);
    Descriptor[1] = (UCHAR)((PixelClock10kHz >> 8) & 0xFF);

    Descriptor[2] = (UCHAR)(Width & 0xFF);
    Descriptor[3] = (UCHAR)(HBlank & 0xFF);
    Descriptor[4] = (UCHAR)(((Width >> 8) & 0x0F) << 4 | ((HBlank >> 8) & 0x0F));

    Descriptor[5] = (UCHAR)(Height & 0xFF);
    Descriptor[6] = (UCHAR)(VBlank & 0xFF);
    Descriptor[7] = (UCHAR)(((Height >> 8) & 0x0F) << 4 | ((VBlank >> 8) & 0x0F));

    Descriptor[8] = (UCHAR)(HFront & 0xFF);
    Descriptor[9] = (UCHAR)(HSync & 0xFF);
    Descriptor[10] = (UCHAR)(((VFront & 0x0F) << 4) | (VSync & 0x0F));
    Descriptor[11] = (UCHAR)((((HFront >> 8) & 0x03) << 6) |
                             (((HSync >> 8) & 0x03) << 4) |
                             (((VFront >> 4) & 0x03) << 2) |
                             ((VSync >> 4) & 0x03));

    /*  Physical size in millimetres, from a 16:9-ish assumption at 96 dpi. The
        OS uses it for DPI scaling, and a virtual panel has no real size, so a
        plausible one is better than zero: zero makes Windows treat the monitor
        as a projector and disable some scaling paths.  */
    const UINT32 width_mm = (Width * 254 + 960) / 1920;
    const UINT32 height_mm = (Height * 254 + 960) / 1920;
    Descriptor[12] = (UCHAR)(width_mm & 0xFF);
    Descriptor[13] = (UCHAR)(height_mm & 0xFF);
    Descriptor[14] = (UCHAR)((((width_mm >> 8) & 0x0F) << 4) | ((height_mm >> 8) & 0x0F));

    Descriptor[15] = 0; /* horizontal border */
    Descriptor[16] = 0; /* vertical border */

    /*  Digital separate sync, positive horizontal and vertical.  */
    Descriptor[17] = 0x1E;

    UNREFERENCED_PARAMETER(RefreshMilliHz);
}

/*  Writes a display descriptor with `tag` and up to 13 bytes of text.  */
static void OynaEdidTextDescriptor(_Out_writes_(18) UCHAR *Descriptor,
                                   _In_ UCHAR Tag,
                                   _In_reads_(13) const char *Text)
{
    RtlZeroMemory(Descriptor, 18);
    Descriptor[3] = Tag;
    for (UINT32 index = 0; index < 13; index++) {
        Descriptor[5 + index] = (UCHAR)Text[index];
    }
    /*  The name is padded with newlines then spaces, per the spec.  */
    for (UINT32 index = 5; index < 18; index++) {
        if (Descriptor[index] == 0) {
            Descriptor[index] = 0x0A;
        }
    }
    Descriptor[17] = 0x20;
}

NTSTATUS OynaBuildEdid(_In_ UINT32 Width,
                       _In_ UINT32 Height,
                       _In_ UINT32 RefreshMilliHz,
                       _In_ UINT32 Serial,
                       _Out_writes_(OYNA_EDID_SIZE) UCHAR *Out)
{
    if (Out == nullptr) {
        return STATUS_INVALID_PARAMETER;
    }
    if (Width < 320 || Height < 200 || Width > 8192 || Height > 8192) {
        return STATUS_INVALID_PARAMETER;
    }
    if (RefreshMilliHz < 24000 || RefreshMilliHz > 480000) {
        return STATUS_INVALID_PARAMETER;
    }

    RtlZeroMemory(Out, OYNA_EDID_SIZE);

    /*  Header.  */
    const UCHAR header[8] = {0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00};
    RtlCopyMemory(Out, header, sizeof(header));

    Out[8] = (UCHAR)(OYNA_EDID_MANUFACTURER >> 8);
    Out[9] = (UCHAR)(OYNA_EDID_MANUFACTURER & 0xFF);
    Out[10] = (UCHAR)(OYNA_EDID_PRODUCT & 0xFF);
    Out[11] = (UCHAR)(OYNA_EDID_PRODUCT >> 8);
    Out[12] = (UCHAR)(Serial & 0xFF);
    Out[13] = (UCHAR)((Serial >> 8) & 0xFF);
    Out[14] = (UCHAR)((Serial >> 16) & 0xFF);
    Out[15] = (UCHAR)((Serial >> 24) & 0xFF);

    Out[16] = 0;  /* week of manufacture: unspecified */
    Out[17] = 34; /* year 2024, EDID years are 1990-based */

    Out[18] = 1; /* EDID 1.4 */
    Out[19] = 4;

    Out[20] = 0x80; /* digital input, 8 bits per colour */

    const UINT32 width_cm = (Width * 254 + 9600) / 19200;
    const UINT32 height_cm = (Height * 254 + 9600) / 19200;
    Out[21] = (UCHAR)(width_cm > 255 ? 255 : width_cm);
    Out[22] = (UCHAR)(height_cm > 255 ? 255 : height_cm);

    Out[23] = 120; /* gamma 2.2 */

    /*  Preferred timing is the detailed descriptor, and the display is RGB
        colour with sRGB as the default.  */
    Out[24] = 0x0A;

    /*  Chromaticity: sRGB primaries and D65 white point.  */
    const UCHAR chromaticity[10] = {0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54};
    RtlCopyMemory(&Out[25], chromaticity, sizeof(chromaticity));

    /*  Established timings: none. The mode list supplies them.  */
    Out[35] = 0;
    Out[36] = 0;
    Out[37] = 0;

    /*  Standard timings: none.  */
    for (UINT32 index = 38; index < 54; index++) {
        Out[index] = 0x01;
    }

    /*  Detailed timing: the requested mode when its pixel clock fits, else a
        1080p60 placeholder. The mode list still carries the real modes.  */
    UINT32 h_blank = (Width / 8) + 160;
    h_blank &= ~7u;
    UINT32 v_blank = (Height / 32) + 20;
    const UINT64 pixel_clock_hz =
        ((UINT64)Width + h_blank) * ((UINT64)Height + v_blank) * RefreshMilliHz / 1000;
    UINT32 pixel_clock_10khz = (UINT32)(pixel_clock_hz / 10000);
    UINT32 timing_width = Width;
    UINT32 timing_height = Height;
    if (pixel_clock_10khz > OYNA_EDID_MAX_PIXEL_CLOCK_10KHZ) {
        timing_width = 1920;
        timing_height = 1080;
        h_blank = 280;
        v_blank = 45;
        pixel_clock_10khz = 14850;
    }
    OynaEdidDetailedTiming(&Out[54],
                           timing_width,
                           timing_height,
                           RefreshMilliHz,
                           pixel_clock_10khz,
                           h_blank,
                           v_blank,
                           h_blank / 4,
                           h_blank / 5,
                           3,
                           5);

    /*  Monitor name.  */
    OynaEdidTextDescriptor(&Out[72], 0xFC, "Oyna Virtual");

    /*  Range limits, so Windows accepts the modes the driver offers. The
        vertical range is the requested rate with headroom either side, because
        a panel that reports exactly one rate makes Windows refuse a mode that
        differs by a millihertz.  */
    RtlZeroMemory(&Out[90], 18);
    Out[90 + 3] = 0xFD;
    Out[90 + 5] = (UCHAR)((RefreshMilliHz / 1000) > 24 ? (RefreshMilliHz / 1000) - 24 : 24);
    Out[90 + 6] = (UCHAR)((RefreshMilliHz / 1000) + 24 > 255 ? 255 : (RefreshMilliHz / 1000) + 24);
    const UINT32 h_rate_khz = (Width + h_blank) * (RefreshMilliHz / 1000) / 1000;
    Out[90 + 7] = (UCHAR)(h_rate_khz > 30 ? h_rate_khz - 30 : 30);
    Out[90 + 8] = (UCHAR)(h_rate_khz + 30 > 255 ? 255 : h_rate_khz + 30);
    const UINT32 max_clock_10mhz = (UINT32)(pixel_clock_hz / 10000000);
    /*  A zero here reads as "no maximum" to some parsers and as invalid to
        others, and a small mode rounds down to zero. One 10 MHz step is the
        smallest honest answer.  */
    Out[90 + 9] = (UCHAR)(max_clock_10mhz < 1
                              ? 1
                              : (max_clock_10mhz > OYNA_EDID_MAX_PIXEL_CLOCK_10MHZ
                                     ? OYNA_EDID_MAX_PIXEL_CLOCK_10MHZ
                                     : max_clock_10mhz));
    Out[90 + 10] = 0x01;
    Out[90 + 11] = 0x0A;
    for (UINT32 index = 12; index < 18; index++) {
        Out[90 + index] = 0x20;
    }

    /*  Serial number as text, so two virtual monitors are distinguishable.
        Written by hand rather than with RtlStringCchPrintfA, which is a kernel
        header this user-mode driver does not include.  */
    char serial_text[13] = {};
    for (UINT32 index = 0; index < 8; index++) {
        const UINT32 nibble = (Serial >> (28 - index * 4)) & 0xF;
        serial_text[index] = (char)(nibble < 10 ? '0' + nibble : 'A' + (nibble - 10));
    }
    OynaEdidTextDescriptor(&Out[108], 0xFF, serial_text);

    Out[126] = 0; /* no extension blocks */
    Out[127] = OynaEdidChecksum(Out);

    return STATUS_SUCCESS;
}
