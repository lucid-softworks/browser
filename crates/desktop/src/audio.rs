//! The host device converts our interleaved stereo stream to its native
//! format. Never block the device callback on a busy decoder.
use maudio::{
    audio::sample_rate::SampleRate,
    device::{
        device_builder::{DeviceBuilder, DeviceBuilderOps},
        Device,
    },
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const RATE: u32 = 48000;
type Queue = Arc<Mutex<VecDeque<[f32; 2]>>>;
struct Output {
    _device: Device<f32>,
    queue: Queue,
}

impl engine::AudioOutput for Output {
    fn sample_rate(&self) -> u32 {
        RATE
    }
    fn write(&mut self, frames: &[[f32; 2]]) {
        let mut queue = self.queue.lock().unwrap();
        queue.extend(frames);
        let excess = queue.len().saturating_sub(RATE as usize / 5);
        queue.drain(..excess);
    }
    fn clear(&mut self) {
        self.queue.lock().unwrap().clear()
    }
}

pub fn open() -> Option<Box<dyn engine::AudioOutput>> {
    let queue: Queue = Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize / 4)));
    let reader = queue.clone();
    let mut device = DeviceBuilder::playback()
        .f32()
        .playback_channels(2)
        .sample_rate(SampleRate::Sr48000)
        .with_callback(move |_, data| render(data, &reader))
        .ok()?;
    device.device_start().ok()?;
    Some(Box::new(Output {
        _device: device,
        queue,
    }))
}

fn render(data: &mut [f32], queue: &Queue) {
    data.fill(0.);
    let Ok(mut queue) = queue.try_lock() else {
        return;
    };
    let n = queue.len().min(data.len() / 2);
    for (frame, pcm) in data.as_chunks_mut::<2>().0.iter_mut().zip(queue.drain(..n)) {
        *frame = pcm;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_channels_and_underrun() {
        let queue: Queue = Default::default();
        queue.lock().unwrap().push_back([0.25, -0.5]);
        let mut out = [1f32; 6];
        render(&mut out, &queue);
        assert_eq!(out, [0.25, -0.5, 0., 0., 0., 0.]);
        let _busy = queue.lock().unwrap();
        render(&mut out, &queue);
        assert_eq!(out, [0.; 6]);
    }
}
