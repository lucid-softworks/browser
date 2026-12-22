//! A streaming WebM segment. Each frame is an independent AV1 keyframe in
//! its own cluster, so requestData can flush immediately without seeking.
use base64::{engine::general_purpose::STANDARD, Engine as _};
use rav1e::prelude::*;
use serde_json::{json, Value};

fn element(id: u32, data: &[u8]) -> Vec<u8> {
    let mut out = id.to_be_bytes()[(id.leading_zeros() / 8) as usize..].to_vec();
    // Four-byte EBML sizes cover every bounded frame.
    out.extend_from_slice(&(0x1000_0000 | data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    out
}
fn header(w: usize, h: usize, codec: &[u8], audio: bool) -> Vec<u8> {
    let mut out = element(
        0x1a45dfa3,
        &[
            element(0x4286, &[1]),
            element(0x42f7, &[1]),
            element(0x42f2, &[4]),
            element(0x42f3, &[8]),
            element(0x4282, b"webm"),
            element(0x4287, &[4]),
            element(0x4285, &[2]),
        ]
        .concat(),
    );
    out.extend_from_slice(&[
        0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ]);
    out.extend(element(
        0x1549a966,
        &[
            element(0x2ad7b1, &1_000_000u32.to_be_bytes()),
            element(0x4d80, b"Lucid"),
            element(0x5741, b"Lucid"),
        ]
        .concat(),
    ));
    let video = [
        element(0xb0, &(w as u16).to_be_bytes()),
        element(0xba, &(h as u16).to_be_bytes()),
    ]
    .concat();
    let track = [
        element(0xd7, &[1]),
        element(0x73c5, &[1]),
        element(0x83, &[1]),
        element(0x86, b"V_AV1"),
        element(0x63a2, codec),
        element(0xe0, &video),
    ]
    .concat();
    let mut tracks = Vec::new();
    if !codec.is_empty() {
        tracks.extend(element(0xae, &track));
    }
    if audio {
        let mut private = b"OpusHead".to_vec();
        private.extend([1, 1]);
        private.extend(312u16.to_le_bytes());
        private.extend(48_000u32.to_le_bytes());
        private.extend([0, 0, 0]);
        let settings = [element(0xb5, &48000f64.to_be_bytes()), element(0x9f, &[1])].concat();
        let track = [
            element(0xd7, &[2]),
            element(0x73c5, &[2]),
            element(0x83, &[2]),
            element(0x86, b"A_OPUS"),
            element(0x63a2, &private),
            element(0x56aa, &6_500_000u32.to_be_bytes()),
            element(0x56bb, &80_000_000u32.to_be_bytes()),
            element(0xe1, &settings),
        ]
        .concat();
        tracks.extend(element(0xae, &track));
    }
    out.extend(element(0x1654ae6b, &tracks));
    out
}

fn dimension(value: &Value, limit: usize) -> Result<usize, String> {
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (1..=limit).contains(n))
        .ok_or_else(|| "Invalid video dimensions".into())
}
pub(super) fn av1(a: &Value) -> Result<(Vec<u8>, Vec<u8>), String> {
    let width = dimension(&a["width"], 640)?;
    let height = dimension(&a["height"], 360)?;
    let w = dimension(&a["outputWidth"], 640)?.max(16);
    let h = dimension(&a["outputHeight"], 360)?.max(16);

    let raw = a["rgba"]
        .as_str()
        .filter(|data| data.len() == (width * height * 4).div_ceil(3) * 4)
        .ok_or("Invalid video frame")?;
    let bytes = STANDARD.decode(raw).map_err(|_| "Invalid pixel encoding")?;
    if bytes.len() != width * height * 4 {
        return Err("Incorrect video buffer size".into());
    }
    let mut config = EncoderConfig::with_speed_preset(10);
    config.width = w;
    config.height = h;
    config.low_latency = true;
    config.quantizer = 100;
    config.chroma_sampling = ChromaSampling::Cs420;
    let mut encoder: Context<u8> = Config::new()
        .with_threads(1)
        .with_encoder_config(config)
        .new_context()
        .map_err(|e| e.to_string())?;
    let mut frame = encoder.new_frame();
    // BT.601 limited range, averaging the chroma of each 2x2 block.
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let (mut u, mut v, mut count) = (0, 0, 0);
            for py in y..(y + 2).min(h) {
                for px in x..(x + 2).min(w) {
                    let p = 4 * ((py * height / h) * width + px * width / w);
                    let (r, g, b) = (bytes[p] as i32, bytes[p + 1] as i32, bytes[p + 2] as i32);
                    let index = py * frame.planes[0].cfg.stride + px;
                    frame.planes[0].data_origin_mut()[index] =
                        (16 + ((66 * r + 129 * g + 25 * b + 128) >> 8)) as u8;
                    u += -38 * r - 74 * g + 112 * b;
                    v += 112 * r - 94 * g - 18 * b;
                    count += 1;
                }
            }
            for (plane, value) in frame.planes[1..3].iter_mut().zip([u, v]) {
                let index = y / 2 * plane.cfg.stride + x / 2;
                plane.data_origin_mut()[index] = (128 + ((value / count + 128) >> 8)) as u8;
            }
        }
    }
    let out = if a["first"] == true {
        header(
            w,
            h,
            &encoder.container_sequence_header(),
            a["audio"] == true,
        )
    } else {
        vec![]
    };
    encoder.send_frame(frame).map_err(|e| e.to_string())?;
    encoder.flush();
    let packet = encoder.receive_packet().map_err(|e| e.to_string())?;
    Ok((out, packet.data))
}
pub(super) fn encode(a: &Value) -> Result<Value, String> {
    let time = a["time"].as_u64().ok_or("Expected timestamp")?;
    let (mut out, data) = av1(a)?;
    let mut block = vec![0x81, 0, 0, 0x80];
    block.extend(data);
    out.extend(element(
        0x1f43b675,
        &[element(0xe7, &time.to_be_bytes()), element(0xa3, &block)].concat(),
    ));
    Ok(json!(STANDARD.encode(out)))
}

/// Encoder history belongs to the consuming stream and is discarded on stop.
pub(super) struct AudioEncoder(opus_pure::OpusEncoder);
impl AudioEncoder {
    pub(super) fn new() -> Result<Self, String> {
        opus_pure::OpusEncoder::new(48000, 1, opus_pure::Application::Audio)
            .map(Self)
            .map_err(|err| err.to_string())
    }
    pub(super) fn encode(&mut self, a: &Value) -> Result<Value, String> {
        let raw = a["pcm"]
            .as_str()
            .filter(|v| v.len() <= 25600)
            .ok_or("Invalid audio frame")?;
        let bytes = STANDARD.decode(raw).map_err(|_| "Invalid audio encoding")?;
        if bytes.is_empty() || bytes.len() % 1920 != 0 {
            return Err("Expected 20 ms audio packets".into());
        }
        let mut out = if a["first"] == true && a["audioOnly"] == true {
            header(0, 0, &[], true)
        } else {
            vec![]
        };
        let mut time = a["time"]
            .as_u64()
            .filter(|v| *v < i64::MAX as u64)
            .ok_or("Invalid audio timestamp")?;
        for packet in bytes.as_chunks::<1920>().0 {
            let samples = packet
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b))
                .collect::<Vec<_>>();
            let mut encoded = [0u8; 1275];
            let size = self
                .0
                .encode_s16(&samples, 960, &mut encoded)
                .map_err(|e| e.to_string())?;
            let mut block = vec![0x82, 0, 0, 0x80];
            block.extend_from_slice(&encoded[..size]);
            out.extend(element(
                0x1f43b675,
                &[element(0xe7, &time.to_be_bytes()), element(0xa3, &block)].concat(),
            ));
            time += 20;
        }
        Ok(json!(STANDARD.encode(out)))
    }
}
