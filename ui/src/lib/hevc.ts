// HEVC helpers for the OYN2 viewer.
//
// The Windows host emits Annex-B access units with VPS/SPS/PPS in-band on
// keyframes. WebKit's in-band HEVC path has been unreliable at high frame
// rates, so the viewer converts the first keyframe's parameter sets into an
// HEVCDecoderConfigurationRecord and feeds WebCodecs length-prefixed NAL units
// instead. H.264 continues to use the host's original Annex-B stream.

export type HevcNalUnit = {
  type: number;
  data: Uint8Array;
};

export type HevcSpsInfo = {
  profileSpace: number;
  tierFlag: number;
  profileIdc: number;
  compatibilityFlags: number;
  constraintFlags: Uint8Array;
  levelIdc: number;
  numTemporalLayers: number;
};

class BitReader {
  private bit = 0;

  constructor(private readonly data: Uint8Array) {}

  read(count: number): number {
    let value = 0;
    for (let index = 0; index < count; index += 1) {
      const byte = this.data[this.bit >> 3] ?? 0;
      const shift = 7 - (this.bit & 7);
      value = value * 2 + ((byte >> shift) & 1);
      this.bit += 1;
    }
    return value;
  }
}

function removeEmulationPrevention(data: Uint8Array): Uint8Array {
  const out = new Uint8Array(data.length);
  let written = 0;
  let zeros = 0;
  for (const byte of data) {
    if (zeros >= 2 && byte === 3) {
      zeros = 0;
      continue;
    }
    out[written] = byte;
    written += 1;
    zeros = byte === 0 ? zeros + 1 : 0;
  }
  return out.subarray(0, written);
}

export function splitAnnexB(data: Uint8Array): HevcNalUnit[] {
  const nals: Array<{ startCode: number; payloadStart: number }> = [];
  let index = 0;
  while (index + 3 <= data.length) {
    if (
      index + 4 <= data.length &&
      data[index] === 0 &&
      data[index + 1] === 0 &&
      data[index + 2] === 0 &&
      data[index + 3] === 1
    ) {
      nals.push({ startCode: index, payloadStart: index + 4 });
      index += 4;
    } else if (data[index] === 0 && data[index + 1] === 0 && data[index + 2] === 1) {
      nals.push({ startCode: index, payloadStart: index + 3 });
      index += 3;
    } else {
      index += 1;
    }
  }

  const units: HevcNalUnit[] = [];
  for (let unit = 0; unit < nals.length; unit += 1) {
    const cur = nals[unit];
    if (!cur) continue;
    const start = cur.payloadStart;
    const nextStartCode = nals[unit + 1]?.startCode ?? data.length;
    let end = nextStartCode;
    while (end > start && data[end - 1] === 0) {
      end -= 1;
    }
    if (end <= start) {
      continue;
    }
    units.push({
      type: ((data[start] ?? 0) >> 1) & 0x3f,
      data: data.subarray(start, end),
    });
  }
  return units;
}

export function parseHevcSps(sps: Uint8Array): HevcSpsInfo | null {
  if (sps.length < 5) {
    return null;
  }
  try {
    const reader = new BitReader(removeEmulationPrevention(sps.subarray(2)));
    reader.read(4); // sps_video_parameter_set_id
    const maxSubLayersMinusOne = reader.read(3);
    reader.read(1); // sps_temporal_id_nesting_flag
    const profileSpace = reader.read(2);
    const tierFlag = reader.read(1);
    const profileIdc = reader.read(5);
    const compatibilityFlags = reader.read(32);
    const constraintFlags = new Uint8Array(6);
    for (let index = 0; index < constraintFlags.length; index += 1) {
      constraintFlags[index] = reader.read(8);
    }
    const levelIdc = reader.read(8);
    return {
      profileSpace,
      tierFlag,
      profileIdc,
      compatibilityFlags,
      constraintFlags,
      levelIdc,
      numTemporalLayers: maxSubLayersMinusOne + 1,
    };
  } catch (err: unknown) {
    console.debug("Malformed or truncated SPS bitstream:", err);
    return null;
  }
}

export function buildHevcDescription(nals: HevcNalUnit[]): Uint8Array | null {
  const vps = nals.filter((nal) => nal.type === 32);
  const sps = nals.filter((nal) => nal.type === 33);
  const pps = nals.filter((nal) => nal.type === 34);
  const firstSps = sps[0];
  if (!firstSps || vps.length === 0 || pps.length === 0) {
    return null;
  }
  const info = parseHevcSps(firstSps.data);
  if (!info) {
    return null;
  }

  const arrays = [
    { type: 32, units: vps },
    { type: 33, units: sps },
    { type: 34, units: pps },
  ];
  let size = 23;
  for (const array of arrays) {
    size += 3;
    for (const unit of array.units) {
      if (unit.data.length > 65_535) {
        return null;
      }
      size += 2 + unit.data.length;
    }
  }

  const out = new Uint8Array(size);
  const view = new DataView(out.buffer);
  let offset = 0;
  out[offset] = 1; // configurationVersion
  offset += 1;
  out[offset] =
    ((info.profileSpace & 3) << 6) | ((info.tierFlag & 1) << 5) | (info.profileIdc & 0x1f);
  offset += 1;
  view.setUint32(offset, info.compatibilityFlags >>> 0);
  offset += 4;
  out.set(info.constraintFlags, offset);
  offset += 6;
  out[offset] = info.levelIdc;
  offset += 1;
  view.setUint16(offset, 0xf000); // min_spatial_segmentation_idc = 0
  offset += 2;
  out[offset] = 0xfc; // parallelismType = 0
  offset += 1;
  out[offset] = 0xfd; // chromaFormat = 1 (4:2:0)
  offset += 1;
  out[offset] = 0xf8; // bitDepthLumaMinus8 = 0
  offset += 1;
  out[offset] = 0xf8; // bitDepthChromaMinus8 = 0
  offset += 1;
  view.setUint16(offset, 0); // avgFrameRate
  offset += 2;
  out[offset] = (((info.numTemporalLayers & 7) << 3) | (1 << 2) | 3) & 0xff; // constantFrameRate=0, nested=1, 4-byte lengths
  offset += 1;
  out[offset] = arrays.length;
  offset += 1;

  for (const array of arrays) {
    out[offset] = 0x80 | array.type;
    offset += 1;
    view.setUint16(offset, array.units.length);
    offset += 2;
    for (const unit of array.units) {
      view.setUint16(offset, unit.data.length);
      offset += 2;
      out.set(unit.data, offset);
      offset += unit.data.length;
    }
  }
  return out;
}

export function hevcCodecFromSps(sps: Uint8Array): string | null {
  const info = parseHevcSps(sps);
  if (!info) {
    return null;
  }
  return `hvc1.1.6.L${info.levelIdc}.B0`;
}

export function toLengthPrefixed(data: Uint8Array, stripParameterSets: boolean): Uint8Array {
  // When a description carries VPS/SPS/PPS, keep only VCL NAL units
  // (types 0-31). Non-VCL NALs such as SEI (39) before the IDR make some
  // WebCodecs builds reject an otherwise valid keyframe.
  const units = splitAnnexB(data).filter((unit) => !stripParameterSets || unit.type < 32);
  let size = 0;
  for (const unit of units) {
    size += 4 + unit.data.length;
  }
  const out = new Uint8Array(size);
  const view = new DataView(out.buffer);
  let offset = 0;
  for (const unit of units) {
    view.setUint32(offset, unit.data.length);
    offset += 4;
    out.set(unit.data, offset);
    offset += unit.data.length;
  }
  return out;
}

export function hasHevcParameterSets(nals: HevcNalUnit[]): boolean {
  return (
    nals.some((nal) => nal.type === 32) &&
    nals.some((nal) => nal.type === 33) &&
    nals.some((nal) => nal.type === 34)
  );
}
