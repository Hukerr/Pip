//! CPU conversion of borrowed DXGI HDR rows to tightly packed, opaque BGRA.

use super::{
    DXGI_FORMAT, DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, HdrFilterMode,
    f16_to_f32, linear_to_srgb_u8, pq_to_scrgb_linear, reinhard, tone_map_scrgb_to_srgb,
};
use std::sync::LazyLock;
use std::thread;

// The scalar filter maps negative and non-finite values to black. In unsigned half
// bit order that's one contiguous suffix starting at +infinity, so share its slot.
const HALF_BLACK: u16 = 0x7c00;

fn half_codes(s: &[u8]) -> [usize; 3] {
    let code = |lo, hi| u16::from_le_bytes([lo, hi]).min(HALF_BLACK) as usize;
    [code(s[0], s[1]), code(s[2], s[3]), code(s[4], s[5])]
}

fn pq_codes(s: &[u8]) -> [usize; 3] {
    let packed = u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize;
    [packed & 1023, (packed >> 10) & 1023, (packed >> 20) & 1023]
}

static HALF_LINEAR: LazyLock<Box<[f32]>> =
    LazyLock::new(|| (0..HALF_BLACK).map(f16_to_f32).chain([0.0]).collect());
static PQ_LINEAR: LazyLock<[f32; 1024]> =
    LazyLock::new(|| std::array::from_fn(|i| pq_to_scrgb_linear(i as f32 / 1023.0)));

// Video's ACES curve is channel-independent, including the final sRGB rounding.
fn video_channel(x: f32) -> u8 {
    tone_map_scrgb_to_srgb(x, 0.0, 0.0, HdrFilterMode::Video).0
}

static HALF_VIDEO: LazyLock<Box<[u8]>> = LazyLock::new(|| {
    (0..=HALF_BLACK)
        .map(|i| video_channel(f16_to_f32(i)))
        .collect()
});
static PQ_VIDEO: LazyLock<[u8; 1024]> =
    LazyLock::new(|| std::array::from_fn(|i| video_channel(PQ_LINEAR[i])));

// Standard scales RGB by their joint luminance, so the final linear values aren't
// discrete input codes. The steepest sRGB slope is 12.92 * 255 < 4096. Each bin
// therefore contains at most one rounding transition. Locate its first f32 using
// the original scalar transfer function, without quantizing the channel itself.
const BINS: usize = 4096;
struct SrgbBin {
    base: u8,
    next: f32,
}

static SRGB: LazyLock<[SrgbBin; BINS]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let start = i as f32 / BINS as f32;
        let end = (i + 1) as f32 / BINS as f32;
        let base = linear_to_srgb_u8(start);
        let mut next = f32::INFINITY;
        if linear_to_srgb_u8(end) != base {
            // Positive floats have the same order as their unsigned bit patterns.
            let (mut lo, mut hi) = (start.to_bits(), end.to_bits());
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if linear_to_srgb_u8(f32::from_bits(mid)) == base {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            next = f32::from_bits(hi);
        }
        SrgbBin { base, next }
    })
});

pub(super) fn srgb_encoder() -> impl Fn(f32) -> u8 {
    let bins = &*SRGB;
    move |x| {
        // Decoded inputs are finite and nonnegative. The last bin saturates to 255.
        let index = (x * BINS as f32) as u32;
        let bin = &bins[(index as usize).min(BINS - 1)];
        bin.base + u8::from(x >= bin.next)
    }
}

fn standard(linear: &[f32]) -> impl Fn([usize; 3]) -> [u8; 4] + '_ {
    let encode = srgb_encoder();
    move |[r, g, b]| {
        let (r, g, b) = reinhard(linear[r], linear[g], linear[b]);
        [encode(b), encode(g), encode(r), 255]
    }
}

fn video(srgb: &[u8]) -> impl Fn([usize; 3]) -> [u8; 4] + '_ {
    move |[r, g, b]| [srgb[b], srgb[g], srgb[r], 255]
}

pub(super) fn convert(
    rows: &[&[u8]],
    width: usize,
    format: DXGI_FORMAT,
    filter: HdrFilterMode,
) -> Vec<u8> {
    // Resolve the filter, format and lazy tables once, outside the pixel loop.
    match (format, filter) {
        (DXGI_FORMAT_R16G16B16A16_FLOAT, HdrFilterMode::Standard) => {
            convert_rows::<8>(rows, width, half_codes, standard(&HALF_LINEAR))
        }
        (DXGI_FORMAT_R16G16B16A16_FLOAT, HdrFilterMode::Video) => {
            convert_rows::<8>(rows, width, half_codes, video(&HALF_VIDEO))
        }
        (DXGI_FORMAT_R10G10B10A2_UNORM, HdrFilterMode::Standard) => {
            convert_rows::<4>(rows, width, pq_codes, standard(&*PQ_LINEAR))
        }
        (DXGI_FORMAT_R10G10B10A2_UNORM, HdrFilterMode::Video) => {
            convert_rows::<4>(rows, width, pq_codes, video(&*PQ_VIDEO))
        }
        _ => unreachable!("expected an HDR staging format"),
    }
}

fn convert_rows<const PIXEL_BYTES: usize>(
    rows: &[&[u8]],
    width: usize,
    unpack: impl Fn(&[u8]) -> [usize; 3] + Sync,
    map: impl Fn([usize; 3]) -> [u8; 4] + Sync,
) -> Vec<u8> {
    let stride = width * 4;
    let mut out = vec![0; rows.len() * stride];
    let run = |src: &[&[u8]], dst: &mut [u8]| {
        for (row, dest) in src.iter().zip(dst.chunks_exact_mut(stride)) {
            for (s, d) in row.chunks_exact(PIXEL_BYTES).zip(dest.chunks_exact_mut(4)) {
                d.copy_from_slice(&map(unpack(s)));
            }
        }
    };

    // Adapters may already be running concurrently. Keep small jobs local and
    // use at most three extra workers, all joined before the mapping is released.
    let workers = if width * rows.len() >= 2_000_000 {
        thread::available_parallelism().map_or(1, |n| n.get().min(4).min(rows.len()))
    } else {
        1
    };
    if workers == 1 {
        run(rows, &mut out);
    } else {
        let band = rows.len().div_ceil(workers);
        thread::scope(|scope| {
            let mut bands = rows.chunks(band).zip(out.chunks_mut(band * stride));
            let (first, dst) = bands.next().unwrap();
            for (src, dst) in bands {
                scope.spawn(move || run(src, dst));
            }
            run(first, dst);
        });
    }
    out
}
