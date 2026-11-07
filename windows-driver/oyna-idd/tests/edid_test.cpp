/*++

    Checks the EDID the driver hands Windows.

    An EDID Windows rejects means no monitor, and the failure is silent: the
    adapter arrives, the monitor does not, and nothing says why. These checks
    are the cheap way to find that out without test signing and a reboot.

    Built and run by test.ps1.

--*/

#include <windows.h>
#include <wudfwdm.h>
#include <ntstatus.h>

#include <stdio.h>
#include <string.h>

#include "../driver/Edid.h"

static int g_Failures = 0;
static int g_Checks = 0;

static void Check(bool Condition, const char *What, const char *Detail)
{
    g_Checks++;
    if (!Condition) {
        g_Failures++;
        printf("  FAIL  %s%s%s\n", What, Detail != nullptr ? ": " : "", Detail != nullptr ? Detail : "");
    }
}

static UCHAR Sum(const UCHAR *Block, UINT32 Count)
{
    UCHAR sum = 0;
    for (UINT32 index = 0; index < Count; index++) {
        sum = (UCHAR)(sum + Block[index]);
    }
    return sum;
}

/*  The 18-byte descriptor at `offset` is a display descriptor when its first
    two bytes are zero; otherwise it is a detailed timing descriptor.  */
static bool IsDisplayDescriptor(const UCHAR *Block, UINT32 Offset)
{
    return Block[Offset] == 0 && Block[Offset + 1] == 0;
}

static UCHAR DescriptorTag(const UCHAR *Block, UINT32 Offset)
{
    return Block[Offset + 3];
}

static void CheckMode(UINT32 Width, UINT32 Height, UINT32 RefreshMilliHz, UINT32 Serial)
{
    char label[96];
    snprintf(label, sizeof(label), "%ux%u@%u.%03u serial %08X",
             Width, Height, RefreshMilliHz / 1000, RefreshMilliHz % 1000, Serial);
    printf("%s\n", label);

    UCHAR edid[OYNA_EDID_SIZE];
    memset(edid, 0xAA, sizeof(edid));
    const NTSTATUS status = OynaBuildEdid(Width, Height, RefreshMilliHz, Serial, edid);
    Check(status == STATUS_SUCCESS, "OynaBuildEdid succeeds", nullptr);
    if (status != STATUS_SUCCESS) {
        return;
    }

    /*  Header.  */
    const UCHAR header[8] = {0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00};
    Check(memcmp(edid, header, sizeof(header)) == 0, "header", nullptr);

    /*  The whole block sums to zero, which is what Windows checks first.  */
    Check(Sum(edid, OYNA_EDID_SIZE) == 0, "checksum", nullptr);

    /*  Manufacturer "OYN" and the product code.  */
    Check(edid[8] == 0x2C && edid[9] == 0x4E, "manufacturer is OYN", nullptr);
    Check(edid[10] == 0x01 && edid[11] == 0x00, "product code", nullptr);

    /*  Serial, little-endian.  */
    const UINT32 serial = (UINT32)edid[12] | ((UINT32)edid[13] << 8) | ((UINT32)edid[14] << 16) |
                          ((UINT32)edid[15] << 24);
    Check(serial == Serial, "serial number", nullptr);

    /*  EDID 1.4, digital input.  */
    Check(edid[18] == 1 && edid[19] == 4, "EDID version 1.4", nullptr);
    Check((edid[20] & 0x80) != 0, "digital input", nullptr);

    /*  The first descriptor is the preferred timing, and it must be a timing
        rather than a display descriptor or Windows ignores it.  */
    Check(!IsDisplayDescriptor(edid, 54), "first descriptor is a timing", nullptr);
    const UINT32 pixel_clock_10khz = (UINT32)edid[54] | ((UINT32)edid[55] << 8);
    Check(pixel_clock_10khz != 0, "preferred timing has a pixel clock", nullptr);

    /*  The preferred timing's active size is the requested mode, unless the
        pixel clock did not fit and the generator fell back to 1080p60.  */
    const UINT32 timing_width = (UINT32)edid[56] | (((UINT32)edid[58] >> 4) << 8);
    const UINT32 timing_height = (UINT32)edid[59] | (((UINT32)edid[61] >> 4) << 8);
    const UINT64 pixel_clock_hz = (UINT64)pixel_clock_10khz * 10000;
    const bool fits = pixel_clock_hz >= (UINT64)Width * Height * (RefreshMilliHz / 1000);
    if (fits) {
        Check(timing_width == Width, "preferred timing width", nullptr);
        Check(timing_height == Height, "preferred timing height", nullptr);
    } else {
        Check(timing_width == 1920 && timing_height == 1080,
              "an oversized mode falls back to 1080p60", nullptr);
    }

    /*  Monitor name, range limits and serial text, in that order.  */
    Check(IsDisplayDescriptor(edid, 72) && DescriptorTag(edid, 72) == 0xFC,
          "monitor name descriptor", nullptr);
    Check(memcmp(&edid[72 + 5], "Oyna Virtual", 12) == 0, "monitor name text", nullptr);

    Check(IsDisplayDescriptor(edid, 90) && DescriptorTag(edid, 90) == 0xFD,
          "range limits descriptor", nullptr);
    const UINT32 min_rate = edid[90 + 5];
    const UINT32 max_rate = edid[90 + 6];
    const UINT32 requested_hz = RefreshMilliHz / 1000;
    /*  The range-limits descriptor's rate fields are single bytes, so a mode
        above 255 Hz cannot be described by it. Windows takes the mode list from
        the driver rather than from these limits — Microsoft's own sample
        advertises 144 Hz under a 155 Hz ceiling — so the mode still works and
        the descriptor is only a hint.  */
    if (requested_hz <= 255) {
        Check(min_rate <= requested_hz && requested_hz <= max_rate,
              "range limits cover the requested rate", nullptr);
    }
    Check(edid[90 + 9] != 0, "range limits have a maximum pixel clock", nullptr);

    Check(IsDisplayDescriptor(edid, 108) && DescriptorTag(edid, 108) == 0xFF,
          "serial text descriptor", nullptr);
    char expected_serial[9];
    snprintf(expected_serial, sizeof(expected_serial), "%08X", Serial);
    Check(memcmp(&edid[108 + 5], expected_serial, 8) == 0, "serial text", nullptr);

    /*  No extension blocks, and the last byte is the checksum.  */
    Check(edid[126] == 0, "no extension blocks", nullptr);
}

int main()
{
    printf("Oyna EDID checks\n\n");

    /*  The viewers this exists for, plus the edges of the accepted range.  */
    CheckMode(2732, 2048, 120000, 0x00000001); /* iPad Pro 12.9" */
    CheckMode(2560, 1440, 240000, 0x00000002); /* 240 Hz gaming monitor */
    CheckMode(1920, 1080, 60000, 0x00000003);  /* the fallback */
    CheckMode(3840, 2160, 240000, 0x00000004); /* 4K 240 Hz: clock does not fit */
    CheckMode(1280, 720, 59940, 0x00000005);   /* 59.94 Hz, not 60 */
    CheckMode(320, 200, 24000, 0x00000006);    /* the smallest accepted */
    CheckMode(8192, 8192, 480000, 0x00000007); /* the largest accepted */

    /*  Out-of-range geometry is refused rather than silently clamped, so the
        host learns the add failed instead of getting a monitor it did not ask
        for.  */
    printf("refusals\n");
    UCHAR edid[OYNA_EDID_SIZE];
    Check(OynaBuildEdid(0, 1080, 60000, 1, edid) == STATUS_INVALID_PARAMETER,
          "zero width is refused", nullptr);
    Check(OynaBuildEdid(1920, 0, 60000, 1, edid) == STATUS_INVALID_PARAMETER,
          "zero height is refused", nullptr);
    Check(OynaBuildEdid(1920, 1080, 1000, 1, edid) == STATUS_INVALID_PARAMETER,
          "a 1 Hz refresh is refused", nullptr);
    Check(OynaBuildEdid(1920, 1080, 60000, 1, nullptr) == STATUS_INVALID_PARAMETER,
          "a null buffer is refused", nullptr);

    printf("\n%d checks, %d failures\n", g_Checks, g_Failures);
    return g_Failures == 0 ? 0 : 1;
}
