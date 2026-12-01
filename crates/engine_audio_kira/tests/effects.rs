//! Эффекты шин (Б-17) по настоящим отсчётам: свой вывод kira забирает `Renderer`, тест сам
//! «крутит» звук и меряет громкость. Звуковая карта не нужна.

use std::sync::{Arc, Mutex};

use engine_assets::{AssetAppExt, AssetPlugin, Assets, Bytes, Handle};
use engine_audio::{AudioBackend, AudioClip, Bus, BusEffects, PlayMode, SoundParams};
use engine_audio_kira::KiraBackend;
use engine_core::App;
use kira::backend::{Backend, Renderer};

const RATE: u32 = 48_000;
const RATE_F: f32 = 48_000.0;

type Slot = Arc<Mutex<Option<Renderer>>>;

/// Последний созданный вывод — его `Renderer` берёт тест.
static LAST: Mutex<Option<Slot>> = Mutex::new(None);
/// Создание вывода и чтение `LAST` — под одним замком: тесты идут параллельно.
static CREATE: Mutex<()> = Mutex::new(());

#[derive(Clone)]
struct Settings(Slot);

impl Default for Settings {
    fn default() -> Self {
        let slot = Slot::default();
        *LAST.lock().unwrap() = Some(slot.clone());
        Self(slot)
    }
}

/// Вывод kira для теста: хранит `Renderer`, звук считает сам тест.
struct CaptureBackend(Slot);

impl Backend for CaptureBackend {
    type Settings = Settings;
    type Error = ();

    fn setup(settings: Settings, _buffer: usize) -> Result<(Self, u32), ()> {
        Ok((Self(settings.0), RATE))
    }

    fn start(&mut self, renderer: Renderer) -> Result<(), ()> {
        *self.0.lock().unwrap() = Some(renderer);
        Ok(())
    }
}

/// Бэкенд и его звук: `render(секунды)` — громкость (RMS) за этот отрезок.
struct Rig {
    backend: KiraBackend<CaptureBackend>,
    slot: Slot,
    _app: App,
    clips: Vec<Handle<AudioClip>>,
}

impl Rig {
    fn new() -> Self {
        let (backend, slot) = {
            let _creating = CREATE.lock().unwrap();
            let backend = KiraBackend::<CaptureBackend>::new().unwrap();
            (backend, LAST.lock().unwrap().take().unwrap())
        };
        let mut app = App::new();
        app.add_plugin(engine_net::NetPlugin)
            .add_plugin(AssetPlugin)
            .init_asset::<AudioClip>();
        let clips = (0..4)
            .map(|_| {
                app.world_mut()
                    .resource_mut::<Assets<AudioClip>>()
                    .add(AudioClip {
                        data: Vec::new().into(),
                    })
            })
            .collect();
        Self {
            backend,
            slot,
            _app: app,
            clips,
        }
    }

    fn play(&mut self, index: usize, clip: &AudioClip, bus: Bus) {
        let mode = PlayMode {
            looped: false,
            stream: false,
            bus,
        };
        let params = SoundParams {
            volume: 1.0,
            pan: 0.0,
            speed: 1.0,
        };
        self.backend
            .play(self.clips[index].id(), clip, mode, params)
            .unwrap();
    }

    /// Прогнать `seconds` звука; RMS левого канала за этот отрезок.
    fn render(&mut self, seconds: f32) -> f32 {
        let mut guard = self.slot.lock().unwrap();
        let renderer = guard.as_mut().unwrap();
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let frames = (seconds * RATE_F) as usize;
        let mut sum = 0.0_f64;
        let mut buffer = vec![0.0_f32; 512 * 2];
        let mut done = 0;
        while done < frames {
            renderer.on_start_processing();
            renderer.process(&mut buffer, 2);
            for frame in buffer.chunks(2) {
                sum += f64::from(frame[0]) * f64::from(frame[0]);
            }
            done += 512;
        }
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        let rms = (sum / done as f64).sqrt() as f32;
        rms
    }
}

/// WAV 16 бит моно в памяти: `seconds` секунд, отсчёт — `sample(время)`.
fn wav(seconds: f32, sample: impl Fn(f32) -> f32) -> AudioClip {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let count = (seconds * RATE_F) as u32;
    let mut data = Vec::new();
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + count * 2).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes()); // PCM
    data.extend_from_slice(&1u16.to_le_bytes()); // моно
    data.extend_from_slice(&RATE.to_le_bytes());
    data.extend_from_slice(&(RATE * 2).to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&(count * 2).to_le_bytes());
    for i in 0..count {
        #[allow(clippy::cast_precision_loss)]
        let t = i as f32 / RATE_F;
        #[allow(clippy::cast_possible_truncation)]
        let value = (sample(t).clamp(-1.0, 1.0) * 32000.0) as i16;
        data.extend_from_slice(&value.to_le_bytes());
    }
    let data: Bytes = data.into();
    AudioClip { data }
}

fn tone(hz: f32) -> AudioClip {
    wav(1.0, |t| 0.5 * (std::f32::consts::TAU * hz * t).sin())
}

#[test]
fn low_pass_silences_high_tone_on_its_bus_only() {
    let high = tone(6000.0);
    // Без фильтра
    let mut rig = Rig::new();
    rig.play(0, &high, Bus::Effects);
    rig.render(0.1);
    let open = rig.render(0.2);
    assert!(open > 0.2, "тон слышен: {open}");

    // Фильтр 400 Гц на шине эффектов
    let mut rig = Rig::new();
    rig.backend.set_bus_effects(
        Bus::Effects,
        &BusEffects {
            low_pass: 400.0,
            ..BusEffects::default()
        },
    );
    rig.play(0, &high, Bus::Effects);
    rig.render(0.1); // плавное включение фильтра — 50 мс
    let filtered = rig.render(0.2);
    assert!(
        filtered < open * 0.1,
        "6 кГц через 400 Гц: {filtered} против {open}"
    );

    // Тот же фильтр на шине музыки звук эффектов не трогает
    let mut rig = Rig::new();
    rig.backend.set_bus_effects(
        Bus::Music,
        &BusEffects {
            low_pass: 400.0,
            ..BusEffects::default()
        },
    );
    rig.play(0, &high, Bus::Effects);
    rig.render(0.1);
    let other_bus = rig.render(0.2);
    assert!(
        (other_bus - open).abs() < open * 0.05,
        "{other_bus} против {open}"
    );
}

#[test]
fn high_pass_silences_low_tone() {
    let low = tone(80.0);
    let mut rig = Rig::new();
    rig.play(0, &low, Bus::Music);
    rig.render(0.1);
    let open = rig.render(0.3);
    let mut rig = Rig::new();
    rig.backend.set_bus_effects(
        Bus::Music,
        &BusEffects {
            high_pass: 2000.0,
            ..BusEffects::default()
        },
    );
    rig.play(0, &low, Bus::Music);
    rig.render(0.1);
    let filtered = rig.render(0.3);
    assert!(
        filtered < open * 0.1,
        "80 Гц через 2 кГц: {filtered} против {open}"
    );
}

#[test]
fn reverb_leaves_a_tail() {
    // Щелчок 20 мс и тишина
    let click = wav(1.0, |t| {
        if t < 0.02 {
            0.8 * (std::f32::consts::TAU * 440.0 * t).sin()
        } else {
            0.0
        }
    });
    let tail = |effects: BusEffects| {
        let mut rig = Rig::new();
        rig.backend.set_bus_effects(Bus::Effects, &effects);
        rig.render(0.1); // эффект включился
        rig.play(0, &click, Bus::Effects);
        rig.render(0.1); // сам щелчок
        rig.render(0.3) // хвост
    };
    let dry = tail(BusEffects::default());
    let wet = tail(BusEffects {
        reverb: 0.5,
        room: 0.85,
        ..BusEffects::default()
    });
    assert!(dry < 1e-4, "без реверба после щелчка тихо: {dry}");
    assert!(wet > 1e-3, "с ревербом — хвост: {wet}");
}
