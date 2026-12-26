//! Retro-NES transfer control. The Script frame is prepared once per actor.

use std::{
    hint::black_box,
    sync::{Arc, Mutex},
    time::Instant,
};

use kagari::{Engine, Executable, ModuleBuilder, Result};

use super::sample;

const PIXELS: usize = 256 * 240;
const CAPACITY: usize = 512;
// Time whole groups only. The old audio loop would overrun for counts 511 and 512.
const COUNT: usize = 375;

struct Scratch {
    rgb: Vec<i32>,
    samples: Vec<i32>,
}

struct Media {
    sink: Sink,
    scratch: Option<Scratch>,
}

impl Media {
    fn video(&mut self, pixels: &[i32]) {
        assert_eq!(pixels.len(), PIXELS);
        if let Some(copy) = &mut self.scratch {
            copy.rgb.copy_from_slice(pixels);
            self.sink.video(0, &copy.rgb);
        } else {
            self.sink.video(0, pixels);
        }
    }

    fn audio(&mut self, samples: &[i32], count: i32) -> i32 {
        let Ok(len) = usize::try_from(count) else {
            return -1;
        };
        if len > samples.len() || len > self.sink.pcm.len() {
            return -1;
        }
        let prefix = &samples[..len];
        if let Some(copy) = &mut self.scratch {
            copy.samples[..len].copy_from_slice(prefix);
            self.sink.audio(0, &copy.samples[..len]);
        } else {
            self.sink.audio(0, prefix);
        }
        count
    }
}

struct Sink {
    rgba: Vec<u8>,
    pcm: Vec<i16>,
    video_calls: usize,
    audio_calls: usize,
}

impl Sink {
    fn new() -> Self {
        Self {
            rgba: vec![0; PIXELS * 4],
            pcm: vec![i16::MIN; CAPACITY],
            video_calls: 0,
            audio_calls: 0,
        }
    }

    fn video(&mut self, offset: usize, pixels: &[i32]) {
        self.video_calls += 1;
        let dst = &mut self.rgba[offset * 4..(offset + pixels.len()) * 4];
        for (dst, &pixel) in dst.as_chunks_mut::<4>().0.iter_mut().zip(pixels) {
            *dst = [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8, 255];
        }
    }

    fn audio(&mut self, offset: usize, samples: &[i32]) {
        self.audio_calls += 1;
        let dst = &mut self.pcm[offset..offset + samples.len()];
        for (dst, &value) in dst.iter_mut().zip(samples) {
            *dst = value.clamp(-32767, 32767) as i16;
        }
    }
}

fn span(
    module: &mut ModuleBuilder,
    name: &str,
    sink: &Arc<Mutex<Media>>,
    write: impl Fn(&mut Sink, usize, &[i32]) + Send + Sync + 'static,
) -> Result<()> {
    let sink = sink.clone();
    module.func(
        name,
        move |offset: i32,
              a: i32,
              b: i32,
              c: i32,
              d: i32,
              e: i32,
              f: i32,
              g: i32,
              h: i32,
              i: i32,
              j: i32,
              k: i32,
              l: i32,
              m: i32,
              n: i32,
              o: i32| {
            let mut sink = sink.lock().unwrap();
            write(
                &mut sink.sink,
                offset as usize,
                &[a, b, c, d, e, f, g, h, i, j, k, l, m, n, o],
            );
        },
    )
}

pub(super) fn run() -> Result<()> {
    let media = Arc::new(Mutex::new(Media {
        sink: Sink::new(),
        scratch: None,
    }));
    let start = Instant::now();
    let engine = Engine::builder()
        .module("media", |m| {
            m.func("step", |i: i32| i + 1)?;
            span(m, "video_span", &media, Sink::video)?;
            span(m, "audio_span", &media, Sink::audio)?;
            let video = media.clone();
            m.func("video_bulk", move |rgb: &[i32]| {
                video.lock().unwrap().video(rgb)
            })?;
            let audio = media.clone();
            m.func("audio_bulk", move |pcm: &[i32], n: i32| {
                audio.lock().unwrap().audio(pcm, n)
            })
        })?
        .build()?;
    let program = engine.compile(include_str!("media.kgr"))?;
    println!(
        "media_setup,install_compile_ns={}",
        start.elapsed().as_nanos()
    );
    let prepare = program.bind::<(Vec<i32>, Vec<i32>), ()>("prepare")?;
    let scalar = program.bind::<(i32,), i32>("scalar")?;
    let span = program.bind::<(i32,), i32>("frame_span")?;
    let bulk = program.bind::<(i32,), i32>("frame_bulk")?;
    let block = program.bind::<(i32,), i32>("block")?;

    let rgb: Vec<_> = (0..PIXELS as i32).map(|i| i * 257).collect();
    let pcm: Vec<_> = (0..CAPACITY as i32).map(|i| i * 257 - 48000).collect();
    let rgba: Vec<_> = rgb
        .iter()
        .flat_map(|v| {
            let [_, r, g, b] = v.to_be_bytes();
            [r, g, b, 255]
        })
        .collect();
    let samples: Vec<_> = pcm
        .iter()
        .map(|&v| {
            i16::try_from(v)
                .unwrap_or(if v < 0 { i16::MIN } else { i16::MAX })
                .max(-32767)
        })
        .collect();

    let mut actor = program.actor();
    actor.call(prepare, (rgb.clone(), pcm.clone()))?;
    sample(
        "media_scalar,host_calls=4096",
        || actor.call(scalar, (4096,)).unwrap(),
        |n| assert_eq!(*n, 4096),
    );

    let mut video_out = vec![0; PIXELS * 4];
    let mut audio_out = vec![0; COUNT];
    for (name, frame, video_calls, audio_calls) in [
        ("frame_span", span, PIXELS / 15, COUNT / 15),
        ("frame_copy", bulk, 1, 1),
        ("frame_loan", bulk, 1, 1),
    ] {
        let copy = name == "frame_copy";
        media.lock().unwrap().scratch = copy.then(|| Scratch {
            rgb: vec![0; PIXELS],
            samples: vec![i32::MIN; CAPACITY],
        });
        for copy_out in [false, true] {
            let label = format!("{name},copy_out={copy_out},samples={COUNT}");
            sample(
                &label,
                || {
                    let count = actor.call(frame, (COUNT as i32,)).unwrap();
                    if copy_out {
                        let sink = &media.lock().unwrap().sink;
                        video_out.copy_from_slice(&sink.rgba);
                        audio_out.copy_from_slice(&sink.pcm[..count as usize]);
                        black_box((&video_out, &audio_out));
                    }
                    count
                },
                |&count| {
                    assert_eq!(count as usize, COUNT);
                    let mut media = media.lock().unwrap();
                    if let Some(copy) = &mut media.scratch {
                        assert_eq!(copy.rgb, rgb);
                        assert_eq!(copy.samples[..COUNT], pcm[..COUNT]);
                        assert!(copy.samples[COUNT..].iter().all(|&s| s == i32::MIN));
                        copy.rgb.fill(-1);
                        copy.samples.fill(i32::MIN);
                    }
                    let sink = &mut media.sink;
                    assert_eq!(
                        (sink.video_calls, sink.audio_calls),
                        (video_calls, audio_calls)
                    );
                    assert_eq!(sink.rgba, rgba);
                    assert_eq!(sink.pcm[..COUNT], samples[..COUNT]);
                    assert!(sink.pcm[COUNT..].iter().all(|&v| v == i16::MIN));
                    sink.rgba.fill(0);
                    sink.pcm.fill(i16::MIN);
                    sink.video_calls = 0;
                    sink.audio_calls = 0;
                },
            );
            if copy_out {
                assert_eq!(video_out, rgba);
                assert_eq!(audio_out, samples[..COUNT]);
            }
            println!(
                "{label},video_calls={video_calls},audio_calls={audio_calls},sink_locks={},staging_bytes={},output_bytes={}",
                video_calls + audio_calls + usize::from(copy_out),
                if copy {
                    (PIXELS + COUNT) * size_of::<i32>()
                } else {
                    0
                },
                if copy_out {
                    rgba.len() + size_of_val(&audio_out[..])
                } else {
                    0
                }
            );
        }
        if name != "frame_span" {
            for n in [-1, 0, 367, 511, 512, 513] {
                let actual = actor.call(block, (n,))?;
                let expected = if (0..=CAPACITY as i32).contains(&n) {
                    n
                } else {
                    -1
                };
                assert_eq!(actual, expected);
                let len = expected.max(0) as usize;
                let mut media = media.lock().unwrap();
                let sink = &mut media.sink;
                assert_eq!(sink.audio_calls, usize::from(len > 0));
                assert_eq!(sink.pcm[..len], samples[..len]);
                assert!(sink.pcm[len..].iter().all(|&s| s == i16::MIN));
                sink.pcm.fill(i16::MIN);
                sink.audio_calls = 0;
                if let Some(copy) = &mut media.scratch {
                    assert_eq!(copy.samples[..len], pcm[..len]);
                    assert!(copy.samples[len..].iter().all(|&s| s == i32::MIN));
                    copy.samples.fill(i32::MIN);
                }
            }
        }
    }
    assert_eq!((actor.jit_entries(), actor.aot_entries()), (0, 0));
    Ok(())
}
